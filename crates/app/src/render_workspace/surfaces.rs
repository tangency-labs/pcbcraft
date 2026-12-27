//! Exterior solder mask and silkscreen geometry in the board's display frame.

use std::collections::BTreeSet;

use pcbcraft_board_solid::{board1_xy, display_outline};
use pcbcraft_engine::{
    board::{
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
/// gets its own pad openings, artwork and outward-facing triangles. The mask also opens over a blind
/// via on the face it reaches, if its protection leaves that face open.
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
            // The substrate has no hole for a blind via, so `drills` does not open the mask over it.
            let bottom = side == Side::Back;
            for via in board.vias().iter().filter(|via| via.span.is_some() && board.via_on_face(via, bottom)) {
                if board.via_protection(via).is_some_and(|protection| protection.opens_mask(bottom)) {
                    openings.push(Regions::circle(board1_xy(via.at), via.diameter_nm)?);
                }
            }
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
                if !artwork.triangles.is_empty() {
                    let outline = match artwork.points.as_slice() {
                        [first, .., last] if first == last => &artwork.points[..artwork.points.len() - 1],
                        points => points,
                    };
                    let ink = SilkInk { stock: &stock, drills: &drills, max_drill, z: silk_z, side, layer: silk.id, chord_nm };
                    visit_filled_silk(outline, &ink, FillOwner::Footprint, &mut emit)?;
                    if artwork.stroke_nm.is_some_and(|width| width <= 0) {
                        continue;
                    }
                }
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
                    for path in board.drawing_text_paths(drawing) {
                        for stroke in strokes(&path, false, width)? {
                            let ink = clip_ink(stroke, &stock, &drills, max_drill).map_err(|error| explain(error, "clip board text"))?;
                            visit_region(&ink, silk_z, side, Material::Silkscreen, drawing.layer, chord_nm, &mut emit)
                                .map_err(|error| explain(error, "mesh board text"))?;
                        }
                    }
                    continue;
                }
                if drawing.code.is_some() {
                    let ink = SilkInk { stock: &stock, drills: &drills, max_drill, z: silk_z, side, layer: drawing.layer, chord_nm };
                    for square in board.drawing_code_ink(drawing) {
                        visit_filled_silk(&square.corners(), &ink, FillOwner::Board, &mut emit)?;
                    }
                    continue;
                }
                if drawing.filled {
                    let ink = SilkInk { stock: &stock, drills: &drills, max_drill, z: silk_z, side, layer: drawing.layer, chord_nm };
                    visit_filled_silk(&drawing.points, &ink, FillOwner::Board, &mut emit)?;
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

/// Where filled silkscreen ink lands on one board face: the outline and drills that clip it,
/// its height and side, and the layer and chord tolerance its triangles carry.
struct SilkInk<'a> {
    stock: &'a Regions,
    drills: &'a BTreeSet<([i64; 2], i64)>,
    max_drill: i64,
    z: f64,
    side: Side,
    layer: uuid::Uuid,
    chord_nm: i64,
}

/// A footprint fill that cannot be clipped is left out of the 3D face when it is narrower than
/// this on average. Rounding a turned placement to whole nanometres can fold an outline this
/// thin, and no ink of that width prints.
const MIN_FILL_WIDTH_NM: f64 = 1_000.;

/// Who drew a filled silkscreen polygon.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FillOwner {
    /// A board drawing, whose points are exactly as authored and validated.
    Board,
    /// Footprint artwork, whose points were rounded after placement.
    Footprint,
}

impl FillOwner {
    /// The owner's name in a geometry error.
    fn label(self) -> &'static str {
        match self {
            Self::Board => "board",
            Self::Footprint => "footprint",
        }
    }
}

/// Emit one filled silkscreen polygon. A polygon wholly on the board and clear of drills uses its
/// display triangulation directly; any other is clipped to the board and its drills first.
/// Repeated points are dropped. A footprint fill that placement rounding folded or flattened
/// emits nothing instead of failing the whole board face; every other footprint fill is drawn,
/// however narrow. A board drawing still reports its geometry error.
fn visit_filled_silk(points: &[Point], ink: &SilkInk<'_>, owner: FillOwner, emit: &mut impl FnMut(Material, uuid::Uuid, [Vec3; 3])) -> Result<()> {
    let mut outline: Vec<_> = points.iter().copied().map(board1_xy).collect();
    outline.dedup();
    while outline.len() > 1 && outline.first() == outline.last() {
        outline.pop();
    }
    if owner == FillOwner::Footprint && doubled_area(&outline) == 0 {
        return Ok(());
    }
    let thin = owner == FillOwner::Footprint && thin(&outline);
    let points: Vec<_> = outline.into_iter().map(BoardPoint).collect();
    if let Some(mesh) = contained_polygon_mesh(&points, ink.stock, ink.drills, ink.max_drill)? {
        visit_mesh(mesh, ink.z, ink.side, Material::Silkscreen, ink.layer, emit);
        return Ok(());
    }
    // The authored shape was checked before placement, so only rounding can have folded it.
    if owner == FillOwner::Footprint && polygon_triangles(&points).is_err() {
        return Ok(());
    }
    let path = OutlinePath { points, closed: true };
    let clipped = match planar_outline(&[path]).and_then(|fill| clip_ink(fill, ink.stock, ink.drills, ink.max_drill)) {
        Ok(clipped) => clipped,
        Err(_) if thin => return Ok(()),
        Err(error) => return Err(explain(error, &format!("clip filled {} silkscreen", owner.label()))),
    };
    visit_region(&clipped, ink.z, ink.side, Material::Silkscreen, ink.layer, ink.chord_nm, emit)
        .map_err(|error| explain(error, &format!("mesh filled {} silkscreen", owner.label())))
}

/// Twice an outline's signed area in square nanometres; zero for fewer than three points.
fn doubled_area(outline: &[[i64; 2]]) -> i128 {
    let wide = |point: &[i64; 2]| point.map(i128::from);
    outline.iter().zip(outline.iter().cycle().skip(1)).map(|(a, b)| (wide(a), wide(b))).map(|(a, b)| a[0] * b[1] - a[1] * b[0]).sum()
}

/// Whether an outline's area is below [`MIN_FILL_WIDTH_NM`] times the longer side of its bounds.
fn thin(outline: &[[i64; 2]]) -> bool {
    let extent = |axis: usize| {
        let values = outline.iter().map(|point| point[axis]);
        values.clone().max().zip(values.min()).map_or(0, |(high, low)| high - low)
    };
    doubled_area(outline).unsigned_abs() as f64 * 0.5 < MIN_FILL_WIDTH_NM * extent(0).max(extent(1)) as f64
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
        for via in board.vias().iter().filter(|via| via.reaches(layer)) {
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

/// Convert a board drawing into round-ended straight and circular-arc strokes.
fn drawing_strokes(drawing: &Drawing, width: i64) -> Result<Vec<Regions>> {
    if drawing.arcs.is_empty() {
        return strokes(&drawing.points, drawing.closed, width);
    }
    let mut result = Vec::new();
    let len = drawing.points.len();
    let edge_count = if drawing.closed { len } else { len.saturating_sub(1) };
    for edge in 0..edge_count {
        let a = drawing.points[edge];
        let b = drawing.points[(edge + 1) % len];
        if let Ok(index) = drawing.arcs.binary_search_by_key(&edge, |arc| arc.edge) {
            let arc = &drawing.arcs[index];
            result.push(copper::drawing_arc_region(arc.center, a, b, arc.direction, width)?);
        } else if a != b {
            result.push(Regions::rounded_core(&[board1_xy(a), board1_xy(b)], width as f64 * 0.5)?);
        }
    }
    if let [at] = drawing.points.as_slice() {
        result.push(Regions::circle(board1_xy(*at), width)?);
    }
    Ok(result)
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

    /// An open blind via has no hole through the board, yet the mask is open over it on the face it
    /// reaches, and its hole counts among the drills seen from the top.
    #[test]
    fn an_open_blind_via_opens_the_mask_on_its_own_face() {
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &serde_json::json!({"create_board":true})).unwrap();
        let mut run = |command: &str, mut params: serde_json::Value| {
            params["expected_revision"] = session.revision().into();
            session.apply(command, &params).unwrap();
            session.project().unwrap().clone()
        };
        let project = run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, serde_json::json!({"copper_layers":4}));
        let setup = project.board_setup().unwrap();
        let stack: Vec<_> = setup.copper_stack().map(|copper| copper.layer).collect();
        let outline = setup.layers().iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let corners = [(-5, -5), (5, -5), (5, 5), (-5, 5)].map(|(x, y)| serde_json::json!({"x_nm":x * 1_000_000,"y_nm":y * 1_000_000}));
        run(pcbcraft_engine::ADD_DRAWING, serde_json::json!({"layer":outline,"points":corners,"closed":true}));
        let project = run("pcb.add_via", serde_json::json!({"at":{"x_nm":1_000_000,"y_nm":0},"span":{"start":stack[0],"end":stack[1]}}));
        let via = project.boards().next().unwrap().vias()[0].id;
        let board = project.board_target().unwrap().board;
        let covered = |project: &pcbcraft_engine::Project| {
            let view = project.boards().next().unwrap();
            assert_eq!(super::super::snapshot::drill_centres(view), [[1_000_000, 0, 0]]);
            let masks = scene::layers(view)
                .iter()
                .enumerate()
                .filter(|(_, layer)| layer.purpose == LayerPurpose::Mask)
                .fold(0, |bits, (i, _)| bits | scene::layer_bit(i));
            let selection =
                Selection { layers: masks, visibility: pcbcraft_chrome::render_workspace::Visibility::ALL, fill: None, artwork_only: false };
            let mut faces = [false; 2];
            visit(view, 1_600_000, copper::RASTER_OFFSET_MM, Detail::STANDARD, selection, |material, _, [a, b, c]| {
                let side = |p: Vec3, q: Vec3| (q.x - p.x) * (0.001 - p.y) - (q.y - p.y) * (1.001 - p.x);
                let turns = [side(a, b), side(b, c), side(c, a)];
                if material == Material::Mask && (turns.iter().all(|turn| *turn >= 0.) || turns.iter().all(|turn| *turn <= 0.)) {
                    faces[usize::from(a.z < 0.)] = true;
                }
            })
            .unwrap();
            faces
        };
        assert_eq!(covered(&project), [true, true], "no protection is stated, so the mask covers both faces");
        let project = run("pcb.set_via_protection", serde_json::json!({"board":board,"vias":[via],"protection":"open"}));
        assert_eq!(covered(&project), [false, true], "the via does not reach the back");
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

    /// Round thermal pads that touch the squares of an exposed pad at one point each, as in a
    /// module's exposed-pad lattice, open the mask instead of failing the 3D view.
    #[test]
    fn mask_opens_round_pads_touching_square_pads() {
        let stock = Regions::polygon(&[[-5_000_000, -2_000_000], [2_000_000, -2_000_000], [2_000_000, 6_000_000], [-5_000_000, 6_000_000]]).unwrap();
        let (xs, ys) = ([-2_900_000, -1_500_000, -100_000], [1_050_000, 2_450_000, 3_850_000]);
        let square = |x: i64, y: i64| {
            Regions::polygon(&[[x - 450_000, y - 450_000], [x + 450_000, y - 450_000], [x + 450_000, y + 450_000], [x - 450_000, y + 450_000]])
                .unwrap()
        };
        let mut openings: Vec<_> = xs.iter().flat_map(|&x| ys.iter().map(move |&y| square(x, y))).collect();
        let centres: Vec<_> =
            ys.iter().flat_map(|&y| [[-2_200_000, y], [-800_000, y]]).chain(xs.iter().flat_map(|&x| [[x, 1_750_000], [x, 3_150_000]])).collect();
        for centre in centres {
            openings.push(Regions::circle(centre, 500_000).unwrap());
            openings.push(Regions::circle(centre, 300_000).unwrap());
        }
        let mask = cut(&stock, &openings).expect("touching pads cut the mask");
        let opened = 9. * 0.81 + 12. * std::f64::consts::PI * 0.0625;
        assert!((mask.area().unwrap().value_nm2 / 1e12 - (56. - opened)).abs() < 1e-6);
        for (point, covered) in
            [([-2_900_000, 1_050_000], false), ([-2_200_000, 1_050_000], false), ([-2_200_000, 1_750_000], true), ([-2_200_000, 700_000], true)]
        {
            assert_eq!(mask.contains(point).unwrap(), Some(covered), "{point:?}");
        }
        assert!(!mask.display_mesh(copper::CHORD_NM).unwrap().triangles.is_empty());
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

    /// Curved silkscreen strokes (including 2-point circles) and curved mask openings
    /// follow their circular arcs in 3D instead of collapsing to straight chords.
    #[test]
    fn curved_mask_and_silkscreen_drawings_render_circular_arcs() {
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &serde_json::json!({"create_board":true})).unwrap();
        session
            .apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &serde_json::json!({"copper_layers":2,"expected_revision":session.revision()}))
            .unwrap();
        let layers = session.project().unwrap().boards().next().unwrap().layers();
        let outline = layers.iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let front_silk = layers.iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(Side::Front)).unwrap().id;
        let front_mask = layers.iter().find(|layer| layer.purpose == LayerPurpose::Mask && layer.side == Some(Side::Front)).unwrap().id;
        session
            .apply(
                pcbcraft_engine::ADD_DRAWING,
                &serde_json::json!({
                    "layer": outline,
                    "points": [
                        {"x_nm": 0, "y_nm": 0},
                        {"x_nm": 20_000_000, "y_nm": 0},
                        {"x_nm": 20_000_000, "y_nm": 20_000_000},
                        {"x_nm": 0, "y_nm": 20_000_000}
                    ],
                    "closed": true,
                    "expected_revision": session.revision()
                }),
            )
            .unwrap();
        // Two-point closed circle centered at (10 mm, 10 mm), radius 4 mm, on front silkscreen.
        session
            .apply(
                pcbcraft_engine::ADD_DRAWING,
                &serde_json::json!({
                    "layer": front_silk,
                    "points": [{"x_nm": 6_000_000, "y_nm": 10_000_000}, {"x_nm": 14_000_000, "y_nm": 10_000_000}],
                    "closed": true,
                    "stroke_nm": 200_000,
                    "arcs": [
                        {"edge": 0, "center": {"x_nm": 10_000_000, "y_nm": 10_000_000}, "direction": "clockwise"},
                        {"edge": 1, "center": {"x_nm": 10_000_000, "y_nm": 10_000_000}, "direction": "clockwise"}
                    ],
                    "expected_revision": session.revision()
                }),
            )
            .unwrap();
        // Quarter-circle front mask opening centered at (10 mm, 10 mm), radius 6 mm, sweeping
        // clockwise from (10 mm, 4 mm) to (16 mm, 10 mm) in Y-down (through ~(14.24 mm, 5.76 mm)).
        session
            .apply(
                pcbcraft_engine::ADD_DRAWING,
                &serde_json::json!({
                    "layer": front_mask,
                    "points": [{"x_nm": 10_000_000, "y_nm": 4_000_000}, {"x_nm": 16_000_000, "y_nm": 10_000_000}],
                    "closed": false,
                    "stroke_nm": 600_000,
                    "arcs": [
                        {"edge": 0, "center": {"x_nm": 10_000_000, "y_nm": 10_000_000}, "direction": "clockwise"}
                    ],
                    "expected_revision": session.revision()
                }),
            )
            .unwrap();

        let view = session.project().unwrap().boards().next().unwrap();
        let scene_layers = scene::layers(view);
        let silk_index = scene_layers.iter().position(|layer| layer.id == front_silk).unwrap();
        let mask_index = scene_layers.iter().position(|layer| layer.id == front_mask).unwrap();
        let selection = Selection {
            layers: scene::layer_bit(silk_index) | scene::layer_bit(mask_index),
            visibility: pcbcraft_chrome::render_workspace::Visibility::ALL,
            fill: None,
            artwork_only: false,
        };
        let mut silk_min_y = f64::INFINITY;
        let mut silk_max_y = f64::NEG_INFINITY;
        let mut mask_triangles = Vec::new();
        visit(view, 1_600_000, copper::RASTER_OFFSET_MM, Detail::STANDARD, selection, |material, _, triangle| match material {
            Material::Silkscreen => {
                for p in triangle {
                    silk_min_y = silk_min_y.min(p.y);
                    silk_max_y = silk_max_y.max(p.y);
                }
            }
            Material::Mask => mask_triangles.push(triangle),
            _ => {}
        })
        .unwrap();
        // Board/1 negates Y: circle centered at y = -10 mm with radius 4 mm spans roughly [-14.1, -5.9] mm.
        // Straight chords would stay within [-10.1, -9.9] mm.
        assert!(silk_min_y < -13.9 && silk_max_y > -6.1, "expected curved silkscreen circle extent, got [{silk_min_y}, {silk_max_y}]");

        // In board/1, the mask arc midpoint is (10 + 6/sqrt(2), -(10 - 6/sqrt(2))) ≈ (14.2426, -5.7574) mm,
        // while the straight chord midpoint is (13.0, -7.0) mm.
        let point_in_triangle = |px: f64, py: f64, tri: &[Vec3; 3]| {
            let sign = |a: Vec3, b: Vec3| (px - b.x) * (a.y - b.y) - (a.x - b.x) * (py - b.y);
            let d1 = sign(tri[0], tri[1]);
            let d2 = sign(tri[1], tri[2]);
            let d3 = sign(tri[2], tri[0]);
            let has_neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
            let has_pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
            !(has_neg && has_pos)
        };
        let offset = 6.0 * std::f64::consts::FRAC_1_SQRT_2;
        let arc_mid = (10.0 + offset, -(10.0 - offset));
        let chord_mid = (13.0, -7.0);
        assert!(
            !mask_triangles.iter().any(|tri| point_in_triangle(arc_mid.0, arc_mid.1, tri)),
            "curved mask opening should cut solder mask at the arc midpoint {arc_mid:?}"
        );
        assert!(
            mask_triangles.iter().any(|tri| point_in_triangle(chord_mid.0, chord_mid.1, tri)),
            "curved mask opening should keep solder mask intact at the chord midpoint {chord_mid:?}"
        );
    }

    /// Fill one polygon on a 10 mm square face with a drill at (5, 5) mm and return its triangles.
    fn fill_triangles(points: &[(i64, i64)], owner: FillOwner) -> Result<usize> {
        let stock = Regions::polygon(&[[-1_000_000, -1_000_000], [9_000_000, -1_000_000], [9_000_000, 9_000_000], [-1_000_000, 9_000_000]])?;
        let drills = BTreeSet::from([([5_000_000, 5_000_000], 1_000_000)]);
        let ink = SilkInk {
            stock: &stock,
            drills: &drills,
            max_drill: 1_000_000,
            z: 1.,
            side: Side::Front,
            layer: uuid::Uuid::from_u128(1),
            chord_nm: 10_000,
        };
        // Points are given in the face frame, whose Y axis is the reverse of the board's.
        let points: Vec<_> = points.iter().map(|&(x_nm, y_nm)| Point { x_nm, y_nm: -y_nm }).collect();
        let mut count = 0;
        visit_filled_silk(&points, &ink, owner, &mut |material, _, _| {
            assert!(material == Material::Silkscreen);
            count += 1;
        })?;
        Ok(count)
    }

    /// Footprint fills folded or flattened by placement rounding are left out, and one a few
    /// nanometres wide never fails the face, both clear of the drill and across it. Repeated points
    /// do not stop a printable fill.
    #[test]
    fn collapsed_footprint_fills_leave_the_face_intact() {
        for at in [0, 4_700_000] {
            let sliver = [(1, 1), (1, 1), (707_108, 707_105), (707_107, 707_106)].map(|(x, y)| (x + at, y + at));
            assert!(fill_triangles(&sliver, FillOwner::Footprint).is_ok(), "sliver at {at}");
            assert!(matches!(fill_triangles(&sliver[..3], FillOwner::Footprint), Ok(0)), "two points at {at}");
            // A bow tie with area left on one side stands in for an outline that rounding folded.
            let folded = [(0, 0), (600_000, 600_000), (600_000, 0), (0, 300_000)].map(|(x, y)| (x + at, y + at));
            assert!(matches!(fill_triangles(&folded, FillOwner::Footprint), Ok(0)), "folded at {at}");
            let square = [(0, 0), (0, 0), (2_000_000, 0), (2_000_000, 2_000_000), (0, 2_000_000), (0, 0)].map(|(x, y)| (x + at, y + at));
            for owner in [FillOwner::Footprint, FillOwner::Board] {
                assert!(matches!(fill_triangles(&square, owner), Ok(count) if count >= 2), "square at {at}");
            }
        }
        // A printable head with a 100 nm wide tail is thin on average but still drawn.
        let tailed = [(0, 0), (50_000, 0), (50_000, 49_900), (3_000_000, 49_900), (3_000_000, 50_000), (0, 50_000)];
        assert!(thin(&tailed.map(|(x, y)| [x, y])));
        assert!(matches!(fill_triangles(&tailed, FillOwner::Footprint), Ok(count) if count > 0), "the head is kept");
    }
}
