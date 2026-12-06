//! Exterior solder mask and silkscreen geometry in the board's display frame.

use std::collections::BTreeSet;

use pcbcraft_board_solid::{board1_xy, display_outline};
use pcbcraft_engine::{
    board::{
        arc::geometry::ArcGeometry,
        definition::{CopperBinding, GraphicPurpose},
        drawing::Drawing,
        fill::subtract_display_openings,
        setup::{LayerPurpose, Side},
        view::{BoardView, CopperLayers, FootprintView, PadLand, PadView},
    },
    schematic::Point,
};
use pcbcraft_geometry::{
    Result,
    planar::{DisplayMesh, Operation, Regions},
    substrate::{BoardPoint, OutlinePath, planar_outline, polygon_triangles},
};
use solidcore_record::Vec3;

use super::{
    copper::{self, MM_PER_NM},
    scene::{self, Detail, Material, Selection},
};

/// Build the selected exterior surfaces over the same outline as the substrate. Each side
/// gets its own pad openings, artwork and outward-facing triangles.
pub(super) fn visit(
    board: BoardView<'_>,
    thickness_nm: i64,
    copper_offset_mm: f64,
    detail: Detail,
    selection: Selection<'_>,
    mut emit: impl FnMut(Material, uuid::Uuid, [Vec3; 3]),
) -> Result<()> {
    let Detail { chord_nm, footprint_references, board_silkscreen } = detail;
    let layers = scene::layers(board);
    let selected: Vec<_> = layers
        .iter()
        .enumerate()
        .filter_map(|(index, layer)| {
            let technical = matches!(layer.purpose, LayerPurpose::Mask | LayerPurpose::Silkscreen);
            (technical && (selection.layers & scene::layer_bit(index) != 0)).then_some(layer)
        })
        .collect();
    if selected.is_empty() {
        return Ok(());
    }
    let stock = display_outline(board)?;
    let footprints: Vec<_> = board.footprints().collect();
    let drawings = board.drawings();
    let through_drills = copper::round_drills(board, &footprints);
    let recesses: Vec<_> = board.machined_recesses().collect();
    for side in [Side::Front, Side::Back] {
        let depth = if side == Side::Front { 0 } else { thickness_nm };
        let drills = copper::drill_at_depth(&through_drills, &recesses, depth, thickness_nm);
        let max_drill = drills.iter().map(|(_, diameter)| *diameter).max().unwrap_or_default();
        let mask = selected.iter().find(|layer| layer.purpose == LayerPurpose::Mask && layer.side == Some(side));
        let silk = selected.iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(side));
        let sign = if side == Side::Front { 1.0 } else { -1.0 };
        let face = if side == Side::Front { 0.0 } else { -(thickness_nm as f64) * MM_PER_NM };
        let mask_z = face + sign * copper_offset_mm * 2.0;
        let silk_z = face + sign * copper_offset_mm * 3.0;
        if let Some(mask) = mask {
            let copper_layer = layers.iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(side)).map(|layer| layer.id);
            let mut openings = drills.iter().map(|&(at, diameter)| Regions::circle(at, diameter)).collect::<Result<Vec<_>>>()?;
            for footprint in &footprints {
                if let Some(message) = footprint.pads.iter().find_map(PadView::aperture_error) {
                    return Err(pcbcraft_geometry::GeometryError::new(pcbcraft_geometry::ErrorCode::OperationFailed, message));
                }
                for land in footprint.pads.iter().filter_map(|pad| outer_pad_land(pad, footprint.bottom, side, copper_layer)) {
                    openings.push(land.analytic_material().map_or_else(|| land.contour().planar_region(board1_xy, 0), Regions::reflect_y)?);
                }
                for graphic in footprint.user_graphics.iter().filter(|graphic| graphic.layer == mask.id) {
                    if !graphic.triangles.is_empty() {
                        openings.push(Regions::polygon(&graphic.points.iter().copied().map(board1_xy).collect::<Vec<_>>())?);
                    }
                    if graphic.stroke_nm > 0 {
                        openings.extend(strokes(&graphic.points, graphic.closed, graphic.stroke_nm)?);
                    }
                }
            }
            for drawing in drawings.iter().filter(|drawing| {
                selected.iter().any(|layer| layer.id == drawing.layer && layer.purpose == LayerPurpose::Mask && layer.side == Some(side))
            }) {
                openings.extend(drawing_strokes(drawing, drawing.stroke_nm.unwrap_or(100_000))?);
            }
            visit_region(&cut(&stock, &openings)?, mask_z, side, Material::Mask, mask.id, chord_nm, &mut emit)?;
            let visible_copper =
                layers.iter().enumerate().any(|(index, layer)| Some(layer.id) == copper_layer && selection.layers & scene::layer_bit(index) != 0);
            if let Some(layer) = copper_layer.filter(|_| visible_copper) {
                // Separate the two appearances just enough for the depth buffer and primary rays.
                let z = mask_z + sign * copper_offset_mm * 0.25;
                visit_mask_over_copper(board, &footprints, selection, layer, &stock, &openings, |material| {
                    visit_region(material, z, side, Material::MaskOverCopper, mask.id, chord_nm, &mut emit)
                })?;
            }
        }
        if let Some(silk) = silk {
            for artwork in footprints.iter().flat_map(|footprint| footprint.graphics.iter()).filter(|graphic| {
                graphic.purpose == GraphicPurpose::Silkscreen && graphic.side == side && (footprint_references || !graphic.reference)
            }) {
                for stroke in strokes(&artwork.points, artwork.closed, artwork.stroke_nm.unwrap_or(120_000))? {
                    let ink = clip_ink(stroke, &stock, &drills, max_drill).map_err(|error| explain(error, "clip footprint silkscreen"))?;
                    visit_region(&ink, silk_z, side, Material::Silkscreen, silk.id, chord_nm, &mut emit)
                        .map_err(|error| explain(error, "mesh footprint silkscreen"))?;
                }
            }
            for drawing in drawings.iter().filter(|drawing| {
                board_silkscreen
                    && selected.iter().any(|layer| layer.id == drawing.layer && layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(side))
            }) {
                if let Some(width) = drawing.stroke_nm.filter(|_| drawing.text.is_some()) {
                    for path in drawing.text_paths() {
                        for stroke in strokes(&path, false, width)? {
                            let ink = clip_ink(stroke, &stock, &drills, max_drill).map_err(|error| explain(error, "clip board text"))?;
                            visit_region(&ink, silk_z, side, Material::Silkscreen, drawing.layer, chord_nm, &mut emit)
                                .map_err(|error| explain(error, "mesh board text"))?;
                        }
                    }
                    continue;
                }
                if drawing.filled {
                    let points: Vec<_> = drawing.points.iter().copied().map(|point| BoardPoint(board1_xy(point))).collect();
                    if let Some(mesh) = contained_polygon_mesh(&points, &stock, &drills, max_drill)? {
                        visit_mesh(mesh, silk_z, side, Material::Silkscreen, drawing.layer, &mut emit);
                    } else {
                        let path = OutlinePath { points, closed: true };
                        let ink = clip_ink(planar_outline(&[path])?, &stock, &drills, max_drill)
                            .map_err(|error| explain(error, "clip filled board silkscreen"))?;
                        visit_region(&ink, silk_z, side, Material::Silkscreen, drawing.layer, chord_nm, &mut emit)
                            .map_err(|error| explain(error, "mesh filled board silkscreen"))?;
                    }
                    if drawing.stroke_nm.is_none() {
                        continue;
                    }
                }
                for stroke in drawing_strokes(drawing, drawing.stroke_nm.unwrap_or(100_000))? {
                    let ink = clip_ink(stroke, &stock, &drills, max_drill).map_err(|error| explain(error, "clip board silkscreen stroke"))?;
                    visit_region(&ink, silk_z, side, Material::Silkscreen, drawing.layer, chord_nm, &mut emit)
                        .map_err(|error| explain(error, "mesh board silkscreen stroke"))?;
                }
            }
        }
    }
    Ok(())
}

/// Identify which visual operation failed while preserving the geometry error code.
fn explain(error: pcbcraft_geometry::GeometryError, context: &str) -> pcbcraft_geometry::GeometryError {
    pcbcraft_geometry::GeometryError::new(error.code(), format!("{context}: {}", error.message()))
}

/// Tint the masked parts of this face's visible copper, reusing the exact mask openings.
fn visit_mask_over_copper(
    board: BoardView<'_>,
    footprints: &[FootprintView<'_>],
    selection: Selection<'_>,
    layer: uuid::Uuid,
    stock: &Regions,
    openings: &[Regions],
    mut emit: impl FnMut(&Regions) -> Result<()>,
) -> Result<()> {
    let openings: Vec<_> = openings.iter().filter_map(|opening| opening.bounds_nm().map(|bounds| (bounds, opening))).collect();
    let mut tint = |copper: Regions| {
        let Some(bounds) = copper.bounds_nm() else { return Ok(()) };
        let copper = if stock.covers_box(bounds)? { copper } else { copper.boolean(stock, Operation::Intersection)? };
        let nearby: Vec<_> = openings
            .iter()
            .filter(|(opening, _)| bounds[0] <= opening[2] && bounds[2] >= opening[0] && bounds[1] <= opening[3] && bounds[3] >= opening[1])
            .map(|(_, opening)| (*opening).clone())
            .collect();
        emit(&cut(&copper, &nearby)?)
    };
    if selection.visibility.tracks {
        for track in board.tracks().iter().filter(|track| track.layer == layer) {
            tint(Regions::rounded_core(&[board1_xy(track.start), board1_xy(track.end)], track.width_nm as f64 * 0.5)?)?;
        }
        for track in board.arc_tracks().iter().filter(|track| track.layer == layer) {
            tint(copper::arc_region(track)?)?;
        }
    }
    if selection.visibility.tracks || selection.visibility.smd || selection.visibility.through_hole {
        for graphic in footprints.iter().flat_map(|footprint| &footprint.user_graphics) {
            if graphic.layer == layer && graphic.copper_owner.is_some() {
                tint(Regions::polygon(&graphic.points.iter().copied().map(board1_xy).collect::<Vec<_>>())?)?;
            }
        }
    }
    if selection.visibility.vias {
        for via in board.vias() {
            tint(Regions::circle(board1_xy(via.at), via.diameter_nm)?)?;
        }
    }
    if let Some(fill) = selection.fill {
        for island in fill.zones.iter().filter(|zone| zone.layer == layer).flat_map(|zone| &zone.islands) {
            tint(island.region.reflect_y()?)?;
        }
    }
    Ok(())
}

/// Use the effective land on configured boards and the mounting side on legacy boards.
fn outer_pad_land(pad: &PadView, bottom: bool, side: Side, layer: Option<uuid::Uuid>) -> Option<PadLand> {
    if let Some(opening) = pad.aperture_override(side, false) {
        return opening;
    }
    match pad.copper_layers.as_ref() {
        Some(CopperLayers::Resolved { .. }) => pad.aperture_copper_land_on(layer?),
        Some(CopperLayers::Unconfigured { binding: CopperBinding::AllCopper }) => pad.default_copper_land(),
        Some(CopperLayers::Unconfigured { binding: CopperBinding::ComponentSide }) if bottom == (side == Side::Back) => pad.default_copper_land(),
        _ => None,
    }
}

/// Convert authored artwork to round-ended strokes, including the closing edge of closed paths.
fn strokes(points: &[Point], closed: bool, width: i64) -> Result<Vec<Regions>> {
    let mut result = Vec::new();
    let len = points.len();
    for (&a, &b) in points.iter().zip(points.iter().cycle().skip(1)).take(if closed { len } else { len.saturating_sub(1) }) {
        if a == b {
            continue;
        }
        result.push(Regions::rounded_core(&[board1_xy(a), board1_xy(b)], width as f64 * 0.5)?);
    }
    if let [at] = points {
        result.push(Regions::circle(board1_xy(*at), width)?);
    }
    Ok(result)
}

/// Convert a board drawing to round-ended strokes, preserving exact circular sweeps for curved edges.
fn drawing_strokes(drawing: &Drawing, width: i64) -> Result<Vec<Regions>> {
    if drawing.arcs.is_empty() {
        return strokes(&drawing.points, drawing.closed, width);
    }
    let len = drawing.points.len();
    let count = if drawing.closed { len } else { len.saturating_sub(1) };
    if drawing.arcs.iter().any(|arc| arc.edge >= count) {
        return Err(pcbcraft_geometry::GeometryError::new(pcbcraft_geometry::ErrorCode::InvalidParams, "circular-arc edge index is out of range"));
    }
    let mut result = Vec::with_capacity(count);
    for edge in 0..count {
        let a = drawing.points[edge];
        let b = drawing.points[(edge + 1) % len];
        if let Some(arc) = drawing.arcs.iter().find(|arc| arc.edge == edge) {
            let geometry = ArcGeometry::from_parts(arc.center, a, b, arc.direction, width)
                .map_err(|message| pcbcraft_geometry::GeometryError::new(pcbcraft_geometry::ErrorCode::InvalidParams, message))?;
            result.push(copper::arc_geometry_region(arc.center, &geometry)?);
        } else if a != b {
            result.push(Regions::rounded_core(&[board1_xy(a), board1_xy(b)], width as f64 * 0.5)?);
        }
    }
    if let [at] = drawing.points.as_slice() {
        result.push(Regions::circle(board1_xy(*at), width)?);
    }
    Ok(result)
}

/// Use the enclosed-hole path when possible and preserve overlapping and edge openings
/// through a general Boolean otherwise.
fn cut(stock: &Regions, openings: &[Regions]) -> Result<Regions> {
    if openings.is_empty() || stock.is_empty() {
        return Ok(stock.clone());
    }
    if let Some(result) = stock.subtract_enclosed(openings)? {
        return Ok(result);
    }
    if let Ok(result) = subtract_display_openings(stock, openings.to_vec()) {
        return Ok(result);
    }
    stock.boolean(&Regions::union_all(openings)?, Operation::Difference)
}

/// Clip ink to the outline, then subtract only nearby round drills. Using the already
/// drilled face as an operand would send unrelated holes through every stroke Boolean.
fn clip_ink(stroke: Regions, stock: &Regions, drills: &BTreeSet<([i64; 2], i64)>, max_drill: i64) -> Result<Regions> {
    let Some(bounds) = stroke.bounds_nm() else { return Ok(stroke) };
    let mut material = if stock.covers_box(bounds)? {
        stroke
    } else if stock.may_intersect_box(bounds)? {
        stroke.boolean(stock, Operation::Intersection)?
    } else {
        return Ok(Regions::default());
    };
    copper::subtract_drills(&mut material, drills, max_drill)?;
    Ok(material)
}

/// A filled polygon wholly on the board and clear of all drills needs no solid
/// face construction. Use the same constrained display triangulator as Layout.
fn contained_polygon_mesh(points: &[BoardPoint], stock: &Regions, drills: &BTreeSet<([i64; 2], i64)>, max_drill: i64) -> Result<Option<DisplayMesh>> {
    let bounds = points.iter().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |b, point| {
        let [x, y] = point.0.map(|nm| nm as f64);
        [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)]
    });
    if !stock.covers_box(bounds)? || copper::may_overlap_drill(drills, bounds, max_drill) {
        return Ok(None);
    }
    let triangles = match polygon_triangles(points) {
        Ok(triangles) => triangles,
        Err(_) => return Ok(None),
    };
    Ok(Some(DisplayMesh { vertices_nm: points.iter().map(|point| point.0.map(|nm| nm as f64)).collect(), triangles }))
}

/// Emit a planar layer in millimetres, reversing the bottom face's winding.
fn visit_region(
    regions: &Regions,
    z: f64,
    side: Side,
    material: Material,
    layer: uuid::Uuid,
    chord_nm: i64,
    emit: &mut impl FnMut(Material, uuid::Uuid, [Vec3; 3]),
) -> Result<()> {
    if regions.is_empty() {
        return Ok(());
    }
    visit_mesh(regions.display_mesh(chord_nm)?, z, side, material, layer, emit);
    Ok(())
}

/// Emit both tessellation paths in the same board frame and outward winding.
fn visit_mesh(mesh: DisplayMesh, z: f64, side: Side, material: Material, layer: uuid::Uuid, emit: &mut impl FnMut(Material, uuid::Uuid, [Vec3; 3])) {
    for mut face in mesh.triangles {
        if side == Side::Back {
            face.swap(1, 2);
        }
        emit(
            material,
            layer,
            face.map(|index| {
                let [x, y] = mesh.vertices_nm[index as usize];
                Vec3::new(x * MM_PER_NM, y * MM_PER_NM, z)
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_openings_keep_unconfigured_lands_when_given_a_layer_id() {
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &serde_json::json!({"create_board":true})).unwrap();
        session.apply(pcbcraft_engine::PLACE_RESISTOR, &serde_json::json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        session
            .apply(
                pcbcraft_engine::PLACE_FOOTPRINT,
                &serde_json::json!({"symbol":"symbol-2","definition":"resistor-0402","mapping":{"1":"1","2":"2"},
                "x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
            )
            .unwrap();
        let view = session.project().unwrap().boards().next().unwrap();
        let footprint = view.footprints().next().unwrap();
        let pad = &footprint.pads[0];
        assert!(matches!(pad.copper_layers, Some(CopperLayers::Unconfigured { .. })));
        let layer = Some(uuid::Uuid::from_u128(1));
        assert_eq!(outer_pad_land(pad, false, Side::Front, layer), pad.default_copper_land());
        assert!(outer_pad_land(pad, false, Side::Back, layer).is_none());
        assert_eq!(outer_pad_land(pad, true, Side::Back, layer), pad.default_copper_land());
    }

    /// Small imported designators retain the strokes nearest a pad for the board DRC to flag.
    #[test]
    fn imported_small_reference_mesh() {
        let schematic = r#"(kicad_sch (version 20231120)
            (lib_symbols (symbol "Test:R" (property "Reference" "R") (property "Value" "R")
              (symbol "R_1_1" (pin passive line (at -2.54 0 0) (length 1.27) (name "~") (number "1")))))
            (symbol (lib_id "Test:R") (at 20 20 0) (unit 1) (property "Reference" "R1")))"#;
        let artwork = r#"(kicad_pcb (version 20260206)
            (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
            (footprint "Test:R" (at 10 10) (layer "F.Cu") (attr board_only)
              (property "Reference" "R2" (at 0.75 0) (layer "F.SilkS") (effects (font (size 0.5 0.5) (thickness 0.08))))
              (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu"))))"#;
        let schematic = pcbcraft_engine::kicad_import::import(schematic, "Imported silkscreen").unwrap();
        let board = pcbcraft_engine::kicad_import::board::import(schematic, artwork).unwrap();
        let view = board.project.boards().next().unwrap();
        let layers = scene::layers(view);
        let front = layers.iter().position(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(Side::Front)).unwrap();
        let selection = Selection {
            layers: scene::layer_bit(front),
            visibility: pcbcraft_chrome::render_workspace::Visibility::ALL,
            fill: None,
            artwork_only: false,
        };
        let mut left = f64::INFINITY;
        let mut right = f64::NEG_INFINITY;
        visit(view, 1_600_000, copper::RASTER_OFFSET_MM, Detail::STANDARD, selection, |material, layer, triangle| {
            assert!(material == Material::Silkscreen && layer == layers[front].id);
            assert!(triangle.iter().all(|p| p.z > 0. && (p.x - 10.75).abs() < 0.6 && (p.y + 10.).abs() < 0.4));
            for point in triangle {
                left = left.min(point.x);
                right = right.max(point.x);
            }
        })
        .unwrap();
        assert!(left < 10.5 && right > 10.95, "complete ink: {left} to {right}");
    }

    /// Thin logo fragments can use the polygon mesh only when the stock and drills prove
    /// the entire polygon is visible. Touching either keeps the ordinary clipping path.
    #[test]
    fn contained_silkscreen_polygons_keep_thin_detail_and_respect_clipping() {
        let stock = Regions::polygon(&[[0, 0], [100_000, 0], [100_000, 100_000], [0, 100_000]]).unwrap();
        let points = [[10_000, 10_000], [10_020, 10_000], [10_020, 10_001]].map(BoardPoint);
        let empty = BTreeSet::new();
        let mesh = contained_polygon_mesh(&points, &stock, &empty, 0).unwrap().unwrap();
        assert_eq!(mesh.triangles.len(), 1);
        assert_eq!(mesh.vertices_nm, points.map(|point| point.0.map(|nm| nm as f64)));
        let drills = BTreeSet::from([([10_000, 10_000], 300)]);
        assert!(contained_polygon_mesh(&points, &stock, &drills, 300).unwrap().is_none());
        let off_edge = [[99_990, 10_000], [100_010, 10_000], [99_990, 10_001]].map(BoardPoint);
        assert!(contained_polygon_mesh(&off_edge, &stock, &empty, 0).unwrap().is_none());
    }

    /// Clipping ink locally must still remove drills and the portion outside the outline.
    #[test]
    fn silkscreen_stays_inside_stock_and_outside_drills() {
        let stock = Regions::polygon(&[[-1_000_000, -500_000], [1_000_000, -500_000], [1_000_000, 500_000], [-1_000_000, 500_000]]).unwrap();
        let ink = Regions::rounded_core(&[[-1_500_000, 0], [1_500_000, 0]], 150_000.0).unwrap();
        let clipped = clip_ink(ink, &stock, &BTreeSet::from([([0, 0], 300_000)]), 300_000).unwrap();
        assert_eq!(clipped.contains([0, 0]).unwrap(), Some(false));
        assert_eq!(clipped.contains([-1_250_000, 0]).unwrap(), Some(false));
        assert_eq!(clipped.contains([750_000, 0]).unwrap(), Some(true));
    }

    /// Curved Mask and Silkscreen drawings render as circular arcs in board/1 rather than straight chords.
    #[test]
    fn curved_mask_and_silkscreen_drawings_render_circular_arcs() {
        use serde_json::json;

        let schematic = "(kicad_sch (version 20231120) (lib_symbols))";
        let board = r#"(kicad_pcb (version 20260206) (gr_rect (start 0 0) (end 30 20) (layer "Edge.Cuts")))"#;
        let schematic = pcbcraft_engine::kicad_import::import(schematic, "Curved 3D surfaces").unwrap();
        let imported = pcbcraft_engine::kicad_import::board::import(schematic, board).unwrap();
        let mut session = pcbcraft_engine::Session::default();
        session.open_snapshot(imported.project);
        let layers = session.project().unwrap().boards().next().unwrap().layers();
        let front = |purpose| layers.iter().find(|layer| layer.purpose == purpose && layer.side == Some(Side::Front)).unwrap().id;
        let silk_id = front(LayerPurpose::Silkscreen);
        let mask_id = front(LayerPurpose::Mask);

        // Two-vertex closed circular silkscreen ring centered at (10,10) mm, radius 3 mm.
        session
            .apply(
                pcbcraft_engine::ADD_DRAWING,
                &json!({
                    "layer": silk_id,
                    "points": [{"x_nm": 7_000_000, "y_nm": 10_000_000}, {"x_nm": 13_000_000, "y_nm": 10_000_000}],
                    "closed": true,
                    "stroke_nm": 400_000,
                    "arcs": [
                        {"edge": 0, "center": {"x_nm": 10_000_000, "y_nm": 10_000_000}, "direction": "clockwise"},
                        {"edge": 1, "center": {"x_nm": 10_000_000, "y_nm": 10_000_000}, "direction": "clockwise"}
                    ],
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
        // Open CW silkscreen semicircle from (18,10) to (22,10) around (20,10) -> sweeps through (20,8) in Y-down.
        session
            .apply(
                pcbcraft_engine::ADD_DRAWING,
                &json!({
                    "layer": silk_id,
                    "points": [{"x_nm": 18_000_000, "y_nm": 10_000_000}, {"x_nm": 22_000_000, "y_nm": 10_000_000}],
                    "closed": false,
                    "stroke_nm": 400_000,
                    "arcs": [{"edge": 0, "center": {"x_nm": 20_000_000, "y_nm": 10_000_000}, "direction": "clockwise"}],
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
        // Open CCW mask semicircle from (18,15) to (22,15) around (20,15) -> sweeps through (20,17) in Y-down.
        session
            .apply(
                pcbcraft_engine::ADD_DRAWING,
                &json!({
                    "layer": mask_id,
                    "points": [{"x_nm": 18_000_000, "y_nm": 15_000_000}, {"x_nm": 22_000_000, "y_nm": 15_000_000}],
                    "closed": false,
                    "stroke_nm": 400_000,
                    "arcs": [{"edge": 0, "center": {"x_nm": 20_000_000, "y_nm": 15_000_000}, "direction": "counterclockwise"}],
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();

        let view = session.project().unwrap().boards().next().unwrap();
        let scene_layers = scene::layers(view);
        let mask_bit = scene::layer_bit(scene_layers.iter().position(|layer| layer.id == mask_id).unwrap());
        let silk_bit = scene::layer_bit(scene_layers.iter().position(|layer| layer.id == silk_id).unwrap());
        let selection = Selection {
            layers: mask_bit | silk_bit,
            visibility: pcbcraft_chrome::render_workspace::Visibility::ALL,
            fill: None,
            artwork_only: false,
        };
        let mut triangles = Vec::new();
        visit(view, 1_600_000, copper::RASTER_OFFSET_MM, Detail::STANDARD, selection, |material, _, triangle| {
            triangles.push((material, triangle));
        })
        .unwrap();

        // Board/1 frame has Y negated relative to editor board coordinates.
        let covers = |wanted: Material, board_x_mm: f64, board_y_mm: f64| {
            let (x, y) = (board_x_mm, -board_y_mm);
            triangles.iter().filter(|(material, _)| *material == wanted).any(|(_, [a, b, c])| {
                let cross = |p: &Vec3, q: &Vec3| (q.x - p.x) * (y - p.y) - (q.y - p.y) * (x - p.x);
                let sides = [cross(a, b), cross(b, c), cross(c, a)];
                sides.iter().all(|&side| side >= -1e-9) || sides.iter().all(|&side| side <= 1e-9)
            })
        };

        assert!(covers(Material::Silkscreen, 10.0, 7.0), "top arc of silkscreen circle");
        assert!(covers(Material::Silkscreen, 10.0, 13.0), "bottom arc of silkscreen circle");
        assert!(!covers(Material::Silkscreen, 10.0, 10.0), "straight chord of silkscreen circle must stay empty");

        assert!(covers(Material::Silkscreen, 20.0, 8.0), "CW silkscreen arc covers upper semicircle");
        assert!(!covers(Material::Silkscreen, 20.0, 10.0), "CW silkscreen chord must stay empty");
        assert!(!covers(Material::Silkscreen, 20.0, 12.0), "opposite semicircle must stay empty");

        assert!(!covers(Material::Mask, 20.0, 17.0), "CCW mask arc opens lower semicircle");
        assert!(covers(Material::Mask, 20.0, 15.0), "CCW mask chord must remain masked");
        assert!(covers(Material::Mask, 20.0, 13.0), "opposite semicircle must remain masked");
    }
}
