//! Exterior solder mask and silkscreen geometry in the board's display frame.

use std::collections::BTreeSet;

use pcbcraft_board_solid::{board1_xy, display_outline};
use pcbcraft_engine::{
    board::{
        definition::{CopperBinding, GraphicPurpose},
        fill::subtract_display_openings,
        setup::{LayerPurpose, Side},
        view::{BoardView, CopperLayers, PadLand, PadView},
    },
    schematic::Point,
};
use pcbcraft_geometry::{
    Result,
    planar::{Operation, Regions},
};
use solidcore_record::Vec3;

use super::{
    copper::{self, CHORD_NM, MM_PER_NM},
    scene::{self, Material, Selection},
};

/// Build the selected exterior surfaces over the same outline as the substrate. Each side
/// gets its own pad openings, artwork and outward-facing triangles.
pub(super) fn visit(
    board: BoardView<'_>,
    thickness_nm: i64,
    copper_offset_mm: f64,
    selection: Selection<'_>,
    mut emit: impl FnMut(Material, uuid::Uuid, [Vec3; 3]),
) -> Result<()> {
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
    let drills = copper::round_drills(board, &footprints);
    let max_drill = drills.iter().map(|(_, diameter)| *diameter).max().unwrap_or_default();
    let drill_openings = if selected.iter().any(|layer| layer.purpose == LayerPurpose::Mask) {
        drills.iter().map(|&(at, diameter)| Regions::circle(at, diameter)).collect::<Result<Vec<_>>>()?
    } else {
        Vec::new()
    };
    for side in [Side::Front, Side::Back] {
        let mask = selected.iter().find(|layer| layer.purpose == LayerPurpose::Mask && layer.side == Some(side));
        let silk = selected.iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(side));
        let sign = if side == Side::Front { 1.0 } else { -1.0 };
        let face = if side == Side::Front { 0.0 } else { -(thickness_nm as f64) * MM_PER_NM };
        let mask_z = face + sign * copper_offset_mm * 2.0;
        let silk_z = face + sign * copper_offset_mm * 3.0;
        if let Some(mask) = mask {
            let copper_layer = layers.iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(side)).map(|layer| layer.id);
            let mut openings = drill_openings.clone();
            for footprint in &footprints {
                for land in footprint.pads.iter().filter_map(|pad| outer_pad_land(pad, footprint.bottom, side, copper_layer)) {
                    let (core, radius) = land.rounded_core();
                    openings.push(Regions::rounded_core(&core.into_iter().map(board1_xy).collect::<Vec<_>>(), radius)?);
                }
            }
            for drawing in drawings.iter().filter(|drawing| {
                selected.iter().any(|layer| layer.id == drawing.layer && layer.purpose == LayerPurpose::Mask && layer.side == Some(side))
            }) {
                openings.extend(strokes(&drawing.points, drawing.closed, drawing.stroke_nm.unwrap_or(100_000))?);
            }
            visit_region(&cut(&stock, &openings)?, mask_z, side, Material::Mask, mask.id, &mut emit)?;
            let visible_copper =
                layers.iter().enumerate().any(|(index, layer)| Some(layer.id) == copper_layer && selection.layers & scene::layer_bit(index) != 0);
            if let Some(layer) = copper_layer.filter(|_| visible_copper) {
                // Separate the two appearances just enough for the depth buffer and primary rays.
                let z = mask_z + sign * copper_offset_mm * 0.25;
                visit_mask_over_copper(board, selection, layer, &stock, &openings, |material| {
                    visit_region(material, z, side, Material::MaskOverCopper, mask.id, &mut emit)
                })?;
            }
        }
        if let Some(silk) = silk {
            for artwork in footprints
                .iter()
                .flat_map(|footprint| footprint.graphics.iter())
                .filter(|graphic| graphic.purpose == GraphicPurpose::Silkscreen && graphic.side == side)
            {
                for stroke in strokes(&artwork.points, artwork.closed, artwork.stroke_nm.unwrap_or(120_000))? {
                    let ink = clip_ink(stroke, &stock, &drills, max_drill)?;
                    visit_region(&ink, silk_z, side, Material::Silkscreen, silk.id, &mut emit)?;
                }
            }
            // Text anchors have no ink of their own. Layout and export resolve the label's strokes.
            for drawing in drawings.iter().filter(|drawing| {
                drawing.text.is_none()
                    && selected.iter().any(|layer| layer.id == drawing.layer && layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(side))
            }) {
                if drawing.filled {
                    use pcbcraft_geometry::substrate::{BoardPoint, OutlinePath, planar_outline};
                    let path =
                        OutlinePath { points: drawing.points.iter().copied().map(|point| BoardPoint(board1_xy(point))).collect(), closed: true };
                    let ink = clip_ink(planar_outline(&[path])?, &stock, &drills, max_drill)?;
                    visit_region(&ink, silk_z, side, Material::Silkscreen, drawing.layer, &mut emit)?;
                    if drawing.stroke_nm.is_none() {
                        continue;
                    }
                }
                for stroke in strokes(&drawing.points, drawing.closed, drawing.stroke_nm.unwrap_or(100_000))? {
                    let ink = clip_ink(stroke, &stock, &drills, max_drill)?;
                    visit_region(&ink, silk_z, side, Material::Silkscreen, drawing.layer, &mut emit)?;
                }
            }
        }
    }
    Ok(())
}

/// Tint the masked parts of this face's visible copper, reusing the exact mask openings.
fn visit_mask_over_copper(
    board: BoardView<'_>,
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
        Some(CopperLayers::Resolved { .. }) => pad.copper_land_on(layer?),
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
    let mut material = if stock.covers_box(bounds)? { stroke } else { stroke.boolean(stock, Operation::Intersection)? };
    copper::subtract_drills(&mut material, drills, max_drill)?;
    Ok(material)
}

/// Emit a planar layer in millimetres, reversing the bottom face's winding.
fn visit_region(
    regions: &Regions,
    z: f64,
    side: Side,
    material: Material,
    layer: uuid::Uuid,
    emit: &mut impl FnMut(Material, uuid::Uuid, [Vec3; 3]),
) -> Result<()> {
    if regions.is_empty() {
        return Ok(());
    }
    let mesh = regions.display_mesh(CHORD_NM)?;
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
    Ok(())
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
}
