//! Read-only board statistics: the numbers a fabrication quote asks for.
//!
//! Every figure is derived from the same projections the other outputs use, so the report
//! cannot disagree with them: holes come from the census the drill files are written from,
//! clearances from the prepared clearance query and the outline from the one design checks
//! read. The report states facts. Limits stay with design rules and fabrication profiles.

use super::{
    clearance::ClearanceQuery,
    fabrication::DrillPlating,
    setup::LayerPurpose,
    view::{BoardView, CopperLayers},
};
use crate::{CommandError, Session, schematic::Point};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Report board size, hole, part and copper counts and the smallest features, without editing.
pub const STATISTICS: &str = "pcb.board_statistics";

/// Format version of the `statistics` object.
pub const REPORT_VERSION: u32 = 1;

/// Why the annular ring is absent when a drilled or slotted pad was placed before board setup.
pub const UNCONFIGURED_COPPER: &str = "The board's copper layers are not set up, so drilled pads have no copper to measure.";

/// A value that may be missing for a stated reason, so one unavailable figure leaves the rest.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Figure<T> {
    pub value: Option<T>,
    /// Why the value is absent; `None` when it is present or there is nothing to measure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
}

impl<T> Figure<T> {
    /// Keep a failure's reason beside the absent value.
    pub(super) fn from_result(result: Result<Option<T>, String>) -> Self {
        match result {
            Ok(value) => Self { value, unavailable: None },
            Err(reason) => Self { value: None, unavailable: Some(reason) },
        }
    }
}

/// Width and height of the Board Outline's bounding box.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Size {
    pub width_nm: i64,
    pub height_nm: i64,
}

/// One finished hole size of one drill file. Slots are listed by width, apart from round holes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct HoleRow {
    pub plating: DrillPlating,
    pub diameter_nm: i64,
    pub round: usize,
    pub slots: usize,
}

/// Placed parts of one side. A part with at least one drilled or slotted plated pad is
/// through-hole, any other part with pads is surface-mount.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SideParts {
    pub surface_mount: usize,
    pub through_hole: usize,
    /// Placements with no copper pads, such as logos, mechanical holes and the generic two-pin
    /// footprint.
    pub without_pads: usize,
}

/// Object counts over the whole board.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub front_parts: SideParts,
    pub back_parts: SideParts,
    pub surface_pads: usize,
    pub through_pads: usize,
    pub vias: usize,
    /// Pads and vias marked for an assembly or fabrication test, each counted once.
    pub test_points: usize,
    pub tracks: usize,
    pub arcs: usize,
    pub zones: usize,
}

/// The smallest feature of one kind, where it is and the objects that make it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Feature {
    pub value_nm: f64,
    pub at: Point,
    /// Track, arc or via IDs, `footprint-N:PAD` for a pad, or `footprint-N:npth:I` and
    /// `footprint-N:np_slot:I` (1-based) for a non-plated hole or slot.
    pub items: Vec<String>,
}

/// Smallest features actually used. An absent value without a reason means the board has none.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Smallest {
    pub track_width: Figure<Feature>,
    pub drill: Figure<Feature>,
    pub annular_ring: Figure<Feature>,
    pub clearance: Figure<Feature>,
}

/// The complete report of one board.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Statistics {
    pub size: Figure<Size>,
    pub area_nm2: Figure<f64>,
    pub copper_layers: usize,
    pub finished_thickness_nm: Option<i64>,
    /// Sum of the stackup's copper and dielectric layers, when every one is specified.
    pub laminate_thickness_nm: Option<i64>,
    pub holes: Figure<Vec<HoleRow>>,
    pub counts: Counts,
    pub smallest: Smallest,
}

/// File formats the report can be saved in.
pub(crate) const FORMATS: [&str; 2] = ["csv", "json"];

/// What one line of the report measures. Lengths and areas stay in nanometres for the reader to
/// convert.
#[derive(Clone, Debug, PartialEq)]
pub enum Quantity {
    LengthNm(f64),
    AreaNm2(f64),
    Count(usize),
    /// There is nothing of this kind on the board, or it is not specified.
    None,
    /// The figure could not be derived, for the stated reason.
    Unavailable(String),
}

/// One line of the report as a table shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// Stable name, unique in the report, such as `size_width` or `smallest_drill`.
    pub key: String,
    pub section: &'static str,
    pub label: String,
    /// Finished hole diameter or slot width, for the hole rows only. The label leaves it out so
    /// the reader can show it in its own unit.
    pub hole_nm: Option<i64>,
    pub quantity: Quantity,
    /// Where the feature is, for the smallest features only.
    pub at: Option<Point>,
    /// The objects that make the feature.
    pub items: Vec<String>,
}

impl Statistics {
    /// The report as table lines in a fixed order, shared by the CSV file and the app's window.
    /// Hole labels name the plating and whether the row counts slots, with the size in `hole_nm`.
    pub fn rows(&self) -> Vec<Row> {
        /// A present value wins over a reason, and an absent one without a reason means there is
        /// nothing to measure.
        fn figure<T>(figure: &Figure<T>, quantity: impl Fn(&T) -> Quantity) -> Quantity {
            match (&figure.value, &figure.unavailable) {
                (Some(value), _) => quantity(value),
                (None, Some(reason)) => Quantity::Unavailable(reason.clone()),
                (None, None) => Quantity::None,
            }
        }
        let mut rows = Vec::new();
        let push = |rows: &mut Vec<Row>, key: &str, section, label: &str, quantity| {
            rows.push(Row { key: key.into(), section, label: label.into(), hole_nm: None, quantity, at: None, items: Vec::new() });
        };
        let length = |value: Option<i64>| value.map_or(Quantity::None, |nm| Quantity::LengthNm(nm as f64));
        push(&mut rows, "size_width", "Board", "Width", figure(&self.size, |size| Quantity::LengthNm(size.width_nm as f64)));
        push(&mut rows, "size_height", "Board", "Height", figure(&self.size, |size| Quantity::LengthNm(size.height_nm as f64)));
        push(&mut rows, "area", "Board", "Area", figure(&self.area_nm2, |area| Quantity::AreaNm2(*area)));
        push(&mut rows, "copper_layers", "Board", "Copper layers", Quantity::Count(self.copper_layers));
        push(&mut rows, "finished_thickness", "Board", "Finished thickness", length(self.finished_thickness_nm));
        push(&mut rows, "laminate_thickness", "Board", "Laminate thickness", length(self.laminate_thickness_nm));
        match &self.holes.value {
            Some(holes) => {
                for hole in holes {
                    let (key, plating) = match hole.plating {
                        DrillPlating::Plated => ("plated", "plated"),
                        DrillPlating::NonPlated => ("non_plated", "non-plated"),
                    };
                    for (count, kind, name) in [(hole.round, "hole", "holes"), (hole.slots, "slot", "slots")] {
                        if count > 0 {
                            rows.push(Row {
                                key: format!("{key}_{kind}_{}", hole.diameter_nm),
                                section: "Holes",
                                label: format!("{plating} {name}"),
                                hole_nm: Some(hole.diameter_nm),
                                quantity: Quantity::Count(count),
                                at: None,
                                items: Vec::new(),
                            });
                        }
                    }
                }
            }
            None => push(&mut rows, "holes", "Holes", "Holes", figure(&self.holes, |_| Quantity::None)),
        }
        let counts = &self.counts;
        for (key, label, value) in [
            ("front_surface_mount", "Front surface-mount parts", counts.front_parts.surface_mount),
            ("front_through_hole", "Front through-hole parts", counts.front_parts.through_hole),
            ("front_without_pads", "Front placements without pads", counts.front_parts.without_pads),
            ("back_surface_mount", "Back surface-mount parts", counts.back_parts.surface_mount),
            ("back_through_hole", "Back through-hole parts", counts.back_parts.through_hole),
            ("back_without_pads", "Back placements without pads", counts.back_parts.without_pads),
            ("surface_pads", "Surface pads", counts.surface_pads),
            ("through_pads", "Through-hole pads", counts.through_pads),
            ("vias", "Vias", counts.vias),
            ("test_points", "Test points", counts.test_points),
            ("tracks", "Straight tracks", counts.tracks),
            ("arcs", "Arc tracks", counts.arcs),
            ("zones", "Zones", counts.zones),
        ] {
            push(&mut rows, key, "Counts", label, Quantity::Count(value));
        }
        let smallest = &self.smallest;
        for (key, label, feature) in [
            ("smallest_track_width", "Track width", &smallest.track_width),
            ("smallest_drill", "Drill or slot width", &smallest.drill),
            ("smallest_annular_ring", "Annular ring", &smallest.annular_ring),
            ("smallest_clearance", "Copper clearance", &smallest.clearance),
        ] {
            rows.push(Row {
                key: key.into(),
                section: "Smallest",
                label: label.into(),
                hole_nm: None,
                quantity: figure(feature, |feature| Quantity::LengthNm(feature.value_nm)),
                at: feature.value.as_ref().map(|feature| feature.at),
                items: feature.value.as_ref().map_or_else(Vec::new, |feature| feature.items.clone()),
            });
        }
        rows
    }

    /// The report as CSV in the BOM file's dialect, with lengths in millimetres and areas in
    /// square millimetres. `revision` names the project state the figures belong to.
    fn csv(&self, revision: u64) -> String {
        let mm = |nm: f64, decimals: usize| format!("{:.decimals$}", nm / 1e6);
        let mut rows = vec![["Project", "Revision", &revision.to_string(), "", "", "", "", ""].map(str::to_owned).to_vec()];
        for row in self.rows() {
            let (value, unit, note) = match row.quantity {
                Quantity::LengthNm(nm) => (mm(nm, 6), "mm", String::new()),
                Quantity::AreaNm2(area) => (mm(area / 1e6, 3), "mm2", String::new()),
                Quantity::Count(count) => (count.to_string(), "", String::new()),
                Quantity::None => (String::new(), "", "none or not specified".into()),
                Quantity::Unavailable(reason) => (String::new(), "", reason),
            };
            let [x, y] = row.at.map_or_else(Default::default, |at| [at.x_nm, at.y_nm].map(|nm| mm(nm as f64, 6)));
            let label = match row.hole_nm {
                Some(nm) => format!("{} mm {}", super::fabrication::mm(nm, super::fabrication::DRILL_DECIMALS), row.label),
                None => row.label,
            };
            rows.push(vec![row.section.into(), label, value, unit.into(), x, y, row.items.join(" "), note]);
        }
        let header = ["Section", "Item", "Value", "Unit", "X (mm)", "Y (mm)", "Objects", "Note"].map(str::to_owned).to_vec();
        super::assembly::Grid { header, rows }.csv()
    }
}

/// Keep the smaller feature; ties go to the first one offered, so the result is stable.
fn offer(best: &mut Option<Feature>, value_nm: f64, at: Point, items: impl FnOnce() -> Vec<String>) {
    if best.as_ref().is_none_or(|best| value_nm < best.value_nm) {
        *best = Some(Feature { value_nm, at, items: items() });
    }
}

/// The midpoint of two board points.
fn midpoint([a, b]: [Point; 2]) -> Point {
    Point { x_nm: a.x_nm.midpoint(b.x_nm), y_nm: a.y_nm.midpoint(b.y_nm) }
}

impl BoardView<'_> {
    /// Derive the report from this snapshot. `query` supplies copper spacing, or the reason it
    /// cannot be prepared; every other figure is independent of it. The query must be prepared
    /// from this same snapshot, so only [`Session::board_statistics`] calls this.
    fn statistics(self, query: Result<&ClearanceQuery, String>) -> Statistics {
        let setup = self.setup();
        Statistics {
            size: Figure::from_result(
                self.outline_bounds()
                    .map(|(min, max)| Some(Size { width_nm: max.x_nm - min.x_nm, height_nm: max.y_nm - min.y_nm }))
                    .ok_or_else(|| "The board has no Board Outline.".to_owned()),
            ),
            area_nm2: Figure::from_result(self.outline_edges().material_area_nm2().map(Some)),
            copper_layers: self.layers().iter().filter(|layer| layer.purpose == LayerPurpose::Copper).count(),
            finished_thickness_nm: setup.and_then(|setup| setup.stackup().finished_thickness_nm),
            laminate_thickness_nm: setup.and_then(super::setup::BoardSetup::laminate_thickness_nm),
            holes: Figure::from_result(self.hole_rows().map(Some)),
            counts: self.object_counts(),
            smallest: Smallest {
                track_width: Figure::from_result(Ok(self.smallest_track())),
                drill: Figure::from_result(Ok(self.smallest_drill())),
                annular_ring: Figure::from_result(self.smallest_ring()),
                clearance: Figure::from_result(
                    query.map(|query| query.smallest_clearance().map(|(value_nm, at, items)| Feature { value_nm, at, items: items.into() })),
                ),
            },
        }
    }

    /// Group the drill files' census by plating and the size those files write, with slots
    /// apart. Sizes that round to one tool share a row.
    fn hole_rows(self) -> Result<Vec<HoleRow>, String> {
        let [plated, non_plated] = self.drill_census()?;
        let mut rows = Vec::new();
        for (plating, holes) in [(DrillPlating::Plated, plated), (DrillPlating::NonPlated, non_plated)] {
            let mut sizes = BTreeMap::<i64, [usize; 2]>::new();
            // Holes of one size with different finished-hole requirements get separate tools but
            // share a row here.
            for (tool, points) in holes {
                let slots = points.iter().filter(|[start, end]| start != end).count();
                let [round, slotted] = sizes.entry(tool.diameter_nm).or_default();
                *round += points.len() - slots;
                *slotted += slots;
            }
            rows.extend(sizes.into_iter().map(|(diameter_nm, [round, slots])| HoleRow { plating, diameter_nm, round, slots }));
        }
        Ok(rows)
    }

    /// Count placed parts, pads, vias, test points and routed objects.
    fn object_counts(self) -> Counts {
        let mut counts = Counts {
            vias: self.vias().len(),
            tracks: self.tracks().len(),
            arcs: self.arc_tracks().len(),
            zones: self.zones().len(),
            test_points: self.vias().iter().filter(|via| !via.test_points.is_empty()).count()
                + self.project().board.footprints().iter().map(|footprint| footprint.test_points.len()).sum::<usize>(),
            ..Counts::default()
        };
        for footprint in self.footprints() {
            // A placement of the generic two-pin footprint has markers without copper in place of pads.
            let pads = footprint.pads.iter().filter(|pad| pad.copper.is_some());
            let total = pads.clone().count();
            let through = pads.filter(|pad| pad.through_hole || pad.drill_nm.is_some() || pad.plated_slot.is_some()).count();
            counts.through_pads += through;
            counts.surface_pads += total - through;
            let side = if footprint.bottom { &mut counts.back_parts } else { &mut counts.front_parts };
            match (total == 0, through) {
                (true, _) => side.without_pads += 1,
                (false, 0) => side.surface_mount += 1,
                (false, _) => side.through_hole += 1,
            }
        }
        counts
    }

    /// The narrowest straight or circular track.
    fn smallest_track(self) -> Option<Feature> {
        let mut best = None;
        for track in self.tracks() {
            offer(&mut best, track.width_nm as f64, midpoint([track.start, track.end]), || vec![track.id.to_string()]);
        }
        for arc in self.arc_tracks() {
            let at = super::arc::geometry::ArcGeometry::from_track(arc).map_or(arc.start, |geometry| geometry.midpoint());
            offer(&mut best, arc.width_nm as f64, at, || vec![arc.id.to_string()]);
        }
        best
    }

    /// The smallest finished round hole or slot width, plated or not.
    fn smallest_drill(self) -> Option<Feature> {
        let mut best = None;
        for via in self.vias() {
            offer(&mut best, via.drill_nm as f64, via.at, || vec![via.id.to_string()]);
        }
        for footprint in self.footprints() {
            for pad in &footprint.pads {
                let item = || vec![format!("{}:{}", footprint.id, pad.number)];
                if let Some(drill) = pad.drill_nm {
                    offer(&mut best, drill as f64, pad.center, item);
                }
                if let Some(slot) = pad.plated_slot {
                    offer(&mut best, slot.width_nm() as f64, midpoint(slot.cap_centres()), item);
                }
            }
            // The 1-based opening index lets the camera frame that opening, not the footprint.
            for (index, hole) in footprint.non_plated_holes.iter().enumerate() {
                offer(&mut best, hole.diameter_nm as f64, hole.center, || vec![format!("{}:npth:{}", footprint.id, index + 1)]);
            }
            for (index, slot) in footprint.mechanical_slots.iter().enumerate() {
                offer(&mut best, slot.width_nm() as f64, midpoint(slot.cap_centres()), || vec![format!("{}:np_slot:{}", footprint.id, index + 1)]);
            }
        }
        best
    }

    /// The smallest copper left around a plated hole, over vias, drilled and slotted pads on
    /// every layer that keeps a land, and the mouths of plated recesses. It can be negative
    /// where the hole breaks out of its land.
    ///
    /// # Errors
    ///
    /// [`UNCONFIGURED_COPPER`] when a drilled or slotted pad has no copper layers because the
    /// board is not set up, and the plated recess census's reason when it fails.
    fn smallest_ring(self) -> Result<Option<Feature>, String> {
        let mut best = None;
        for via in self.vias() {
            offer(&mut best, (via.diameter_nm - via.drill_nm) as f64 / 2., via.at, || vec![via.id.to_string()]);
        }
        for footprint in self.footprints() {
            for pad in footprint.pads {
                if pad.drill_nm.is_none() && pad.plated_slot.is_none() {
                    continue;
                }
                // Before board setup the pad has no copper layers, so no land to measure.
                if matches!(pad.copper_layers, Some(CopperLayers::Unconfigured { .. })) {
                    return Err(UNCONFIGURED_COPPER.into());
                }
                let (center, drill, slot) = (pad.center, pad.drill_nm, pad.plated_slot);
                let item = format!("{}:{}", footprint.id, pad.number);
                // A layer whose land was removed keeps only the barrel, which has no ring.
                let removed: Vec<_> =
                    pad.stack.iter().flat_map(|stack| &stack.copper).filter(|(_, land)| land.is_none()).map(|(layer, _)| *layer).collect();
                for land in super::track::split_lands(&footprint.id, pad).filter(|land| !land.layers.iter().all(|layer| removed.contains(layer))) {
                    let contour = land.contour();
                    let ring = match (slot, drill) {
                        (Some(slot), _) => slot.annular_ring_nm(&contour),
                        (None, Some(drill)) => contour.boundary_margin_nm(center) - drill as f64 / 2.,
                        (None, None) => continue,
                    };
                    offer(&mut best, ring, center, || vec![item.clone()]);
                }
            }
        }
        for mouth in self.plated_recess_mouths()? {
            offer(&mut best, mouth.ring_nm, mouth.center, || vec![format!("{}:{}", mouth.id, mouth.pad)]);
        }
        Ok(best)
    }
}

impl Session {
    /// Answer [`STATISTICS`] without changing revision, history or saved bytes. Figures that
    /// cannot be derived carry their reason; an unknown board is refused. A requested file is
    /// written from the same report, which is derived once.
    pub(crate) fn statistics_query(&self, params: &Value) -> Result<Value, CommandError> {
        let target = self.open_project()?.resolve_board(params.get("board").and_then(Value::as_str))?;
        let statistics = self.board_statistics(target)?;
        let mut reply = self.statistics_reply(target, &statistics)?;
        if let Some(format) = params.get("format").and_then(Value::as_str) {
            let (name, contents) = self.write_statistics_file(target, &statistics, format)?;
            reply["file"] = json!({"name": name, "encoding": "utf-8", "contents": contents});
        }
        Ok(reply)
    }

    /// The [`STATISTICS`] reply for one derived report: the revision and the report, with its
    /// format version and board ID.
    fn statistics_reply(&self, target: super::view::BoardTarget, statistics: &Statistics) -> Result<Value, CommandError> {
        let mut value = serde_json::to_value(statistics).map_err(|error| CommandError::Unavailable(error.to_string()))?;
        value["version"] = json!(REPORT_VERSION);
        value["board"] = json!(target.board);
        Ok(json!({"revision": self.revision(), "statistics": value}))
    }

    /// The suggested name and text of the report file in one of [`FORMATS`]. The JSON file holds
    /// the revision and the report as [`STATISTICS`] returns them.
    ///
    /// # Errors
    ///
    /// As [`Self::board_statistics`], and [`CommandError::InvalidParams`] for another format.
    pub fn statistics_file(&self, target: super::view::BoardTarget, format: &str) -> Result<(String, String), CommandError> {
        // The JSON reply resolves only the board ID, which a foreign target could share.
        if self.open_project()?.board_view(target).is_none() {
            return Err(CommandError::NotFound("unknown board target".into()));
        }
        if !FORMATS.contains(&format) {
            return Err(format_error());
        }
        self.write_statistics_file(target, &self.board_statistics(target)?, format)
    }

    /// Name and write the file of an already derived report.
    ///
    /// # Errors
    ///
    /// [`CommandError::Unavailable`] when no project is open or the report cannot be serialized,
    /// and [`CommandError::InvalidParams`] for a format outside [`FORMATS`].
    fn write_statistics_file(
        &self,
        target: super::view::BoardTarget,
        statistics: &Statistics,
        format: &str,
    ) -> Result<(String, String), CommandError> {
        let name = format!("{}-Statistics.{format}", super::fabrication::file_part(&self.open_project()?.name));
        let contents = match format {
            "csv" => statistics.csv(self.revision()),
            "json" => {
                let reply = self.statistics_reply(target, statistics)?;
                serde_json::to_string_pretty(&reply).map_err(|error| CommandError::Unavailable(error.to_string()))? + "\n"
            }
            _ => return Err(format_error()),
        };
        Ok((name, contents))
    }

    /// Derive the typed report of one board.
    ///
    /// # Errors
    ///
    /// [`CommandError::Unavailable`] when no project is open and [`CommandError::NotFound`] when
    /// the project has no such board.
    pub fn board_statistics(&self, target: super::view::BoardTarget) -> Result<Statistics, CommandError> {
        let view = self.open_project()?.board_view(target).ok_or_else(|| CommandError::NotFound("unknown board target".into()))?;
        let query = self.clearance_query_with_rules(target, &json!({})).map_err(|error| error.to_string());
        Ok(view.statistics(query.as_ref().map_err(Clone::clone)))
    }
}

/// The refusal of a file format outside [`FORMATS`].
fn format_error() -> CommandError {
    CommandError::InvalidParams("`format` must be csv or json".into())
}

#[cfg(test)]
mod tests;
