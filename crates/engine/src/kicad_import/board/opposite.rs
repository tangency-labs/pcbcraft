//! Surface lands on the face opposite a footprint's mounting side.
//!
//! A native surface pad holds copper on the mounting face only. KiCad's thermal-via footprints
//! repeat the exposed pad on the other face over the via barrels, so that land becomes the
//! opposite-face copper of one of the plated holes it covers.

use super::{CopperBinding, CopperOverride, CopperSelector, LayerFeature, OffsetLand, PadShape, PadStack, Point, RectPad, ZERO, source};
use crate::board::{arc::geometry::CONTACT_TOLERANCE_NM, pad_process::Process};
use pcbcraft_kicad::board::PadKind;

/// Whether a surface pad's only copper is on the face opposite the mounting side.
pub(super) fn is_opposite(pad: &source::Pad, bottom: bool) -> bool {
    let opposite = if bottom { "F.Cu" } else { "B.Cu" };
    let mut copper = pad.layers.iter().filter(|layer| layer.ends_with(".Cu")).peekable();
    pad.kind == PadKind::Surface && copper.peek().is_some() && copper.all(|layer| layer == opposite)
}

/// The same pad with its front and back layers exchanged, its own land on each layer included, so
/// it converts as a mounting-face land.
pub(super) fn facing_mount(pad: &source::Pad) -> source::Pad {
    let mut pad = pad.clone();
    let own_lands = pad.padstack.iter_mut().flat_map(|stack| &mut stack.layers).map(|land| &mut land.layer);
    for layer in pad.layers.iter_mut().chain(own_lands) {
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
/// and net. The hole keeps its other layers, gains the land's openings on both faces, and takes the
/// land's zone and thermal settings, which native pads hold for all layers at once. Returns whether
/// those settings changed the hole. Without a suitable hole, nothing changes and the land is
/// refused.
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
    // Containment is only settled for a convex outline.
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
    let at = hole.center;

    let mut stack = hole.pad_stack.as_deref().cloned().unwrap_or_default();
    let own = stack.copper.iter().position(|entry| entry.layer == CopperSelector::Opposite);
    let own_copper = match own.map(|index| stack.copper.remove(index).feature) {
        None => Some(OffsetLand { geometry: hole.land(), offset: ZERO }),
        Some(LayerFeature::Shape { land }) => Some(land),
        Some(LayerFeature::Omitted) => None,
    };
    if own_copper.as_ref().is_some_and(|own| !covers(at, &copper, own)) {
        return None;
    }

    // An opening that followed the hole's own copper is written out before that copper changes.
    if stack.opposite_mask.is_none() {
        stack.opposite_mask = Some(own_copper.map_or(LayerFeature::Omitted, |land| LayerFeature::Shape { land }));
    }
    let mounting_copper = match stack.copper.iter().find(|entry| entry.layer == CopperSelector::Mounting).map(|entry| &entry.feature) {
        None => Some(OffsetLand { geometry: hole.land(), offset: ZERO }),
        Some(LayerFeature::Shape { land }) => Some(land.clone()),
        Some(LayerFeature::Omitted) => None,
    };
    // The land's openings over its own copper follow that copper unless they are written out. Those
    // on the hole's mounting face exist only when written out.
    let opening = |feature: Option<LayerFeature>, follows: Option<&OffsetLand>| match feature {
        None => Some(follows.cloned()),
        Some(LayerFeature::Shape { land }) => moved(land.offset).map(|offset| Some(OffsetLand { offset, ..land })),
        Some(LayerFeature::Omitted) => Some(None),
    };
    if !(source_stack.mounting_paste_openings.is_empty() && source_stack.opposite_paste_openings.is_empty()) {
        return None;
    }
    let opposite_paste = opening(source_stack.mounting_paste, Some(&copper))?;
    let mounting_paste = opening(source_stack.opposite_paste, None)?;
    if (opposite_paste.is_some() && !stack.opposite_paste_openings.is_empty())
        || (mounting_paste.is_some() && !stack.mounting_paste_openings.is_empty())
    {
        return None;
    }
    join_opening(at, &mut stack.opposite_mask, None, opening(source_stack.mounting_mask, Some(&copper))?)?;
    join_opening(at, &mut stack.mounting_mask, mounting_copper, opening(source_stack.opposite_mask, None)?)?;
    join_opening(at, &mut stack.opposite_paste, None, opposite_paste)?;
    join_opening(at, &mut stack.mounting_paste, None, mounting_paste)?;
    stack.copper.push(CopperOverride { layer: CopperSelector::Opposite, feature: LayerFeature::Shape { land: copper } });

    let mut merged = hole.clone();
    merged.pad_stack = (stack != PadStack::default()).then(|| Box::new(stack));
    // An option the land leaves unset inherits from the footprint, so the hole's own value must not
    // stay in its place. The hole's clearance also guards its other layers and stays unless replaced.
    let (own, wanted) = (hole.process.unwrap_or_default(), land.process.unwrap_or_default());
    let process = Process {
        clearance_nm: wanted.clearance_nm.or(own.clearance_nm),
        zone_connection: wanted.zone_connection,
        thermal_gap_nm: wanted.thermal_gap_nm,
        thermal_spoke_width_nm: wanted.thermal_spoke_width_nm,
        thermal_spoke_angle_mdeg: wanted.thermal_spoke_angle_mdeg,
        ..own
    };
    merged.process = (process != Process::default()).then_some(process);
    merged.valid().then_some(merged)
}

/// Whether the land `outer` contains all of `inner`, both written from the pad center `at`. Curved
/// and rounded lands are measured by their real outline. An outer land without a convex outline is
/// never reported as containing a different land.
fn covers(at: Point, outer: &OffsetLand, inner: &OffsetLand) -> bool {
    if outer == inner {
        return true;
    }
    let place = |land: &OffsetLand| land.place(at, &|point| point);
    let (Some(outer), Some(inner)) = (place(outer), place(inner)) else { return false };
    let outer = outer.contour();
    if outer.rounded_core().is_none() {
        return false;
    }
    let contour = inner.contour();
    let inside = |core: &[Point], radius: f64| core.iter().all(|&point| outer.boundary_margin_nm(point) + CONTACT_TOLERANCE_NM >= radius);
    match contour.rounded_core() {
        Some((core, radius)) => inside(core, radius),
        // The box around any other shape holds all of it.
        None => inside(&inner.bounds_points(), 0.),
    }
}

/// Add `incoming` to one opening of a pad centered at `at`. An unset opening has the shape of
/// `follows`. The larger of the two is kept when it contains the other; `None` means that no single
/// land describes both, and the opening is unchanged.
fn join_opening(at: Point, opening: &mut Option<LayerFeature>, follows: Option<OffsetLand>, incoming: Option<OffsetLand>) -> Option<()> {
    let Some(incoming) = incoming else { return Some(()) };
    let own = match opening.as_ref() {
        None => follows,
        Some(LayerFeature::Shape { land }) => Some(land.clone()),
        Some(LayerFeature::Omitted) => None,
    };
    match own {
        Some(own) if covers(at, &own, &incoming) => return Some(()),
        Some(own) if !covers(at, &incoming, &own) => return None,
        _ => {}
    }
    *opening = Some(LayerFeature::Shape { land: incoming });
    Some(())
}
