//! Check authored legend ink against the same-face openings plotted to solder mask.

use super::{BoardView, Contour, Findings, Kind, Point, Violation};
use crate::board::{
    arc::geometry::ArcGeometry,
    clearance::index::Tree,
    definition::GraphicPurpose,
    drawing::Drawing,
    fabrication::{DEFAULT_SILK_NM, OUTLINE_NM, aperture_copper_faces},
    setup::{Layer, LayerPurpose, Side},
    view::FootprintView,
};
use std::{collections::BTreeSet, sync::Arc, vec::IntoIter};
use uuid::Uuid;

struct Shape {
    item: Arc<str>,
    contour: Contour,
}

struct Ink {
    item: Arc<str>,
    side: usize,
    strokes: Vec<Contour>,
}

/// Collect the resolved openings and physical legend paths, grouped by face and object.
pub(super) struct Capture {
    layers: Vec<Layer>,
    copper: [Option<Uuid>; 2],
    unresolved_pad: Option<Point>,
    openings: [Vec<Shape>; 2],
    ink: Vec<Ink>,
    errors: Vec<Violation>,
}

/// Front and back have independent mask openings even when the copper belongs to one pad.
fn face(side: Side) -> usize {
    usize::from(side == Side::Back)
}

/// Append round-ended strokes and the optional filled interior, as plotted by fabrication.
fn artwork(shapes: &mut Vec<Contour>, points: &[Point], closed: bool, filled: bool, width: Option<i64>) {
    if filled && points.len() >= 3 {
        shapes.push(Contour::polygon(points.into(), 0));
    }
    let Some(radius) = width.filter(|width| *width > 0).map(|width| width as f64 / 2.) else { return };
    if let [point] = points {
        shapes.push(Contour::capsule(*point, *point, radius));
    }
    let edges = points.iter().zip(points.iter().cycle().skip(1));
    let count = if closed { points.len() } else { points.len().saturating_sub(1) };
    shapes.extend(edges.take(count).filter(|(a, b)| a != b).map(|(&a, &b)| Contour::capsule(a, b, radius)));
}

/// Append round-ended strokes (including exact circular-arc edges) and any filled interior.
/// Fails closed with the anchor point and reason if a curved edge cannot be resolved.
fn drawing_artwork(shapes: &mut Vec<Contour>, drawing: &Drawing, width: Option<i64>) -> Result<(), (Point, String)> {
    if drawing.arcs.is_empty() {
        artwork(shapes, &drawing.points, drawing.closed, drawing.filled, width);
        return Ok(());
    }
    let anchor = drawing.points.first().copied().unwrap_or(Point { x_nm: 0, y_nm: 0 });
    if drawing.filled {
        return Err((anchor, "filled drawings with circular-arc edges are unsupported".into()));
    }
    let count = if drawing.closed { drawing.points.len() } else { drawing.points.len().saturating_sub(1) };
    if drawing.arcs.iter().any(|arc| arc.edge >= count) {
        return Err((anchor, "circular-arc edge index is out of range".into()));
    }
    let Some(width_nm) = width.filter(|&width| width > 0) else { return Ok(()) };
    let radius = width_nm as f64 / 2.;
    if let [point] = drawing.points.as_slice() {
        shapes.push(Contour::capsule(*point, *point, radius));
        return Ok(());
    }
    for edge in 0..count {
        let a = drawing.points[edge];
        let b = drawing.points[(edge + 1) % drawing.points.len()];
        if let Some(arc) = drawing.arcs.iter().find(|arc| arc.edge == edge) {
            let geometry = ArcGeometry::from_parts(arc.center, a, b, arc.direction, width_nm).map_err(|error| (a, error))?;
            shapes.push(Contour::from_arc(geometry));
        } else if a != b {
            shapes.push(Contour::capsule(a, b, radius));
        }
    }
    Ok(())
}

impl Capture {
    /// Match the default fabrication package, which includes both mask faces even
    /// when the board has no authored mask layer IDs.
    pub(super) fn new(view: BoardView<'_>) -> Self {
        let layers = view.layers();
        let copper = view.setup().map_or([None; 2], aperture_copper_faces);
        Self { layers, copper, unresolved_pad: None, openings: [Vec::new(), Vec::new()], ink: Vec::new(), errors: Vec::new() }
    }

    /// Append one placed footprint's pad apertures, explicit mask artwork, and full legend.
    pub(super) fn footprint(&mut self, view: BoardView<'_>, footprint: &FootprintView<'_>) {
        let mut strokes = Vec::new();
        for graphic in footprint.graphics.iter().filter(|graphic| graphic.purpose == GraphicPurpose::Silkscreen) {
            artwork(&mut strokes, &graphic.points, graphic.closed, false, Some(graphic.stroke_nm.unwrap_or(DEFAULT_SILK_NM)));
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
                self.errors.push(unavailable(error, pad.center, vec![format!("{}:{}", footprint.id, pad.number)]));
                continue;
            }
            for side in [Side::Front, Side::Back] {
                let index = face(side);
                if let Some(land) = pad.solder_mask_opening(side, self.copper[index]) {
                    self.openings[index].push(Shape { item: Arc::from(format!("{}:{}", footprint.id, pad.number)), contour: land.contour() });
                }
            }
        }
        for graphic in &footprint.user_graphics {
            let Some(side) =
                self.layers.iter().find(|layer| layer.id == graphic.layer && layer.purpose == LayerPurpose::Mask).and_then(|layer| layer.side)
            else {
                continue;
            };
            let mut shapes = Vec::new();
            artwork(&mut shapes, &graphic.points, graphic.closed, !graphic.triangles.is_empty(), Some(graphic.stroke_nm));
            Self::openings(&mut self.openings[face(side)], &footprint.id, shapes);
        }
        let board = &view.project().board;
        let raw = view.placement(&footprint.id);
        if let Some((raw, definition)) = raw.and_then(|raw| Some((raw, board.definition_for(raw)?))) {
            for (index, slot) in definition.mechanical_slots.iter().enumerate() {
                let Some(placed) = slot.resolve(raw.point(slot.center), raw.rotation, raw.bottom) else { continue };
                let [a, b] = placed.cap_centres();
                for (side, enabled) in [(usize::from(raw.bottom), slot.mounting_mask), (usize::from(!raw.bottom), slot.opposite_mask)] {
                    if enabled {
                        self.openings[side].push(Shape {
                            item: Arc::from(format!("{}:slot:{}", footprint.id, index + 1)),
                            contour: Contour::capsule(a, b, placed.width_nm() as f64 / 2.),
                        });
                    }
                }
            }
        }
    }

    fn openings(to: &mut Vec<Shape>, item: &str, contours: Vec<Contour>) {
        let item = Arc::from(item);
        to.extend(contours.into_iter().map(|contour| Shape { item: Arc::clone(&item), contour }));
    }

    /// Append standalone legend and mask markings, then index only the opening envelopes.
    pub(super) fn finish(mut self, view: BoardView<'_>, found: &mut Findings) -> Check {
        for drawing in view.drawings() {
            let Some(layer) = self.layers.iter().find(|layer| layer.id == drawing.layer) else { continue };
            let Some(side) = layer.side.map(face) else { continue };
            if !matches!(layer.purpose, LayerPurpose::Silkscreen | LayerPurpose::Mask) {
                continue;
            }
            let id = drawing.id.to_string();
            let mut shapes = Vec::new();
            if drawing.text.is_some() {
                for path in drawing.text_paths() {
                    artwork(&mut shapes, &path, false, false, drawing.stroke_nm);
                }
            } else {
                let stroke = if drawing.filled { drawing.stroke_nm } else { drawing.stroke_nm.or(Some(OUTLINE_NM)) };
                if let Err((at, reason)) = drawing_artwork(&mut shapes, &drawing, stroke) {
                    let error = unavailable(&reason, at, vec![id]);
                    if layer.purpose == LayerPurpose::Mask {
                        self.errors.push(error);
                    } else {
                        found.push(error);
                    }
                    continue;
                }
            }
            if shapes.is_empty() {
                continue;
            }
            if layer.purpose == LayerPurpose::Mask {
                Self::openings(&mut self.openings[side], &id, shapes);
            } else {
                self.ink.push(Ink { item: Arc::from(id), side, strokes: shapes });
            }
        }
        if !self.ink.is_empty() {
            if let Some(at) = self.unresolved_pad {
                found.push(unavailable("initialize the board setup to resolve pad mask openings", at, Vec::new()));
            }
            for error in self.errors {
                found.push(error);
            }
        }
        let trees = self.openings.each_ref().map(|openings| Tree::new(openings.iter().map(|shape| shape.contour.bounds()).collect()));
        Check { ink: self.ink.into_iter(), openings: self.openings, trees, current: None, clearance: view.silkscreen().pad_clearance_nm as f64 }
    }
}

fn unavailable(reason: &str, at: Point, items: Vec<String>) -> Violation {
    Violation {
        kind: Kind::SilkscreenUnavailable,
        message: format!("Silkscreen clearance could not be checked: {reason}"),
        at,
        items,
        nets: Vec::new(),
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
}

impl Check {
    /// Spend one work unit on advancing a cursor, looking up candidates or comparing a pair.
    /// Report at most one result per ink object and opening object, independent of stroke count.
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
            let opening = &self.openings[side][index];
            if cursor.listed.contains(&opening.item) {
                continue;
            }
            let gap = stroke.clearance_gap(&opening.contour, stroke.gap(&opening.contour), self.clearance);
            let unknown = gap == f64::MIN_POSITIVE;
            if unknown || gap < self.clearance || gap <= 0.0 {
                let mut items = vec![cursor.ink.item.to_string(), opening.item.to_string()];
                items.sort();
                items.dedup();
                let at = stroke.gap_midpoint(&opening.contour);
                let finding = if unknown {
                    unavailable("could not measure an opening", at, items)
                } else {
                    let face = if side == 0 { "Front" } else { "Back" };
                    let message =
                        format!("{face} silkscreen to solder-mask opening: {:.3} mm, required {:.3} mm", gap.max(0.) * 1e-6, self.clearance * 1e-6);
                    Violation { kind: Kind::SilkscreenClearance, message, at, items, nets: Vec::new() }
                };
                found.push(finding);
                if !unknown {
                    cursor.listed.insert(Arc::clone(&opening.item));
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ADD_DRAWING, Session, kicad_import};
    use serde_json::json;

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

    /// Curved Silkscreen and Mask drawings are checked against their exact circular sweeps
    /// rather than straight endpoint chords in both synchronous and incremental DRC.
    #[test]
    fn curved_silkscreen_and_mask_drawings_use_exact_arcs_in_both_drc_paths() {
        let schematic = r#"(kicad_sch (version 20231120)
          (lib_symbols (symbol "Test:R" (property "Reference" "R") (property "Value" "R")
            (symbol "R_1_1" (pin passive line (at -2.54 0 0) (length 1.27) (name "~") (number "1")))))
          (symbol (lib_id "Test:R") (at 20 20 0) (unit 1) (property "Reference" "R1")))"#;
        let board = r#"(kicad_pcb (version 20260206)
          (gr_rect (start 0 0) (end 30 30) (layer "Edge.Cuts"))
          (footprint "Test:Mask" (at 10 10) (layer "F.Cu") (attr board_only) (property "Reference" "R2")
            (pad "1" smd circle (at 0 0) (size 1 1) (layers "F.Cu" "F.Mask") (solder_mask_margin 0.2))
            (pad "2" smd circle (at 10 0) (size 1 1) (layers "F.Cu" "F.Mask") (solder_mask_margin 0.2))))"#;
        let imported = kicad_import::board::import(kicad_import::import(schematic, "Curved legend clearance").unwrap(), board).unwrap();
        let mut session = Session::default();
        session.open_snapshot(imported.project);
        let layers = session.project().unwrap().boards().next().unwrap().layers();
        let layer_id = |purpose| layers.iter().find(|layer| layer.purpose == purpose && layer.side == Some(Side::Front)).unwrap().id;
        let silk = layer_id(LayerPurpose::Silkscreen);
        let mask = layer_id(LayerPurpose::Mask);

        let mut add = |layer: Uuid, points: &[[i64; 2]], closed: bool, stroke_nm: i64, arcs: serde_json::Value| {
            let points: Vec<_> = points.iter().map(|&[x_nm, y_nm]| Point { x_nm, y_nm }).collect();
            let mut params = json!({
                "layer": layer,
                "points": points,
                "closed": closed,
                "stroke_nm": stroke_nm,
                "expected_revision": session.revision(),
            });
            if !arcs.is_null() {
                params["arcs"] = arcs;
            }
            session.apply(ADD_DRAWING, &params).unwrap();
        };

        // 1a. Curved silkscreen arc (center (10,13), radius 2.1 mm, CW through (10,10.9)) comes within
        // 0.150 mm of pad 1's 0.7 mm mask opening (0.9 - 0.7 - 0.05 = 0.150 mm), while its chord at y=13 misses.
        add(
            silk,
            &[[7_900_000, 13_000_000], [12_100_000, 13_000_000]],
            false,
            100_000,
            json!([{"edge": 0, "center": {"x_nm": 10_000_000, "y_nm": 13_000_000}, "direction": "clockwise"}]),
        );
        // 1b. Two-vertex closed circular silkscreen ring (radius 1.5 mm) around pad 2 clears its 0.7 mm
        // mask opening by 0.750 mm, while its straight chord passes right through pad 2's center.
        add(
            silk,
            &[[18_500_000, 10_000_000], [21_500_000, 10_000_000]],
            true,
            100_000,
            json!([
                {"edge": 0, "center": {"x_nm": 20_000_000, "y_nm": 10_000_000}, "direction": "clockwise"},
                {"edge": 1, "center": {"x_nm": 20_000_000, "y_nm": 10_000_000}, "direction": "clockwise"}
            ]),
        );
        // 2a. Straight silkscreen at (10,20)-(10,20.2) hit by a curved mask arc (center (10,23), radius 3 mm,
        // CW through (10,20)), while the mask chord at y=23 misses by >2.5 mm.
        add(silk, &[[10_000_000, 20_000_000], [10_000_000, 20_200_000]], false, 100_000, serde_json::Value::Null);
        add(
            mask,
            &[[7_000_000, 23_000_000], [13_000_000, 23_000_000]],
            false,
            200_000,
            json!([{"edge": 0, "center": {"x_nm": 10_000_000, "y_nm": 23_000_000}, "direction": "clockwise"}]),
        );
        // 2b. Straight silkscreen at (20,20)-(20,20.1) cleared by a 2-vertex circular mask ring (radius 1.5 mm)
        // around it (gap 1.250 mm), while the ring's straight chord cuts directly through the silkscreen.
        add(silk, &[[20_000_000, 20_000_000], [20_000_000, 20_100_000]], false, 100_000, serde_json::Value::Null);
        add(
            mask,
            &[[18_500_000, 20_000_000], [21_500_000, 20_000_000]],
            true,
            200_000,
            json!([
                {"edge": 0, "center": {"x_nm": 20_000_000, "y_nm": 20_000_000}, "direction": "clockwise"},
                {"edge": 1, "center": {"x_nm": 20_000_000, "y_nm": 20_000_000}, "direction": "clockwise"}
            ]),
        );

        let result = session.check_design(&json!({})).unwrap();
        let violations = result["violations"].as_array().unwrap();
        assert!(violations.iter().all(|v| v["kind"] != "silkscreen_unavailable"), "{result}");
        let clearance: Vec<_> = violations.iter().filter(|v| v["kind"] == "silkscreen_clearance").collect();
        assert_eq!(clearance.len(), 2, "{result}");
        assert!(
            clearance.iter().any(|v| v["message"].as_str().unwrap().contains("0.150 mm, required 0.250 mm")),
            "expected curved silkscreen -> pad opening violation: {result}"
        );
        assert!(
            clearance.iter().any(|v| v["message"].as_str().unwrap().contains("0.000 mm, required 0.250 mm")),
            "expected straight silkscreen -> curved mask opening violation: {result}"
        );

        let mut job = session.design_check_job(&json!({})).unwrap();
        while !job.step(1) {}
        assert_eq!(json!(job.take_report().unwrap()), result);

        // Corrupt the curved silkscreen drawing in a snapshot to verify fail-closed reporting.
        let mut project = session.snapshot().unwrap();
        let drawings = Arc::make_mut(&mut Arc::make_mut(&mut project).board).drawings.as_mut().unwrap();
        let curved_silk = drawings.items.iter_mut().find(|item| item.layer == silk && !item.arcs.is_empty()).unwrap();
        curved_silk.arcs[0].center.x_nm += 1_000_000;
        session.open_snapshot(project);
        let degraded = session.check_design(&json!({})).unwrap();
        assert!(
            degraded["violations"].as_array().unwrap().iter().any(|v| v["kind"] == "silkscreen_unavailable"),
            "invalid curved silkscreen must fail closed: {degraded}"
        );
        let mut degraded_job = session.design_check_job(&json!({})).unwrap();
        while !degraded_job.step(1) {}
        assert_eq!(json!(degraded_job.take_report().unwrap()), degraded);
    }
}
