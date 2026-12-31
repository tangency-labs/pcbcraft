//! Atomic board placement edits shared by the GUI and MCP.
use super::{Board, Footprint, track::DraggedTracks};
use crate::{
    CommandError, Project, Session,
    schematic::{MAX_CENTER_NM, Point},
};
use serde_json::Value;
use std::sync::Arc;

pub mod array;
pub mod circle;

/// Align or distribute the addressed footprints by their bounds or at a set pitch, in one undo step.
pub const ALIGN_FOOTPRINTS: &str = "pcb.align_footprints";
/// Exchange the position, rotation and side of two placed footprints.
pub const SWAP_FOOTPRINTS: &str = "pcb.swap_footprints";
/// Largest distance between two valid placement origins along one axis.
pub(crate) const MAX_FOOTPRINT_PITCH_NM: i64 = 2 * MAX_CENTER_NM;
/// The alignment modes, as MCP clients name them.
pub const ALIGN_MODES: [&str; 8] = {
    let mut names = [""; 8];
    let mut i = 0;
    while i < names.len() {
        names[i] = AlignMode::ALL[i].name();
        i += 1;
    }
    names
};

/// How `pcb.align_footprints` moves the selection: onto a shared edge or center line, or
/// spread with equal gaps along an axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlignMode {
    Left,
    Right,
    Top,
    Bottom,
    CenterX,
    CenterY,
    DistributeX,
    DistributeY,
}

impl AlignMode {
    /// Every mode, in the order the Modify menu lists them.
    pub const ALL: [Self; 8] = [Self::Left, Self::Right, Self::Top, Self::Bottom, Self::CenterX, Self::CenterY, Self::DistributeX, Self::DistributeY];

    /// The mode's MCP name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Top => "top",
            Self::Bottom => "bottom",
            Self::CenterX => "center_x",
            Self::CenterY => "center_y",
            Self::DistributeX => "distribute_x",
            Self::DistributeY => "distribute_y",
        }
    }

    /// The mode an MCP name refers to, if any.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.name() == name)
    }

    /// Whether the mode spreads footprints rather than lining them up.
    pub const fn distributes(self) -> bool {
        matches!(self, Self::DistributeX | Self::DistributeY)
    }

    /// The fewest footprints the mode applies to: three to distribute, two to align.
    pub const fn minimum(self) -> usize {
        if self.distributes() { 3 } else { 2 }
    }
}

/// Refuse an unknown or locked placement before preparing a direct edit or removing the supplied
/// placements. Report every selected lock using its stable ID and, when available, its live or
/// last accepted reference.
pub(crate) fn require_unlocked_placements<'a>(
    project: &Project,
    placements: impl IntoIterator<Item = Option<&'a Footprint>>,
) -> Result<(), CommandError> {
    let mut locked = Vec::new();
    for placement in placements {
        let footprint = placement.ok_or_else(|| CommandError::NotFound("unknown footprint ID".into()))?;
        if footprint.locked {
            let id = footprint.id;
            let reference = footprint.reference_on(project);
            locked.push(match reference {
                Some(reference) => format!("{reference} (footprint-{id})"),
                None => format!("footprint-{id}"),
            });
        }
    }
    if locked.is_empty() {
        Ok(())
    } else {
        Err(CommandError::InvalidParams(format!("Locked footprints: {}. Unlock them before editing or deleting them.", locked.join(", "))))
    }
}

/// Preserve the historical envelope for ordinary pads and use physical copper for polygon lands.
pub(super) fn bounds(footprint: &super::view::FootprintView<'_>) -> [i64; 4] {
    copper_bounds(footprint, false)
}

/// Measure physical copper for reference alignment. Round outwards relative to the footprint
/// origin so integer translation cannot change how a fractional core coordinate rounds.
fn contour_bounds(footprint: &super::view::FootprintView<'_>) -> [i64; 4] {
    copper_bounds(footprint, true)
}

/// Measure the resolved polygon lands and, for reference alignment, the other copper contours.
/// Use the physical contour bounds for analytic and polygon lands. Ordinary lands use their corners unless all contours are requested.
fn copper_bounds(footprint: &super::view::FootprintView<'_>, all_contours: bool) -> [i64; 4] {
    let origin = footprint.position;
    let relative = |p: Point| Point { x_nm: p.x_nm - origin.x_nm, y_nm: p.y_nm - origin.y_nm };
    let points = footprint.pads.iter().flat_map(|pad| {
        let extrema = pad.copper_lands().flat_map(|land| {
            if !all_contours && !land.shape.is_polygon() && land.analytic_material().is_none() && !land.shape.uses_analytic_material() {
                return land.corners;
            }
            let contour = if land.analytic_material().is_some() || land.shape.uses_analytic_material() {
                let [left, top, right, bottom] = land.contour().bounds();
                return [
                    Point { x_nm: left.floor() as i64, y_nm: top.floor() as i64 },
                    Point { x_nm: right.ceil() as i64, y_nm: bottom.ceil() as i64 },
                    land.center,
                    land.center,
                ];
            } else {
                super::geometry::Contour::pad(
                    relative(land.center),
                    land.corners.map(relative),
                    land.shape.map_polygon(relative),
                    land.corner_radius_nm,
                    land.size_nm,
                )
            };

            let [left, top, right, bottom] = contour.bounds();
            let min = Point { x_nm: origin.x_nm + left.floor() as i64, y_nm: origin.y_nm + top.floor() as i64 };
            let max = Point { x_nm: origin.x_nm + right.ceil() as i64, y_nm: origin.y_nm + bottom.ceil() as i64 };
            [min, max, min, max]
        });
        // Offsets of layer overrides are deliberate. The pad origin may lie outside their copper.
        let polygon =
            pad.shape.is_polygon() || pad.copper_overrides().iter().any(|(_, land)| land.as_ref().is_some_and(|land| land.shape.is_polygon()));
        (!polygon).then_some(pad.center).into_iter().chain(extrema)
    });
    bounds_with_pad_points(footprint, points)
}

/// Include courtyard and fabrication geometry and non-plated openings, but not silkscreen
/// (including reference text). Round a half-nanometer hole radius outward to contain the
/// entire opening. Fall back to the placement origin when nothing contributes points.
fn bounds_with_pad_points(footprint: &super::view::FootprintView<'_>, pad_points: impl Iterator<Item = Point>) -> [i64; 4] {
    let points = pad_points.chain(
        footprint
            .graphics
            .iter()
            .filter(|graphic| graphic.purpose != super::definition::GraphicPurpose::Silkscreen)
            .flat_map(|graphic| graphic.points.iter().copied()),
    );
    let points = points.chain(footprint.non_plated_holes.iter().flat_map(|hole| {
        let r = (hole.diameter_nm + 1) / 2;
        let Point { x_nm, y_nm } = hole.center;
        [Point { x_nm: x_nm - r, y_nm: y_nm - r }, Point { x_nm: x_nm + r, y_nm: y_nm + r }]
    }));
    let points = points.chain(footprint.mechanical_slots.iter().flat_map(|slot| slot.extents()));
    let start = [footprint.position.x_nm, footprint.position.y_nm, footprint.position.x_nm, footprint.position.y_nm];
    let mut first = true;
    points.fold(start, |b, p| {
        let b = if std::mem::take(&mut first) { [p.x_nm, p.y_nm, p.x_nm, p.y_nm] } else { b };
        [b[0].min(p.x_nm), b[1].min(p.y_nm), b[2].max(p.x_nm), b[3].max(p.y_nm)]
    })
}

/// Displacements that align or distribute `boxes` (min x, min y, max x, max y). Top is the
/// smallest board Y. Use the reference bounds if given, otherwise use the selection's extent.
/// Half-nanometer centers round downward consistently across zero so repetition is a no-op.
/// Distribution requires at least three boxes, keeps the physical outermost items fixed and
/// makes the gaps between neighbors' bounds equal to integer precision. An overlapping selection
/// that cannot retain its outer anchors and original span in this order is refused.
fn alignment(mode: AlignMode, boxes: &[[i64; 4]], reference: Option<[i64; 4]>) -> Result<Vec<(i64, i64)>, CommandError> {
    let min = |i: usize| reference.map_or_else(|| boxes.iter().map(|b| b[i]).min().unwrap_or(0), |b| b[i]);
    let max = |i: usize| reference.map_or_else(|| boxes.iter().map(|b| b[i]).max().unwrap_or(0), |b| b[i]);
    Ok(match mode {
        AlignMode::Left => boxes.iter().map(|b| (min(0) - b[0], 0)).collect(),
        AlignMode::Right => boxes.iter().map(|b| (max(2) - b[2], 0)).collect(),
        AlignMode::Top => boxes.iter().map(|b| (0, min(1) - b[1])).collect(),
        AlignMode::Bottom => boxes.iter().map(|b| (0, max(3) - b[3])).collect(),
        AlignMode::CenterX => boxes.iter().map(|b| ((min(0) + max(2)).div_euclid(2) - (b[0] + b[2]).div_euclid(2), 0)).collect(),
        AlignMode::CenterY => boxes.iter().map(|b| (0, (min(1) + max(3)).div_euclid(2) - (b[1] + b[3]).div_euclid(2))).collect(),
        AlignMode::DistributeX | AlignMode::DistributeY => {
            if boxes.len() < 3 {
                return Err(CommandError::InvalidParams("distribution needs at least three footprints".into()));
            }
            let axis = if mode == AlignMode::DistributeX { 0 } else { 1 };
            let mut order: Vec<usize> = (0..boxes.len()).collect();
            order.sort_by_key(|&i| (boxes[i][axis] + boxes[i][axis + 2], i));
            // Choose anchors by physical edges, even when overlapping boxes have a different
            // center order. Ties stay deterministic in the caller's footprint order.
            let leading = (0..boxes.len()).min_by_key(|&i| (boxes[i][axis], i)).unwrap_or(0);
            let trailing = (0..boxes.len()).max_by_key(|&i| (boxes[i][axis + 2], i)).unwrap_or(0);
            if leading != trailing {
                order.retain(|&i| i != leading && i != trailing);
                order.insert(0, leading);
                order.push(trailing);
            }
            let (start_edge, end_edge) = (min(axis), max(axis + 2));
            let span = end_edge - start_edge;
            let sizes: i64 = boxes.iter().map(|b| b[axis + 2] - b[axis]).sum();
            let (gaps, free) = ((order.len() - 1) as i64, span - sizes);
            let mut deltas = vec![(0, 0); boxes.len()];
            let mut before = 0;
            for (rank, &i) in order.iter().enumerate() {
                // Spread integer remainders across gaps; the final trailing edge stays exact.
                let start = start_edge + before + free * rank as i64 / gaps;
                let size = boxes[i][axis + 2] - boxes[i][axis];
                let delta = start - boxes[i][axis];
                let anchor = boxes[i][axis] == start_edge || boxes[i][axis + 2] == end_edge;
                if (anchor && delta != 0) || start < start_edge || start + size > end_edge {
                    return Err(CommandError::InvalidParams(
                        "overlapping footprints cannot be distributed while keeping the outer footprints and span fixed".into(),
                    ));
                }
                deltas[i] = if axis == 0 { (delta, 0) } else { (0, delta) };
                before += size;
            }
            deltas
        }
    })
}

/// Plan origin-to-origin distribution on one axis, keeping the smallest coordinate fixed.
/// Request order breaks ties. Results are returned in request order for the shared move path.
/// Stop before proposing a destination outside the valid placement range.
fn pitch_distribution(board: &Board, ids: &[u64], mode: AlignMode, pitch_nm: i64) -> Result<Vec<(i64, i64)>, CommandError> {
    let horizontal = mode == AlignMode::DistributeX;
    let mut origins = ids
        .iter()
        .enumerate()
        .map(|(i, id)| {
            let footprint = board.placement(*id).ok_or_else(|| CommandError::NotFound("unknown footprint ID".into()))?;
            Ok((if horizontal { footprint.x_nm } else { footprint.y_nm }, i))
        })
        .collect::<Result<Vec<_>, CommandError>>()?;
    origins.sort_unstable();
    let mut target = origins.first().map_or(0, |&(origin, _)| origin);
    let mut deltas = vec![(0, 0); ids.len()];
    for (origin, i) in origins {
        if target > MAX_CENTER_NM {
            return Err(CommandError::InvalidParams("the pitch would move a footprint outside the coordinate range".into()));
        }
        let delta = target - origin;
        deltas[i] = if horizontal { (delta, 0) } else { (0, delta) };
        target += pitch_nm;
    }
    Ok(deltas)
}

impl Session {
    /// Move only a placed footprint's reference. A zero offset restores the library default.
    pub(crate) fn set_footprint_reference_offset(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let id = params["footprint"].as_str().and_then(|id| crate::schematic::wiring::parse_id(id, "footprint-"));
        let index = project
            .board
            .footprints
            .binary_search_by_key(&id.unwrap_or_default(), |footprint| footprint.id)
            .map_err(|_| CommandError::NotFound("unknown footprint ID".into()))?;
        let offset: Point =
            serde_json::from_value(params["offset"].clone()).map_err(|_| CommandError::InvalidParams("invalid footprint reference offset".into()))?;
        let mut footprint = project.board.footprints[index].clone();
        let offset = (offset != super::DEFAULT_REFERENCE_OFFSET).then_some(offset);
        if footprint.reference_offset == offset {
            return Ok(());
        }
        footprint.reference_offset = offset;
        if !footprint.valid() {
            return Err(CommandError::InvalidParams("footprint reference offset is outside the local coordinate range".into()));
        }
        let mut project = project.clone();
        Arc::make_mut(&mut project.board).footprints[index] = footprint;
        self.change(project)?;
        Ok(())
    }

    /// Validate the source revision and refuse the whole selection if any placement is locked
    /// or unknown. Physical placements retain their pinned package assignment; schematic geometry,
    /// components, drawings and setup remain unchanged. Undo restores exact placement identities.
    pub(crate) fn delete_footprints(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let ids: std::collections::BTreeSet<_> = params["footprints"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|id| id.as_str().and_then(|id| crate::schematic::wiring::parse_id(id, "footprint-")))
            .collect();
        let project = self.open_project()?;
        if ids.is_empty() {
            return Err(CommandError::NotFound("unknown footprint ID".into()));
        }
        require_unlocked_placements(project, ids.iter().map(|&id| project.board.placement(id)))?;
        let mut next = project.clone();
        let board = Arc::make_mut(&mut next.board);
        for footprint in board.footprints.iter().filter(|f| ids.contains(&f.id)) {
            if let Some(owner) = footprint.schematic_owner()
                && let std::collections::btree_map::Entry::Vacant(slot) = board.assignments.entry(owner)
                && let Some(assignment) = super::assignment::Assignment::from_placement(footprint)
            {
                slot.insert(assignment);
            }
        }
        board.footprints.retain(|f| !ids.contains(&f.id));
        board.reindex_footprints();
        self.change(next)?;
        Ok(())
    }

    /// Align by bounds, distribute by bounds with fixed outer anchors, or distribute origins
    /// along one axis at a positive `pitch_nm` (two or more footprints). Track ends on moved
    /// pads follow them. An explicit reference footprint anchors edge or center alignment without
    /// moving, regardless of its lock flag. A locked mover, invalid input, an out-of-range result
    /// or a new short leaves the board unchanged. An accepted request that moves nothing creates no edit
    /// and reports no dragged tracks; otherwise the tracks whose ends followed are returned.
    /// `dry_run: true` plans and refuses the same way but publishes nothing.
    pub(crate) fn align_footprints(&mut self, params: &Value) -> Result<DraggedTracks, CommandError> {
        let planned = self.aligned_footprints(params)?;
        self.commit_planned_move(planned.next, planned.poses, params)?;
        Ok(planned.dragged)
    }

    /// Prepare a planned move's candidate through the shared transaction validation, including
    /// locked-copper protection, and publish it unless `params` asks for a dry run. `poses` are
    /// the native footprint poses the request selects, carried to relation review (see
    /// `change_with_native_poses`). A dry run is refused exactly as the edit would be and
    /// publishes nothing, not even into a relation preview; `None` does nothing.
    pub(crate) fn commit_planned_move(&mut self, next: Option<Project>, poses: Vec<u64>, params: &Value) -> Result<(), CommandError> {
        let Some(next) = next else { return Ok(()) };
        if is_dry_run(params) { self.prepare_change(next).map(drop) } else { self.change_with_native_poses(next, poses) }
    }

    /// Plan [`Self::align_footprints`] without publishing it: the unprepared candidate, or `None`
    /// when nothing would move, the footprints that would move and the tracks whose ends would
    /// follow. Refuses as `align_footprints`.
    pub(crate) fn aligned_footprints(&self, params: &Value) -> Result<PlannedMove, CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let Some((mut next, moved)) = alignment_candidate(project, params)? else {
            return Ok(PlannedMove::unchanged(project));
        };
        let dragged = super::track::carry_copper(project, &mut next, &moved)?;
        // Disclose the selected footprints and the fixed reference even when passed separately.
        let poses = params["footprints"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .chain(params["reference_footprint"].as_str())
            .filter_map(|id| crate::schematic::wiring::parse_id(id, "footprint-"))
            .collect();
        Ok(PlannedMove { next: Some(next), moved, poses, dragged })
    }
}

impl Session {
    /// Exchange the position, rotation and side of the two `footprints` in one undo step. Track
    /// ends on their pads follow them as in [`Self::set_footprint_transform`], with the same
    /// refusals; parts placed alike change nothing. `dry_run: true` plans and refuses the same way
    /// but publishes nothing.
    pub(crate) fn swap_footprints(&mut self, params: &Value) -> Result<DraggedTracks, CommandError> {
        let planned = self.swapped_footprints(params)?;
        self.commit_planned_move(planned.next, planned.poses, params)?;
        Ok(planned.dragged)
    }

    /// Plan [`Self::swap_footprints`] without publishing it. Parts that follow either one to keep
    /// a driving dimension move with it (see `relations::follow`). Refuses a request that
    /// doesn't name two different footprints of the board, or names a locked one.
    pub(crate) fn swapped_footprints(&self, params: &Value) -> Result<PlannedMove, CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let ids: Option<Vec<u64>> = params["footprints"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|id| id.as_str().and_then(|id| crate::schematic::wiring::parse_id(id, "footprint-")))
            .collect();
        let [first, second] = ids.as_deref().unwrap_or_default() else {
            return Err(CommandError::InvalidParams("select exactly two footprints to swap".into()));
        };
        if first == second {
            return Err(CommandError::InvalidParams("select two different footprints to swap".into()));
        }
        project.resolve_board(params.get("board").and_then(Value::as_str))?;
        require_unlocked_placements(project, [project.board.placement(*first), project.board.placement(*second)])?;
        let index =
            |id: &u64| project.board.footprints.binary_search_by_key(id, |f| f.id).map_err(|_| CommandError::NotFound("unknown footprint ID".into()));
        let (first_index, second_index) = (index(first)?, index(second)?);
        let pose = |footprint: &Footprint| (footprint.x_nm, footprint.y_nm, footprint.rotation, footprint.bottom);
        let (first_pose, second_pose) = (pose(&project.board.footprints[first_index]), pose(&project.board.footprints[second_index]));
        if first_pose == second_pose {
            return Ok(PlannedMove::unchanged(project));
        }
        let mut next = project.clone();
        let board = Arc::make_mut(&mut next.board);
        for (index, pose) in [(first_index, second_pose), (second_index, first_pose)] {
            let footprint = &mut board.footprints[index];
            (footprint.x_nm, footprint.y_nm, footprint.rotation, footprint.bottom) = pose;
        }
        let followers = super::relations::follow(project, &mut next, &std::collections::BTreeSet::from([*first, *second]))?;
        let moved = [*first, *second].into_iter().chain(followers).map(|id| format!("footprint-{id}")).collect();
        let dragged = super::track::carry_copper(project, &mut next, &moved)?;
        Ok(PlannedMove { next: Some(next), moved, poses: vec![*first, *second], dragged })
    }
}

/// A planned footprint move before transaction preparation.
pub(crate) struct PlannedMove {
    /// The unprepared candidate, or `None` when no placement changes.
    pub(crate) next: Option<Project>,
    /// IDs of the footprints whose placement changes; empty when `next` is `None`.
    pub(crate) moved: std::collections::BTreeSet<String>,
    /// Native IDs of the footprints whose poses the request selects, including an unchanged
    /// fixed alignment reference, for relation review; empty when `next` is `None`.
    pub(crate) poses: Vec<u64>,
    /// Tracks whose ends follow the moved pads.
    pub(crate) dragged: DraggedTracks,
}

impl PlannedMove {
    /// A request that moves nothing: no candidate, no moved footprints and no dragged tracks.
    fn unchanged(project: &Project) -> Self {
        Self {
            next: None,
            moved: std::collections::BTreeSet::new(),
            poses: Vec::new(),
            dragged: DraggedTracks { board: project.board_target().map(|target| target.board), tracks: Vec::new() },
        }
    }
}

/// What a footprint move reports beside its revision: the dragged tracks and the courtyard
/// overlaps that involve a moved footprint, both bounded in the reply, and the command's own
/// report if it has one: `placement` for `pcb.place_near_pad` and `pcb.arrange_on_circle`,
/// `block_layout` for `pcb.copy_block_layout`.
pub(crate) struct MoveFeedback {
    pub(crate) dragged: DraggedTracks,
    pub(crate) courtyards: super::drc::CourtyardOverlaps,
    pub(crate) report: Option<(&'static str, Value)>,
}

impl MoveFeedback {
    /// Feedback for a request that moves nothing: no overlaps are reported.
    pub(crate) fn unchanged(dragged: DraggedTracks) -> Self {
        let courtyards = super::drc::CourtyardOverlaps { board: dragged.board, ..Default::default() };
        Self { dragged, courtyards, report: None }
    }

    /// Check the prepared candidate `next` for courtyard overlaps between the `moved`
    /// footprints and their neighbours on its board. A project without a board reports none.
    pub(crate) fn new(next: &Project, moved: &std::collections::BTreeSet<String>, dragged: DraggedTracks) -> Self {
        let view = next.board_target().and_then(|target| next.board_view(target));
        let courtyards = view.map(|view| view.courtyard_overlaps_involving(moved)).unwrap_or_default();
        Self { courtyards: super::drc::CourtyardOverlaps { board: dragged.board, ..courtyards }, dragged, report: None }
    }

    /// Attach the command's own report under its reply key; `None` leaves the reply without one.
    pub(crate) fn with_report(self, report: Option<(&'static str, Value)>) -> Self {
        Self { report, ..self }
    }

    /// Add `dragged_tracks` and `courtyard_overlaps` to `reply`, the command's own report when
    /// one was attached, and `dry_run: true` for a dry run.
    pub(crate) fn add_to(&self, reply: &mut Value, dry_run: bool) {
        if dry_run {
            reply["dry_run"] = Value::Bool(true);
        }
        reply["dragged_tracks"] = self.dragged.report();
        reply["courtyard_overlaps"] = self.courtyards.report();
        if let Some((key, report)) = &self.report {
            reply[*key] = report.clone();
        }
    }
}

/// Whether a footprint move asks only to be planned and reported (`dry_run: true`).
pub fn is_dry_run(params: &Value) -> bool {
    params["dry_run"].as_bool() == Some(true)
}

/// Plan and apply only the requested footprint translations to a private candidate, with the
/// parts that follow them to keep driving dimensions (see `relations::follow`).
/// The caller must validate carried copper and contacts before adopting it.
pub(super) fn alignment_candidate(project: &Project, params: &Value) -> Result<Option<(Project, std::collections::BTreeSet<String>)>, CommandError> {
    let mode = params["mode"].as_str().and_then(AlignMode::parse).ok_or_else(|| CommandError::InvalidParams("unknown alignment mode".into()))?;
    let mut ids: Vec<u64> = params["footprints"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|id| id.as_str().and_then(|id| crate::schematic::wiring::parse_id(id, "footprint-")))
        .collect::<Option<_>>()
        .ok_or_else(|| CommandError::InvalidParams("footprints must be footprint IDs".into()))?;
    let pitch_nm = params["pitch_nm"].as_i64();
    if pitch_nm.is_some() && !mode.distributes() {
        return Err(CommandError::InvalidParams("pitch_nm requires distribute_x or distribute_y".into()));
    }
    let reference = params["reference_footprint"].as_str();
    if let Some(reference) = reference {
        if mode.distributes() {
            return Err(CommandError::InvalidParams("reference_footprint is only for edge or center alignment".into()));
        }
        let reference = crate::schematic::wiring::parse_id(reference, "footprint-")
            .ok_or_else(|| CommandError::InvalidParams("reference_footprint must be a footprint ID".into()))?;
        ids.retain(|id| *id != reference);
        if ids.is_empty() {
            return Err(CommandError::InvalidParams("select at least one footprint other than the reference".into()));
        }
    }
    let needed = if reference.is_some() {
        1
    } else if pitch_nm.is_some() {
        2
    } else {
        mode.minimum()
    };
    if ids.len() < needed || ids.iter().collect::<std::collections::BTreeSet<_>>().len() != ids.len() {
        return Err(CommandError::InvalidParams(format!("{} needs at least {needed} different footprints", mode.name())));
    }
    let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
    let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
    require_unlocked_placements(project, ids.iter().map(|&id| project.board.placement(id)))?;
    let deltas = if let Some(pitch_nm) = pitch_nm {
        pitch_distribution(&project.board, &ids, mode, pitch_nm)?
    } else {
        let mut wanted: std::collections::BTreeSet<String> = ids.iter().map(|id| format!("footprint-{id}")).collect();
        let mut found: std::collections::BTreeMap<String, [i64; 4]> = if let Some(reference) = reference {
            wanted.insert(reference.to_owned());
            view.footprints_for_ids(&wanted).map(|f| (f.id.clone(), contour_bounds(&f))).collect()
        } else {
            view.footprints_for_ids(&wanted).map(|f| (f.id.clone(), bounds(&f))).collect()
        };
        let reference =
            reference.map(|id| found.remove(id).ok_or_else(|| CommandError::NotFound(format!("unknown reference footprint {id}")))).transpose()?;
        let boxes = ids
            .iter()
            .map(|id| found.remove(&format!("footprint-{id}")))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| CommandError::NotFound("unknown footprint ID".into()))?;
        alignment(mode, &boxes, reference)?
    };
    if deltas.iter().all(|delta| *delta == (0, 0)) {
        return Ok(None);
    }
    // The selected parts and the fixed reference stay where the alignment puts them.
    let fixed: std::collections::BTreeSet<u64> =
        ids.iter().copied().chain(reference.and_then(|id| crate::schematic::wiring::parse_id(id, "footprint-"))).collect();
    let mut next = project.clone();
    let board = Arc::make_mut(&mut next.board);
    let mut moved_ids = std::collections::BTreeSet::new();
    for (id, (dx, dy)) in ids.iter().zip(deltas) {
        if (dx, dy) == (0, 0) {
            continue;
        }
        moved_ids.insert(format!("footprint-{id}"));
        let index = board.footprints.binary_search_by_key(id, |f| f.id).map_err(|_| CommandError::NotFound("unknown footprint ID".into()))?;
        let footprint = &mut board.footprints[index];
        let moved = Point { x_nm: footprint.x_nm.saturating_add(dx), y_nm: footprint.y_nm.saturating_add(dy) };
        (footprint.x_nm, footprint.y_nm) = (moved.x_nm, moved.y_nm);
        if !footprint.valid() {
            return Err(CommandError::InvalidParams("the alignment would move a footprint outside the coordinate range".into()));
        }
    }
    moved_ids.extend(super::relations::follow(project, &mut next, &fixed)?.into_iter().map(|id| format!("footprint-{id}")));
    Ok(Some((next, moved_ids)))
}

impl Session {
    /// Validate revision, identity and transform before replacing a board snapshot. An optional
    /// `side` (front or back) places the footprint on that side; omitted keeps its side. Track
    /// ends on its pads follow them (see `track::carry_copper`). Refuse a changed transform if
    /// the placement is locked or moved pads or tracks would join two nets. Mapping, component identity and schematic
    /// geometry are retained; unchanged input creates no history. Returns the tracks whose ends
    /// followed the pads, empty when nothing moved or no track end sat on a moved pad.
    /// With `drag_tracks: false` no track follows; copper stays as drawn, also circular tracks.
    /// `dry_run: true` plans and refuses the same way but publishes nothing.
    pub(crate) fn set_footprint_transform(&mut self, params: &Value) -> Result<DraggedTracks, CommandError> {
        let planned = self.transformed_footprint(params)?;
        self.commit_planned_move(planned.next, planned.poses, params)?;
        Ok(planned.dragged)
    }

    /// Plan [`Self::set_footprint_transform`] without publishing it: the unprepared candidate, or
    /// `None` for an unchanged transform, the footprints that would move (the part and the parts
    /// that follow it to keep its dimensions, see `relations::follow`) and the tracks whose ends
    /// would follow. Refuses as
    /// `set_footprint_transform`.
    pub(crate) fn transformed_footprint(&self, params: &Value) -> Result<PlannedMove, CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let id = params["footprint"].as_str().and_then(|id| crate::schematic::wiring::parse_id(id, "footprint-"));
        let index = project
            .board
            .footprints
            .binary_search_by_key(&id.unwrap_or_default(), |f| f.id)
            .map_err(|_| CommandError::NotFound("unknown footprint ID".to_owned()))?;
        let current = &project.board.footprints[index];
        let mut footprint = current.clone();
        footprint.x_nm = params["x_nm"].as_i64().unwrap_or_default();
        footprint.y_nm = params["y_nm"].as_i64().unwrap_or_default();
        footprint.rotation = params["rotation"].as_u64().unwrap_or_default() as u16;
        match params.get("side").and_then(Value::as_str) {
            None => {}
            Some("front") => footprint.bottom = false,
            Some("back") => footprint.bottom = true,
            Some(_) => return Err(CommandError::InvalidParams("side must be front or back".to_owned())),
        }
        if !footprint.valid() {
            return Err(CommandError::InvalidParams("invalid footprint transform".to_owned()));
        }
        if (current.x_nm, current.y_nm, current.rotation, current.bottom) == (footprint.x_nm, footprint.y_nm, footprint.rotation, footprint.bottom) {
            return Ok(PlannedMove::unchanged(project));
        }
        require_unlocked_placements(project, [Some(current)])?;
        let mut next = project.clone();
        Arc::make_mut(&mut next.board).footprints[index] = footprint;
        let followers = super::relations::follow(project, &mut next, &std::collections::BTreeSet::from([current.id]))?;
        let moved = std::iter::once(current.id).chain(followers).map(|id| format!("footprint-{id}")).collect();
        let dragged =
            if leaves_tracks(params) { super::track::leave_copper(&next, &moved)? } else { super::track::carry_copper(project, &mut next, &moved)? };
        Ok(PlannedMove { next: Some(next), moved, poses: vec![current.id], dragged })
    }

    /// The `detached_tracks` report of a `planned` move that leaves tracks in place: the track ends
    /// that lose a moved pad. Empty for a move that changes nothing.
    pub(crate) fn detached_tracks(&self, planned: &PlannedMove) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.board_target().ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let view = |project| Project::board_view(project, target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()));
        Ok(super::track::detached_report(view(project)?, view(planned.next.as_ref().unwrap_or(project))?, &planned.moved))
    }
}

/// Whether a footprint transform leaves attached tracks in place (`drag_tracks: false`).
pub(crate) fn leaves_tracks(params: &Value) -> bool {
    params["drag_tracks"].as_bool() == Some(false)
}

#[cfg(test)]
mod tests;
