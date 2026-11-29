//! Exterior solder mask and silkscreen geometry in the board's display frame.

use std::collections::BTreeSet;

use pcbcraft_board_solid::{board1_xy, display_outline};
use pcbcraft_engine::{
    board::{
        definition::{CopperBinding, GraphicPurpose},
        fill::subtract_display_openings,
        setup::{LayerPurpose, Side},
        view::{BoardView, CopperLayers, FootprintView, PadView},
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
    scene::{self, Material},
};

/// Build the selected exterior surfaces over the same outline as the substrate. Each side
/// gets its own pad openings, artwork and outward-facing triangles.
pub(super) fn visit(
    board: BoardView<'_>,
    thickness_nm: i64,
    copper_offset_mm: f64,
    visible_layers: u128,
    mut emit: impl FnMut(Material, uuid::Uuid, [Vec3; 3]),
) -> Result<()> {
    let layers = scene::layers(board);
    let selected: Vec<_> = layers
        .iter()
        .enumerate()
        .filter_map(|(index, layer)| {
            let technical = matches!(layer.purpose, LayerPurpose::Mask | LayerPurpose::Silkscreen);
            (technical && (visible_layers & scene::layer_bit(index) != 0)).then_some(layer)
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
                for pad in footprint.pads.iter().filter(|pad| outer_pad(pad, footprint, side, copper_layer)) {
                    if let Some(contour) = pad.copper_contour() {
                        let (core, radius) = contour.rounded_core();
                        openings.push(Regions::rounded_core(&core.map(board1_xy), radius)?);
                    }
                }
            }
            for drawing in drawings.iter().filter(|drawing| {
                selected.iter().any(|layer| layer.id == drawing.layer && layer.purpose == LayerPurpose::Mask && layer.side == Some(side))
            }) {
                openings.extend(strokes(&drawing.points, drawing.closed, drawing.stroke_nm.unwrap_or(100_000))?);
            }
            visit_region(&cut(&stock, &openings)?, mask_z, side, Material::Mask, mask.id, &mut emit)?;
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
            for drawing in drawings.iter().filter(|drawing| {
                selected.iter().any(|layer| layer.id == drawing.layer && layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(side))
            }) {
                for stroke in strokes(&drawing.points, drawing.closed, drawing.stroke_nm.unwrap_or(100_000))? {
                    let ink = clip_ink(stroke, &stock, &drills, max_drill)?;
                    visit_region(&ink, silk_z, side, Material::Silkscreen, drawing.layer, &mut emit)?;
                }
            }
        }
    }
    Ok(())
}

/// Use actual copper membership so a surface-mount opening follows its mounting side.
fn outer_pad(pad: &PadView, footprint: &FootprintView<'_>, side: Side, layer: Option<uuid::Uuid>) -> bool {
    match pad.copper_layers.as_ref() {
        Some(CopperLayers::Resolved { layers, .. }) => layer.is_some_and(|id| layers.contains(&id)),
        Some(CopperLayers::Unconfigured { binding: CopperBinding::AllCopper }) => true,
        Some(CopperLayers::Unconfigured { binding: CopperBinding::ComponentSide }) => footprint.bottom == (side == Side::Back),
        _ => false,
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
