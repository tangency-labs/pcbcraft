//! Check authored legend ink against the same-face openings plotted to solder mask: pad
//! apertures, mechanical slots, mask artwork and the faces via protection leaves open.

use super::{BoardView, Contour, Findings, Kind, Point, Violation};
use crate::board::{
    arc::{Direction, geometry::ArcGeometry},
    clearance::index::Tree,
    definition::GraphicPurpose,
    drawing::DrawingArc,
    fabrication::{DEFAULT_SILK_NM, OUTLINE_NM, aperture_copper_faces},
    geometry::ArcEdge,
    setup::{Layer, LayerPurpose, Side},
    view::FootprintView,
};
use crate::library_graphics::Curve;
use std::{collections::BTreeSet, sync::Arc, vec::IntoIter};
use uuid::Uuid;

/// One plotted mask opening contour. `item` names the object for findings; `owner` is unique
/// per opening-producing object (one pad, slot, mask graphic or drawing), so contours of one
/// object can be told apart from those of another object with the same name. All contours of one
/// owner are captured together, so they are consecutive on each face.
pub(super) struct Shape {
    pub(super) item: Arc<str>,
    pub(super) owner: usize,
    pub(super) contour: Contour,
}

/// Openings on both mask faces after the silkscreen check, with the reasons an opening could
/// not be resolved. The solder mask sliver check consumes them.
pub(super) struct Openings {
    /// Plotted openings of the front (0) and back (1) mask faces.
    pub(super) faces: [Vec<Shape>; 2],
    /// Why some opening is missing: a reason, a representative point and the named objects.
    pub(super) incomplete: Vec<(String, Point, Vec<String>)>,
}

/// One object's legend strokes on one face (0 front, 1 back).
pub(super) struct Ink {
    pub(super) item: Arc<str>,
    pub(super) side: usize,
    pub(super) strokes: Vec<Contour>,
}

/// Collect the resolved openings and physical legend paths, grouped by face and object.
pub(super) struct Capture {
    /// Leaves out artwork drawn on any other mask layer. Pads, slots and vias open both faces.
    /// Set only for DXF output, which also keeps the exact edge of circular mask artwork;
    /// design checks keep the sampled chords that the Gerber plots.
    mask_layer: Option<Uuid>,
    layers: Vec<Layer>,
    copper: [Option<Uuid>; 2],
    unresolved_pad: Option<Point>,
    openings: [Vec<Shape>; 2],
    /// Owner identity handed to the next opening-producing object.
    owners: usize,
    ink: Vec<Ink>,
    errors: Vec<(String, Point, Vec<String>)>,
}

/// Front and back have independent mask openings even when the copper belongs to one pad.
fn face(side: Side) -> usize {
    usize::from(side == Side::Back)
}

/// Append the contours of one drawn path to `shapes`, never replacing what is there: the filled
/// interior when `filled` and there are three or more points, then, for a positive `width`, a
/// round-ended stroke along each edge. A path whose points all coincide gives one dot. An edge
/// named in `arcs` is stroked along its circle; when that arc does not resolve, the edge is
/// left out rather than drawn as a straight line. No width or zero width strokes nothing.
pub(in crate::board) fn artwork_with_arcs(
    shapes: &mut Vec<Contour>,
    points: &[Point],
    closed: bool,
    filled: bool,
    width: Option<i64>,
    arcs: &[DrawingArc],
) {
    if filled && points.len() >= 3 {
        shapes.push(Contour::polygon(points.into(), 0));
    }
    let Some(radius) = width.filter(|width| *width > 0).map(|width| width as f64 / 2.) else { return };
    // One point, or a tiny arc whose points all round to one place, still prints a dot.
    if let Some(point) = points.first().filter(|first| points.iter().all(|point| point == *first)) {
        shapes.push(Contour::capsule(*point, *point, radius));
    }
    let count = if closed { points.len() } else { points.len().saturating_sub(1) };
    for index in 0..count {
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        if a == b {
            continue;
        }
        if let Some(arc) = arcs.iter().find(|arc| arc.edge == index) {
            if let Ok(geometry) =
                ArcGeometry::from_edge_with_radius(ArcEdge { center: arc.center, start: a, end: b, direction: arc.direction }, radius)
            {
                shapes.push(Contour::from_arc(geometry));
            }
        } else {
            shapes.push(Contour::capsule(a, b, radius));
        }
    }
}

/// The signed sweep of `curve` in board coordinates. The placed path shows which way it runs,
/// also on a mirrored part. `None` when the path is too short to turn, or when rounding of its
/// points could account for the turn, so that the direction is not known; callers then use
/// the sampled path.
pub(in crate::board) fn curve_sweep(curve: Curve, points: &[Point]) -> Option<f64> {
    /// How far a placed sample can lie from the true curve: rounded once in the library and
    /// once more when placed.
    const ROUNDING_NM: f64 = std::f64::consts::SQRT_2;
    let from = |point: &Point| [(point.x_nm - curve.center.x_nm) as f64, (point.y_nm - curve.center.y_nm) as f64];
    let offsets: Vec<_> = points.iter().map(from).collect();
    // Over the whole path, as neighboring points of a small arc can round to the same place.
    let turn: f64 = offsets.windows(2).map(|pair| pair[0][0] * pair[1][1] - pair[0][1] * pair[1][0]).sum();
    // Moving sample j changes the turn by its offset crossed with the step from sample j - 1 to
    // sample j + 1, so the slack follows the path's length rather than the radius times the
    // number of samples. Each step is measured between rounded points, hence the extra margin.
    let none = [0.; 2];
    let moved: f64 = (0..offsets.len())
        .map(|index| {
            let next = offsets.get(index + 1).unwrap_or(&none);
            let previous = index.checked_sub(1).and_then(|previous| offsets.get(previous)).unwrap_or(&none);
            ((next[0] - previous[0]).hypot(next[1] - previous[1]) + 2. * ROUNDING_NM) * ROUNDING_NM
        })
        .sum();
    let slack = moved + offsets.len().saturating_sub(1) as f64 * ROUNDING_NM * ROUNDING_NM;
    (turn.abs() > slack).then(|| f64::from(curve.sweep_degrees).to_radians().copysign(turn))
}

/// The ink of a printed circle or arc with its exact edge. `None` when the rounded ends of an
/// arc do not lie on one circle; its sampled path is printed then.
pub(in crate::board) fn curve_ink(curve: Curve, points: &[Point], filled: bool, stroke_nm: i64) -> Option<Vec<Contour>> {
    let Curve { center, radius_nm, sweep_degrees } = curve;
    if !filled && stroke_nm <= 0 {
        return Some(Vec::new());
    }
    let half = stroke_nm as f64 / 2.;
    if sweep_degrees >= 360 && filled {
        return Some(vec![Contour::capsule(center, center, radius_nm as f64 + half)]);
    }
    let edge = |start: Point, end: Point, direction: Direction| {
        ArcGeometry::from_edge_with_radius(ArcEdge { center, start, end, direction }, half).ok().map(Contour::from_arc)
    };
    if sweep_degrees >= 360 {
        let [east, west] = [radius_nm, -radius_nm].map(|x| Point { x_nm: center.x_nm + x, ..center });
        return Some(vec![edge(east, west, Direction::Clockwise)?, edge(west, east, Direction::Clockwise)?]);
    }
    // Y points down: increasing angles run clockwise on screen.
    let direction = if curve_sweep(curve, points)? > 0. { Direction::Clockwise } else { Direction::Counterclockwise };
    Some(vec![edge(*points.first()?, *points.last()?, direction)?])
}

/// Append round-ended strokes and the optional filled interior, as plotted by fabrication.
fn artwork(shapes: &mut Vec<Contour>, points: &[Point], closed: bool, filled: bool, width: Option<i64>) {
    artwork_with_arcs(shapes, points, closed, filled, width, &[]);
}

impl Capture {
    /// Match the default fabrication package, which includes both mask faces even
    /// when the board has no authored mask layer IDs.
    pub(super) fn new(view: BoardView<'_>) -> Self {
        let layers = view.layers();
        let copper = view.setup().map_or([None; 2], aperture_copper_faces);
        Self {
            mask_layer: None,
            layers,
            copper,
            unresolved_pad: None,
            openings: [Vec::new(), Vec::new()],
            owners: 0,
            ink: Vec::new(),
            errors: Vec::new(),
        }
    }

    /// Allocate a fresh owner identity for the next opening-producing object.
    fn owner(&mut self) -> usize {
        self.owners += 1;
        self.owners
    }

    /// Append one placed footprint's pad apertures, explicit mask artwork, and full legend.
    pub(super) fn footprint(&mut self, view: BoardView<'_>, footprint: &FootprintView<'_>) {
        let mut strokes = Vec::new();
        for graphic in footprint.graphics.iter().filter(|graphic| graphic.purpose == GraphicPurpose::Silkscreen) {
            // Filled artwork checks its whole interior, as fabrication plots it.
            let filled = !graphic.triangles.is_empty();
            let points = match graphic.points.as_slice() {
                [first, .., last] if filled && first == last => &graphic.points[..graphic.points.len() - 1],
                points => points,
            };
            artwork(&mut strokes, points, graphic.closed, filled, Some(graphic.stroke_nm.unwrap_or(DEFAULT_SILK_NM)));
        }
        if !strokes.is_empty() {
            self.ink.push(Ink { item: Arc::from(footprint.id.as_str()), side: usize::from(footprint.bottom), strokes });
        }
        for pad in footprint.pads.iter().filter(|pad| pad.copper.is_some()) {
            if self.copper[0].is_none() {
                self.unresolved_pad.get_or_insert(pad.center);
                continue;
            }
            if let Some(error) = pad.aperture_error() {
                self.errors.push((error.into(), pad.center, vec![format!("{}:{}", footprint.id, pad.number)]));
                continue;
            }
            let owner = self.owner();
            for side in [Side::Front, Side::Back] {
                let index = face(side);
                if let Some(land) = pad.solder_mask_opening(side, self.copper[index]) {
                    let item = Arc::from(format!("{}:{}", footprint.id, pad.number));
                    self.openings[index].push(Shape { item, owner, contour: land.contour() });
                }
            }
        }
        for graphic in &footprint.user_graphics {
            if self.mask_layer.is_some_and(|only| only != graphic.layer) {
                continue;
            }
            let Some(side) =
                self.layers.iter().find(|layer| layer.id == graphic.layer && layer.purpose == LayerPurpose::Mask).and_then(|layer| layer.side)
            else {
                continue;
            };
            let mut shapes = Vec::new();
            let filled = !graphic.triangles.is_empty();
            let exact = graphic.curve.filter(|_| self.mask_layer.is_some());
            match exact.and_then(|curve| curve_ink(curve, &graphic.points, filled, graphic.stroke_nm)) {
                Some(curve) => shapes.extend(curve),
                None => artwork(&mut shapes, &graphic.points, graphic.closed, filled, Some(graphic.stroke_nm)),
            }
            let owner = self.owner();
            Self::openings(&mut self.openings[face(side)], &footprint.id, owner, shapes);
        }
        let board = &view.project().board;
        let raw = view.placement(&footprint.id);
        if let Some((raw, definition)) = raw.and_then(|raw| Some((raw, board.definition_for(raw)?))) {
            for (index, slot) in definition.mechanical_slots.iter().enumerate() {
                let Some(placed) = slot.resolve(raw.point(slot.center), raw.rotation, raw.bottom) else { continue };
                let [a, b] = placed.cap_centres();
                let owner = self.owner();
                for (side, enabled) in [(usize::from(raw.bottom), slot.mounting_mask), (usize::from(!raw.bottom), slot.opposite_mask)] {
                    if enabled {
                        self.openings[side].push(Shape {
                            item: Arc::from(format!("{}:slot:{}", footprint.id, index + 1)),
                            owner,
                            contour: Contour::capsule(a, b, placed.width_nm() as f64 / 2.),
                        });
                    }
                }
            }
        }
    }

    /// Append the via openings fabrication plots to each mask face: a round opening at the
    /// via pad diameter, named by the via ID, on every face its protection leaves open. Open
    /// vias open both faces and a one-sided tent opens only its uncovered face; vias that are
    /// tented, plugged, filled or of unspecified protection open neither, and a blind or buried via
    /// opens no face that its span does not reach. Each via is one
    /// owner, so its two faces are never measured against each other.
    fn vias(&mut self, view: BoardView<'_>) {
        for via in view.vias() {
            let Some(protection) = view.via_protection(via) else { continue };
            let owner = self.owner();
            let item: Arc<str> = Arc::from(via.id.to_string());
            for side in [Side::Front, Side::Back] {
                if protection.opens_mask(side == Side::Back) && view.via_on_face(via, side == Side::Back) {
                    let contour = Contour::capsule(via.at, via.at, via.diameter_nm as f64 / 2.);
                    self.openings[face(side)].push(Shape { item: Arc::clone(&item), owner, contour });
                }
            }
        }
    }

    /// Append every contour of one opening-producing object under one name and owner.
    fn openings(to: &mut Vec<Shape>, item: &str, owner: usize, contours: Vec<Contour>) {
        let item = Arc::from(item);
        to.extend(contours.into_iter().map(|contour| Shape { item: Arc::clone(&item), owner, contour }));
    }

    /// Append standalone legend and mask markings and the vias left open in the mask, then
    /// index only the opening envelopes.
    /// Legend closer than `clearance_nm` to an opening, or touching it, is a finding.
    /// Unresolved openings are reported as silkscreen findings only when there is legend to
    /// check; they are retained for the solder mask sliver check either way.
    pub(super) fn finish(self, view: BoardView<'_>, clearance_nm: i64, found: &mut Findings) -> Check {
        let (errors, check) = self.resolve(view, clearance_nm);
        for error in errors {
            found.push(error);
        }
        check
    }

    /// [`Self::finish`], returning the findings it would push before any ink is compared: the
    /// unresolved setup and aperture errors, listed only when the board has legend ink.
    pub(super) fn resolve(mut self, view: BoardView<'_>, clearance_nm: i64) -> (Vec<Violation>, Check) {
        for drawing in view.drawings() {
            let Some(layer) = self.layers.iter().find(|layer| layer.id == drawing.layer) else { continue };
            let Some(side) = layer.side.map(face) else { continue };
            if !matches!(layer.purpose, LayerPurpose::Silkscreen | LayerPurpose::Mask) {
                continue;
            }
            if layer.purpose == LayerPurpose::Mask && self.mask_layer.is_some_and(|only| only != layer.id) {
                continue;
            }
            let mut shapes = Vec::new();
            if drawing.text.is_some() {
                for path in view.drawing_text_paths(&drawing) {
                    artwork(&mut shapes, &path, false, false, drawing.stroke_nm);
                }
            } else if drawing.code.is_some() {
                for rect in view.drawing_code_ink(&drawing) {
                    artwork(&mut shapes, &rect.corners(), true, true, None);
                }
            } else {
                let stroke = if drawing.filled { drawing.stroke_nm } else { drawing.stroke_nm.or(Some(OUTLINE_NM)) };
                artwork_with_arcs(&mut shapes, &drawing.points, drawing.closed, drawing.filled, stroke, &drawing.arcs);
            }
            if shapes.is_empty() {
                continue;
            }
            let id = drawing.id.to_string();
            if layer.purpose == LayerPurpose::Mask {
                let owner = self.owner();
                Self::openings(&mut self.openings[side], &id, owner, shapes);
            } else {
                self.ink.push(Ink { item: Arc::from(id), side, strokes: shapes });
            }
        }
        self.vias(view);
        let mut incomplete = Vec::new();
        if let Some(at) = self.unresolved_pad {
            incomplete.push(("initialize the board setup to resolve pad mask openings".to_string(), at, Vec::new()));
        }
        incomplete.extend(self.errors);
        let errors = if !self.ink.is_empty() {
            incomplete.iter().map(|(reason, at, items)| unavailable(reason, *at, items.clone())).collect()
        } else {
            Vec::new()
        };
        let trees = self.openings.each_ref().map(|openings| Tree::new(openings.iter().map(|shape| shape.contour.bounds()).collect()));
        let check = Check { ink: self.ink.into_iter(), openings: self.openings, trees, current: None, clearance: clearance_nm as f64, incomplete };
        (errors, check)
    }
}

/// The openings of the solder mask layer `layer` on `side`: the pad apertures, mechanical slots
/// and open vias of that face, and the artwork drawn on this layer. Returns why when an opening cannot be resolved.
pub(in crate::board) fn mask_openings(view: BoardView<'_>, side: Side, layer: Uuid) -> Result<Vec<Contour>, String> {
    let mut capture = Capture { mask_layer: Some(layer), ..Capture::new(view) };
    for footprint in view.footprints() {
        capture.footprint(view, &footprint);
    }
    // The clearance is for legend beside an opening, which this does not check.
    let Openings { faces: [front, back], incomplete } = capture.finish(view, 0, &mut Findings::default()).into_openings();
    if let Some((reason, ..)) = incomplete.into_iter().next() {
        return Err(reason);
    }
    Ok(if side == Side::Front { front } else { back }.into_iter().map(|shape| shape.contour).collect())
}

fn unavailable(reason: &str, at: Point, items: Vec<String>) -> Violation {
    Violation {
        origin: super::Origin::Standard,
        kind: Kind::SilkscreenUnavailable,
        message: format!("Silkscreen clearance could not be checked: {reason}"),
        at,
        items,
        clearance: None,
        nets: Vec::new(),
        measure: None,
    }
}

struct Cursor {
    ink: Ink,
    stroke: usize,
    candidates: Option<IntoIter<usize>>,
    listed: BTreeSet<Arc<str>>,
}

/// Walk the same indexed comparisons for both synchronous and incremental DRC.
pub(super) struct Check {
    ink: IntoIter<Ink>,
    openings: [Vec<Shape>; 2],
    trees: [Tree; 2],
    current: Option<Cursor>,
    clearance: f64,
    incomplete: Vec<(String, Point, Vec<String>)>,
}

impl Check {
    /// Release the captured openings and unresolved-opening reasons once the legend has been
    /// checked, so the solder mask sliver check measures exactly the same openings.
    pub(super) fn into_openings(self) -> Openings {
        Openings { faces: self.openings, incomplete: self.incomplete }
    }

    /// Spend one work unit on advancing a cursor, looking up candidates or comparing a pair.
    /// Report at most one measured clearance finding per ink object and opening object,
    /// independent of stroke count; unmeasurable strokes are not recorded as listed and may
    /// produce multiple `SilkscreenUnavailable` findings for the same ink and opening.
    pub(super) fn step(&mut self, budget: usize, found: &mut Findings) -> bool {
        for _ in 0..budget {
            let Some(cursor) = &mut self.current else {
                let Some(ink) = self.ink.next() else { return true };
                self.current = Some(Cursor { ink, stroke: 0, candidates: None, listed: BTreeSet::new() });
                continue;
            };
            let Some(stroke) = cursor.ink.strokes.get(cursor.stroke) else {
                self.current = None;
                continue;
            };
            let side = cursor.ink.side;
            let Some(candidates) = &mut cursor.candidates else {
                cursor.candidates = Some(self.trees[side].candidates(stroke.bounds(), self.clearance).into_iter());
                continue;
            };
            let Some(index) = candidates.next() else {
                cursor.candidates = None;
                cursor.stroke += 1;
                continue;
            };
            if let Some(finding) = compare(&self.openings[side][index], self.clearance, side, &cursor.ink.item, stroke, &mut cursor.listed) {
                found.push(finding);
            }
        }
        false
    }

    /// Every finding of one ink object, in the order [`Self::step`] reports them. They depend
    /// only on the ink, the clearance and the openings on its face within the clearance of a
    /// stroke's bounds.
    pub(super) fn ink_findings(&self, ink: &Ink) -> Vec<Violation> {
        let mut listed = BTreeSet::new();
        let mut found = Vec::new();
        for stroke in &ink.strokes {
            for index in self.trees[ink.side].candidates(stroke.bounds(), self.clearance) {
                found.extend(compare(&self.openings[ink.side][index], self.clearance, ink.side, &ink.item, stroke, &mut listed));
            }
        }
        found
    }

    /// Ink objects not yet stepped through, in report order; all of them before the first step.
    pub(super) fn inks(&self) -> &[Ink] {
        self.ink.as_slice()
    }

    /// Resolved openings of one face (0 front, 1 back), in capture order.
    pub(super) fn openings(&self, side: usize) -> &[Shape] {
        &self.openings[side]
    }

    /// The legend-to-opening clearance, in nanometers.
    pub(super) fn clearance(&self) -> f64 {
        self.clearance
    }
}

/// Compare one stroke of `ink` with one opening on its face. At most one measured result is
/// reported per ink object and opening object: `listed` holds the openings already reported.
fn compare(opening: &Shape, clearance: f64, side: usize, ink: &str, stroke: &Contour, listed: &mut BTreeSet<Arc<str>>) -> Option<Violation> {
    if listed.contains(&opening.item) {
        return None;
    }
    let gap = stroke.clearance_gap(&opening.contour, stroke.gap(&opening.contour), clearance);
    let unknown = gap == f64::MIN_POSITIVE;
    if !(unknown || gap < clearance || gap <= 0.0) {
        return None;
    }
    let mut items = vec![ink.to_owned(), opening.item.to_string()];
    items.sort();
    items.dedup();
    let at = stroke.gap_midpoint(&opening.contour);
    if unknown {
        return Some(unavailable("could not measure an opening", at, items));
    }
    listed.insert(Arc::clone(&opening.item));
    let face = if side == 0 { "Front" } else { "Back" };
    let (shown, required) = crate::board::gap_text::gap_and_rule_mm(gap.max(0.), clearance);
    let message = format!("{face} silkscreen to solder-mask opening: {shown}, required {required}");
    Some(Violation {
        origin: super::Origin::Standard,
        kind: Kind::SilkscreenClearance,
        message,
        at,
        items,
        clearance: None,
        nets: Vec::new(),
        measure: Some(super::Measure::new(gap, clearance.round() as i64)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ADD_DRAWING, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR, Session,
        board::{
            assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
            definition::read_saved,
        },
        kicad_import,
    };
    use serde_json::json;

    /// A turn that rounding of the samples could produce gives no direction, so output falls
    /// back to the sampled path; a real arc keeps the sign its points run in.
    #[test]
    fn curve_direction_needs_a_turn_beyond_rounding() {
        let at = |x_nm, y_nm| Point { x_nm, y_nm };
        let tiny = Curve { center: at(0, 0), radius_nm: 2, sweep_degrees: 30 };
        assert_eq!(curve_sweep(tiny, &[at(-1, 2), at(-1, 1)]), None);
        let arc = Curve { center: at(0, 0), radius_nm: 1_000_000, sweep_degrees: 90 };
        let quarter = [at(1_000_000, 0), at(707_107, 707_107), at(0, 1_000_000)];
        assert_eq!(curve_sweep(arc, &quarter), Some(90_f64.to_radians()));
        let reversed: Vec<_> = quarter.into_iter().rev().collect();
        assert_eq!(curve_sweep(arc, &reversed), Some(-90_f64.to_radians()));
    }

    /// The footprint catalog offers each Basic components footprint at the newest revision the
    /// bundled library holds, and that revision, placed alone, has no silkscreen findings
    /// under the default rules (#904).
    #[test]
    fn bundled_footprints_clear_their_own_mask_openings() {
        let (_, documents) = crate::library::bundled_documents().find(|(id, _)| *id == "basic-components").unwrap();
        let mut newest = std::collections::BTreeMap::new();
        for (_, text) in documents.iter().filter(|(path, _)| path.starts_with("footprints/")) {
            let item = read_saved(text.as_bytes()).unwrap();
            let revision = newest.entry(item.id.clone()).or_insert(item.revision);
            *revision = (*revision).max(item.revision);
        }
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        let catalog = s.project().unwrap().footprint_catalog();
        assert_eq!(catalog.iter().map(|item| (item.id.clone(), item.revision)).collect::<std::collections::BTreeMap<_, _>>(), newest);
        let mut found = Vec::new();
        for footprint in catalog {
            let mut s = Session::default();
            s.apply("project.new", &json!({"create_board":true})).unwrap();
            s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
            s.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
            let component = format!("component-{}", s.project().unwrap().symbols[0].component);
            let unconnected: Vec<_> = footprint.pads.iter().map(|pad| &pad.number).filter(|number| !["1", "2"].contains(&number.as_str())).collect();
            let label = format!("{} r{}", footprint.id, footprint.revision);
            let assignment = json!({"component":component,"library":footprint.library,"definition":footprint.id,"definition_revision":footprint.revision,
                "mapping":{"1":"1","2":"2"},"unconnected_pads":unconnected,"expected_revision":s.revision()});
            s.apply(ASSIGN_FOOTPRINT, &assignment).unwrap_or_else(|error| panic!("{label}: {error}"));
            s.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
            let report = s.check_design(&json!({})).unwrap();
            for violation in report["violations"].as_array().unwrap().iter().filter(|v| v["kind"].as_str().unwrap().starts_with("silkscreen")) {
                found.push(format!("{label}: {} {}", violation["message"], violation["items"]));
            }
        }
        assert!(found.is_empty(), "{found:#?}");
    }

    /// Compare the expanded circular opening by actual distance, respect omitted and opposite
    /// mask faces, and compare default plots and DRC with and without an authored mask layer.
    #[test]
    fn plotted_solder_mask_openings_drive_both_drc_paths() {
        let schematic = r#"(kicad_sch (version 20231120)
          (lib_symbols (symbol "Test:R" (property "Reference" "R") (property "Value" "R")
            (symbol "R_1_1" (pin passive line (at -2.54 0 0) (length 1.27) (name "~") (number "1")))))
          (symbol (lib_id "Test:R") (at 20 20 0) (unit 1) (property "Reference" "R1")))"#;
        let board = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 25 25) (layer "Edge.Cuts"))
          (footprint "Test:Mask" (at 10 10) (layer "F.Cu") (attr board_only) (property "Reference" "R2")
            (pad "1" smd circle (at 0 0) (size 1 1) (layers "F.Cu" "F.Mask") (solder_mask_margin 0.2))
            (pad "2" smd circle (at 4 0) (size 1 1) (layers "F.Cu"))
            (pad "3" smd circle (at 8 0) (size 1 1) (layers "F.Cu" "F.Mask"))))"#;
        let imported = kicad_import::board::import(kicad_import::import(schematic, "Legend clearance").unwrap(), board).unwrap();
        let mut session = Session::default();
        session.open_snapshot(imported.project);
        let layers = session.project().unwrap().boards().next().unwrap().layers();
        let silk = |side| layers.iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(side)).unwrap().id;
        let mut add = |side, points: &[[i64; 2]]| {
            let points: Vec<_> = points.iter().map(|&[x_nm, y_nm]| Point { x_nm, y_nm }).collect();
            session
                .apply(
                    ADD_DRAWING,
                    &json!({"layer":silk(side),"points":points,"closed":false,"stroke_nm":100_000,"expected_revision":session.revision()}),
                )
                .unwrap();
        };
        add(Side::Front, &[[10_900_000, 9_900_000], [10_900_000, 10_000_000], [10_900_000, 10_100_000]]);
        add(Side::Front, &[[10_750_000, 10_750_000], [10_800_000, 10_800_000]]);
        add(Side::Back, &[[10_900_000, 9_900_000], [10_900_000, 10_100_000]]);
        add(Side::Front, &[[14_300_000, 9_900_000], [14_300_000, 10_100_000]]);
        add(Side::Front, &[[18_650_000, 9_900_000], [18_650_000, 10_100_000]]);
        let top_mask = |session: &Session| {
            session
                .project()
                .unwrap()
                .boards()
                .next()
                .unwrap()
                .fabrication_outputs()
                .unwrap()
                .into_iter()
                .find(|file| file.name.ends_with("-Mask_Top.gbr"))
                .unwrap()
                .contents
        };
        let expected_mask = top_mask(&session);
        assert_eq!(expected_mask.matches("D03*").count(), 2, "only the pad openings are plotted");
        let result = session.check_design(&json!({})).unwrap();
        let found: Vec<_> = result["violations"].as_array().unwrap().iter().filter(|v| v["kind"] == "silkscreen_clearance").collect();
        assert_eq!(found.len(), 2, "{result}");
        assert!(found[0]["message"].as_str().unwrap().contains("0.150 mm, required 0.250 mm"));
        assert!(found[1]["message"].as_str().unwrap().contains("0.100 mm, required 0.250 mm"));

        let board = session.project().unwrap().boards().next().unwrap();
        let target = board.target.board;
        let mut setup = serde_json::to_value(board.setup().unwrap()).unwrap();
        setup["layers"].as_array_mut().unwrap().retain(|layer| layer["purpose"] != "mask" || layer["side"] != "front");
        // Exercise a persisted catalog without the optional layer. Interactive setup edits
        // cannot remove an occupied board's existing manufacturing surfaces.
        let mut project = session.snapshot().unwrap();
        let native = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
        native.setup = Some(serde_json::from_value(setup).unwrap());
        session.open_snapshot(project);

        assert_eq!(top_mask(&session), expected_mask, "default plots synthesize the same top mask");
        assert_eq!(session.check_design(&json!({})).unwrap(), result, "the opening is checked without an authored layer");
        let mut job = session.design_check_job(&json!({})).unwrap();
        while !job.step(1) {}
        assert_eq!(json!(job.take_report().unwrap()), result);

        let configuration = json!({
            "board": target, "name": "Legend only", "file_stem": "legend", "units": "mm",
            "gerber_layers": [silk(Side::Front)], "drill": false,
        });
        let configured =
            session.execute(crate::board::fabrication::EXPORT_FABRICATION, &json!({"board":target,"configuration":configuration})).unwrap();
        let files = configured["fabrication"]["files"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        assert!(files[0]["name"].as_str().unwrap().ends_with("-Silkscreen_Top.gbr"));
    }

    /// A filled silkscreen rectangle on a part footprint covers the pad's mask opening inside
    /// it, so DRC reports it; the same rectangle as an outline stays clear of the opening.
    #[test]
    fn filled_footprint_silkscreen_checks_its_interior() {
        let schematic = r#"(kicad_sch (version 20231120)
          (lib_symbols (symbol "Test:R" (property "Reference" "R") (property "Value" "R")
            (symbol "R_1_1" (pin passive line (at -2.54 0 0) (length 1.27) (name "~") (number "1")))))
          (symbol (lib_id "Test:R") (at 20 20 0) (unit 1) (property "Reference" "R1")))"#;
        let findings = |fill: &str| {
            let board = format!(
                r#"(kicad_pcb (version 20260206)
                  (gr_rect (start 0 0) (end 25 25) (layer "Edge.Cuts"))
                  (footprint "Test:Mark" (at 10 10) (layer "F.Cu") (property "Reference" "R1")
                    (pad "1" smd circle (at 0 0) (size 1 1) (layers "F.Cu" "F.Mask"))
                    (fp_rect (start -2 -2) (end 2 2) (stroke (width 0.12) (type solid)) (fill {fill}) (layer "F.SilkS"))))"#
            );
            let imported = kicad_import::board::import(kicad_import::import(schematic, "Filled legend").unwrap(), &board).unwrap();
            let mut session = Session::default();
            session.open_snapshot(imported.project);
            let report = session.check_design(&json!({})).unwrap();
            report["violations"].as_array().unwrap().iter().filter(|v| v["kind"] == "silkscreen_clearance").count()
        };
        assert_eq!(findings("none"), 0, "the outline is 1.5 mm from the opening");
        assert_eq!(findings("solid"), 1, "the filled interior covers the opening");
    }
}
