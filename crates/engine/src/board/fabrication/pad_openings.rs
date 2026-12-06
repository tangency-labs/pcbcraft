//! Resolve pad-derived fabrication openings separately from the copper outline.

use crate::board::{
    Footprint,
    definition::{PadShape, RectPad},
    pad_stack::{Edge, OpeningMode, PadStack},
    setup::Side,
    view::{PadView, rectangle_points},
};

/// The same geometry as copper, an explicit signed expansion, or a closed opening.
/// Either authored suppression or a collapsed expansion can close the opening.
pub(crate) enum ResolvedOpening<'a> {
    Default(&'a PadView),
    Expanded(Box<PadView>),
    Closed,
}

/// Nominal local geometry resolved from a single-land surface pad stack's mask or paste opening.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ResolvedLandOpening {
    Default,
    Closed,
    Expanded(crate::board::padstack::LandGeometry),
}

/// Resolve a single-land surface pad's mask or paste opening into nominal local geometry.
/// Shared by fabrication export, board-view aperture previews and `library.check` paste rules.
pub(crate) fn resolve_surface_opening(authored: &RectPad, stack: &PadStack, mask: bool) -> Result<ResolvedLandOpening, String> {
    let opening = if mask { &stack.mask.component_side } else { &stack.paste.component_side };
    let margin = match (opening.mode, opening.from, opening.expansion_nm) {
        (OpeningMode::Rule, _, _) => return Ok(ResolvedLandOpening::Default),
        (OpeningMode::None, None, None) if opening.shapes.is_empty() => return Ok(ResolvedLandOpening::Closed),
        (OpeningMode::Expansion, None | Some(Edge::Pad), Some(margin)) => margin,
        _ => return Err(format!("Pad {} has an unsupported fabrication opening.", authored.number)),
    };
    if margin == 0 {
        return Ok(ResolvedLandOpening::Default);
    }
    // Opening validation bounds both the signed margin and dimensions to 100 mm;
    // their sum is safe in signed nanometers, including a fully closed opening.
    let (width_nm, height_nm) = (authored.width_nm + 2 * margin, authored.height_nm + 2 * margin);
    if width_nm <= 0 || height_nm <= 0 {
        return Ok(ResolvedLandOpening::Closed);
    }
    let (shape, corner_radius_nm) = if authored.shape == PadShape::RoundedRectangle {
        let radius = (authored.corner_radius_nm + margin).clamp(0, width_nm.min(height_nm) / 2);
        (if radius == 0 { PadShape::Rectangle } else { PadShape::RoundedRectangle }, radius)
    } else {
        (authored.shape.clone(), authored.corner_radius_nm)
    };
    Ok(ResolvedLandOpening::Expanded(crate::board::padstack::LandGeometry {
        width_nm,
        height_nm,
        rotation: authored.rotation,
        shape,
        corner_radius_nm,
    }))
}

/// Resolve pad-derived mask or paste on a physical side before separate technical artwork.
/// The signed margin changes the local edges before the ordinary placement transform. A zero
/// override keeps the exact copper geometry; unsupported modes are never silently plotted.
pub(crate) fn resolve<'a>(
    pad: &'a PadView,
    placement: &Footprint,
    stack: Option<(&RectPad, &PadStack)>,
    side: Side,
    mask: bool,
) -> Result<ResolvedOpening<'a>, String> {
    if pad.through_hole {
        return Ok(if mask { ResolvedOpening::Default(pad) } else { ResolvedOpening::Closed });
    }
    if placement.bottom != (side == Side::Back) {
        return Ok(ResolvedOpening::Closed);
    }
    let Some((authored, stack)) = stack else { return Ok(ResolvedOpening::Default(pad)) };
    match resolve_surface_opening(authored, stack, mask)? {
        ResolvedLandOpening::Default => Ok(ResolvedOpening::Default(pad)),
        ResolvedLandOpening::Closed => Ok(ResolvedOpening::Closed),
        ResolvedLandOpening::Expanded(geometry) => {
            let mut aperture = pad.clone();
            aperture.size_nm = (geometry.width_nm, geometry.height_nm);
            aperture.copper = Some(rectangle_points(placement, authored.center, geometry.width_nm, geometry.height_nm, authored.rotation));
            aperture.shape = geometry.shape;
            aperture.corner_radius_nm = geometry.corner_radius_nm;
            Ok(ResolvedOpening::Expanded(Box::new(aperture)))
        }
    }
}
