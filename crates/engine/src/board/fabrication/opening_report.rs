//! Report the pad-derived apertures used by fabrication, not other mask/paste artwork.
use super::{opening_area::Area, outer_copper_layer, pad_openings};
use crate::{
    CommandError, Session,
    board::{pad_stack::OpeningMode, setup::Side, view::PadLand},
};
use serde_json::{Value, json};

/// Summarize a resolved opening's nominal dimensions and analytic area. A missing land
/// is closed (including a negative expansion that closes the shape), not unknown.
fn summarize(mode: OpeningMode, source: &str, land: Option<&PadLand>) -> Result<(Value, Area), String> {
    let (geometry, area) = match land {
        Some(land) => (geometry_of(land), Area::of(land)?),
        None => (Value::Null, Area::ZERO),
    };
    Ok((json!({"mode":mode,"source":source,"geometry":geometry,"area_nm2":area.nm2()?}), area))
}

/// Describe the resolved shape before the output encoder snaps coordinates to its grid.
fn geometry_of(land: &PadLand) -> Value {
    json!({
        "shape":&land.shape,
        "center":land.center,
        "width_nm":land.size_nm.0,
        "height_nm":land.size_nm.1,
        "corner_radius_nm":land.corner_radius_nm,
        "bounds":land.corners,
    })
}

/// No pad-derived opening is applicable on this side or for this output type.
fn not_applicable() -> Value {
    json!({"mode":null,"source":null,"geometry":null,"area_nm2":0})
}

impl Session {
    /// Inspect one placed pad on one physical board side without touching revision or history.
    pub(crate) fn pad_opening_report(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let setup = view.setup().ok_or_else(|| CommandError::Unavailable("Initialize board setup before inspecting pad openings.".into()))?;
        let footprint = params["target"]["footprint"].as_str().ok_or_else(|| CommandError::InvalidParams("A footprint ID is required.".into()))?;
        let number = params["target"]["pad"].as_str().ok_or_else(|| CommandError::InvalidParams("A physical pad number is required.".into()))?;
        let side = match params["side"].as_str() {
            Some("front") => Side::Front,
            Some("back") => Side::Back,
            _ => return Err(CommandError::InvalidParams("Side must be front or back.".into())),
        };
        let missing_footprint = || CommandError::NotFound(format!("No footprint {footprint} on this board."));
        let placement = view.placement(footprint).ok_or_else(missing_footprint)?;
        let resolved_footprint = view.footprint(footprint).ok_or_else(missing_footprint)?;
        let pad = resolved_footprint
            .pads
            .iter()
            .find(|pad| pad.number == number)
            .ok_or_else(|| CommandError::NotFound(format!("No pad {number} on footprint {footprint}.")))?;
        if pad.copper.is_none() {
            return Err(CommandError::Unavailable("This pad has no resolved physical land.".into()));
        }
        let layer = outer_copper_layer(setup, side);
        let copper_land = layer.and_then(|id| pad.copper_land_on(id));
        let definition = project.board.definition_for(placement);
        let stacked = definition.and_then(|definition| definition.pad_stacks.iter().find(|entry| entry.number.as_deref() == Some(number)));
        let report = |mask: bool| -> Result<(Value, Option<Area>), CommandError> {
            let paste = !mask;
            if let Some(stacked) = stacked {
                if copper_land.is_none() || (paste && pad.through_hole) {
                    return Ok((not_applicable(), None));
                }
                let authored = stacked.surface_land();
                pad_openings::resolve(pad, placement, authored.as_ref().map(|land| (land, &stacked.stack)), side, mask)
                    .map_err(CommandError::Unavailable)?;
                let opening = if mask { &stacked.stack.mask.component_side } else { &stacked.stack.paste.component_side };
                let mode = opening.mode;
                let source = if mode == OpeningMode::Rule { "default" } else { "pad" };
                let resolved_land = pad.aperture_override(side, paste).unwrap_or_else(|| copper_land.clone());
                let (metrics, area) = summarize(mode, source, resolved_land.as_ref()).map_err(CommandError::Unavailable)?;
                return Ok((metrics, Some(area)));
            }
            match pad.aperture_override(side, paste) {
                Some(Some(land)) => {
                    let (metrics, area) = summarize(OpeningMode::Shapes, "pad", Some(&land)).map_err(CommandError::Unavailable)?;
                    Ok((metrics, Some(area)))
                }
                Some(None) => {
                    let (metrics, area) = summarize(OpeningMode::None, "pad", None).map_err(CommandError::Unavailable)?;
                    Ok((metrics, Some(area)))
                }
                None => match copper_land.as_ref().filter(|_| mask || !pad.through_hole) {
                    Some(land) => {
                        let (metrics, area) = summarize(OpeningMode::Rule, "default", Some(land)).map_err(CommandError::Unavailable)?;
                        Ok((metrics, Some(area)))
                    }
                    None => Ok((not_applicable(), None)),
                },
            }
        };
        let (mask, _) = report(true)?;
        let (paste, paste_area) = report(false)?;
        let coverage_ppm = match (paste_area, copper_land.as_ref()) {
            (Some(area), Some(land)) => Some(Area::of(land).and_then(|copper| area.coverage_ppm(copper)).map_err(CommandError::Unavailable)?),
            _ => None,
        };
        Ok(json!({
            "board": target.board,
            "target": {"footprint": footprint, "pad": number},
            "side": side,
            "mask": mask,
            "paste": paste,
            "paste_coverage_ppm": coverage_ppm,
        }))
    }
}
