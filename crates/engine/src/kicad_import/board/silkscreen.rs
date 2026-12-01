//! Preserve supported board artwork using the native silkscreen layer identities.

use super::local;
use crate::{
    CommandError, Project,
    board::{
        drawing::{Drawing, validate_limits},
        setup::{LayerPurpose, Side},
    },
    kicad_import::Report,
};
use pcbcraft_kicad::board::SilkPolygon;
use std::sync::Arc;

/// Keep each simple polygon whole. Invalid paths (including linked contours with cut-ins)
/// are reported as omissions and never converted into an inaccurate outline.
pub(super) fn import(project: &mut Project, polygons: &[SilkPolygon], report: &mut Report) -> Result<(), CommandError> {
    if polygons.is_empty() {
        return Ok(());
    }
    let mut drawings = project.board.drawings.clone().unwrap_or_default();
    let setup = project.board.setup.as_ref().ok_or_else(|| CommandError::InvalidParams("KiCad silkscreen needs a native board setup".into()))?;
    for polygon in polygons {
        let side = if polygon.bottom { Side::Back } else { Side::Front };
        let layer = setup
            .layers()
            .iter()
            .find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(side))
            .ok_or_else(|| CommandError::InvalidParams("KiCad silkscreen has no matching native face".into()))?;
        let drawing = Drawing {
            id: crate::fresh_id()?,
            layer: layer.id,
            points: polygon.points.iter().map(|&point| local(point, false)).collect(),
            closed: true,
            filled: polygon.filled,
            stroke_nm: polygon.stroke_nm,
        };
        if drawing.validate().is_err() {
            report.note("board silkscreen polygon left out because its contour or stroke is outside native limits");
            continue;
        }
        drawings.items.push(drawing);
        if validate_limits(&drawings.items).is_err() {
            drawings.items.pop();
            report.note("board silkscreen polygon left out because the board drawing limit was reached");
        }
    }
    drawings.validate(project).map_err(CommandError::InvalidParams)?;
    if !drawings.items.is_empty() {
        Arc::make_mut(&mut project.board).drawings = Some(drawings);
    }
    Ok(())
}
