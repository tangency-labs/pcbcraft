//! Surface lands on the face opposite a footprint's mounting side.
//!
//! A native surface pad holds copper on the mounting face only. KiCad's thermal-via footprints
//! repeat the exposed pad on the other face over the via barrels, so that land becomes the
//! opposite-face copper of one of the plated holes it covers.

use super::{CopperBinding, CopperOverride, CopperSelector, LayerFeature, OffsetLand, PadShape, PadStack, Point, RectPad, ZERO, source};
use pcbcraft_kicad::board::PadKind;

/// Whether a surface pad's only copper is on the face opposite the mounting side.
pub(super) fn is_opposite(pad: &source::Pad, bottom: bool) -> bool {
    let opposite = if bottom { "F.Cu" } else { "B.Cu" };
    let mut copper = pad.layers.iter().filter(|layer| layer.ends_with(".Cu")).peekable();
    pad.kind == PadKind::Surface && copper.peek().is_some() && copper.all(|layer| layer == opposite)
}

/// The same pad with its front and back layers exchanged, so it converts as a mounting-face land.
pub(super) fn facing_mount(pad: &source::Pad) -> source::Pad {
    let mut pad = pad.clone();
    for layer in &mut pad.layers {
        if let Some(rest) = layer.strip_prefix("F.") {
            *layer = format!("B.{rest}");
        } else if let Some(rest) = layer.strip_prefix("B.") {
            *layer = format!("F.{rest}");
        }
    }
    pad
}

/// Give `land`, converted by [`facing_mount`], to the nearest of the `carriers` whose own
/// opposite-face copper it covers. The carriers are indexes of plated pads with the same number
/// and net. The hole keeps its other layers and openings, and takes the land's zone and thermal
/// settings, which native pads hold for all layers at once. Returns whether those settings
/// changed the hole. Without a suitable hole, nothing changes and the land is refused.
pub(super) fn attach(pads: &mut [RectPad], carriers: &[usize], land: &RectPad) -> Result<bool, String> {
    let distance = |pad: &RectPad| {
        let x = i128::from(pad.center.x_nm) - i128::from(land.center.x_nm);
        let y = i128::from(pad.center.y_nm) - i128::from(land.center.y_nm);
        x * x + y * y
    };
    let mut carriers: Vec<_> = carriers.iter().copied().filter(|&index| pads[index].drill_nm.is_some()).collect();
    carriers.sort_by_key(|&index| distance(&pads[index]));
    for index in carriers {
        if let Some(merged) = merged(&pads[index], land) {
            let changed = merged.process != pads[index].process;
            pads[index] = merged;
            return Ok(changed);
        }
    }
    Err("surface copper is on a layer other than its mounting face, and no plated hole of the same pad number lies inside it to carry it".into())
}

/// Combine one plated hole with the opposite-face land, or `None` when the result would differ
/// from the two source pads.
fn merged(hole: &RectPad, land: &RectPad) -> Option<RectPad> {
    let source_stack = land.pad_stack.as_deref().cloned().unwrap_or_default();
    let (geometry, shift) = match source_stack.copper.as_slice() {
        [] => (land.land(), ZERO),
        [CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Shape { land } }] => (land.geometry.clone(), land.offset),
        _ => return None,
    };
    // The bounding corners below only settle containment in a convex outline.
    let convex = matches!(geometry.shape, PadShape::Rectangle | PadShape::RoundedRectangle | PadShape::Circle | PadShape::Oval);
    if !convex || hole.copper != CopperBinding::AllCopper || hole.opposite_copper.is_some() {
        return None;
    }
    // Both pads keep their own position, so each land is written from the hole's center.
    let moved = |offset: Point| {
        Some(Point {
            x_nm: land.center.x_nm.checked_add(offset.x_nm)?.checked_sub(hole.center.x_nm)?,
            y_nm: land.center.y_nm.checked_add(offset.y_nm)?.checked_sub(hole.center.y_nm)?,
        })
    };
    let copper = OffsetLand { geometry, offset: moved(shift)? };
    let covers = |outer: &OffsetLand, inner: &OffsetLand| {
        let place = |land: &OffsetLand| land.place(hole.center, &|point| point);
        let (Some(outer), Some(inner)) = (place(outer), place(inner)) else { return false };
        let contour = outer.contour();
        inner.corners.iter().all(|&corner| contour.boundary_margin_nm(corner) >= 0.)
    };

    let mut stack = hole.pad_stack.as_deref().cloned().unwrap_or_default();
    let own = stack.copper.iter().position(|entry| entry.layer == CopperSelector::Opposite);
    let own_copper = match own.map(|index| stack.copper.remove(index).feature) {
        None => Some(OffsetLand { geometry: hole.land(), offset: ZERO }),
        Some(LayerFeature::Shape { land }) => Some(land),
        Some(LayerFeature::Omitted) => None,
    };
    if own_copper.as_ref().is_some_and(|own| !covers(&copper, own)) {
        return None;
    }

    // An opening that followed the hole's own copper is written out before that copper changes.
    let own_mask = match stack.opposite_mask.take() {
        None => own_copper,
        Some(LayerFeature::Shape { land }) => Some(land),
        Some(LayerFeature::Omitted) => None,
    };
    let opening = |feature: Option<LayerFeature>| match feature {
        None => Some(Some(copper.clone())),
        Some(LayerFeature::Shape { land }) => moved(land.offset).map(|offset| Some(OffsetLand { offset, ..land })),
        Some(LayerFeature::Omitted) => Some(None),
    };
    stack.opposite_mask = Some(match (opening(source_stack.mounting_mask)?, own_mask) {
        (None, None) => LayerFeature::Omitted,
        (Some(land), None) | (None, Some(land)) => LayerFeature::Shape { land },
        (Some(land), Some(own)) if covers(&land, &own) => LayerFeature::Shape { land },
        _ => return None,
    });
    if let Some(land) = opening(source_stack.mounting_paste)? {
        if matches!(stack.opposite_paste, Some(LayerFeature::Shape { .. })) {
            return None;
        }
        stack.opposite_paste = Some(LayerFeature::Shape { land });
    }
    stack.copper.push(CopperOverride { layer: CopperSelector::Opposite, feature: LayerFeature::Shape { land: copper } });

    let mut merged = hole.clone();
    merged.pad_stack = (stack != PadStack::default()).then(|| Box::new(stack));
    if let Some(wanted) = land.process {
        let mut process = merged.process.unwrap_or_default();
        process.clearance_nm = wanted.clearance_nm.or(process.clearance_nm);
        process.zone_connection = wanted.zone_connection.or(process.zone_connection);
        process.thermal_gap_nm = wanted.thermal_gap_nm.or(process.thermal_gap_nm);
        process.thermal_spoke_width_nm = wanted.thermal_spoke_width_nm.or(process.thermal_spoke_width_nm);
        process.thermal_spoke_angle_mdeg = wanted.thermal_spoke_angle_mdeg.or(process.thermal_spoke_angle_mdeg);
        merged.process = Some(process);
    }
    merged.valid().then_some(merged)
}
