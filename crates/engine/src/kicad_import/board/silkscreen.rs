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
use pcbcraft_geometry::substrate::{BoardPoint, split_linked_polygon};
use pcbcraft_kicad::board::SilkPolygon;
use std::sync::Arc;

/// Keep simple polygons whole and import each linked fill atomically as a set of simple pieces.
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
            arcs: Vec::new(),
        };
        let before = drawings.items.len();
        let mut collapsed = false;
        if drawing.validate().is_ok() {
            drawings.items.push(drawing);
        } else if drawing.filled && drawing.stroke_nm.is_none() {
            let path: Vec<_> = drawing.points.iter().map(|point| BoardPoint([point.x_nm, point.y_nm])).collect();
            if let Some((pieces, repaired)) = split_linked_polygon(&path) {
                collapsed = repaired;
                for piece in pieces {
                    drawings.items.push(Drawing {
                        id: crate::fresh_id()?,
                        layer: layer.id,
                        points: piece.into_iter().map(|BoardPoint([x_nm, y_nm])| crate::Point { x_nm, y_nm }).collect(),
                        closed: true,
                        filled: true,
                        stroke_nm: None,
                        arcs: Vec::new(),
                    });
                }
                if drawings.items[before..].iter().any(|piece| piece.validate().is_err()) {
                    drawings.items.truncate(before);
                }
            }
        }
        if drawings.items.len() == before {
            report.note("board silkscreen polygon left out because its contour or stroke is outside native limits");
        } else if validate_limits(&drawings.items).is_err() {
            drawings.items.truncate(before);
            report.note("board silkscreen polygon left out because the board drawing limit was reached");
        } else if collapsed {
            report.note("board silkscreen polygon repaired by collapsing contour edges up to 2 nm long");
        }
    }
    drawings.validate(project).map_err(CommandError::InvalidParams)?;
    if !drawings.items.is_empty() {
        Arc::make_mut(&mut project.board).drawings = Some(drawings);
    }
    Ok(())
}
