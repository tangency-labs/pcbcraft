//! Preserve supported board artwork using the native silkscreen layer identities.

use super::local;
use crate::{
    CommandError, Project,
    board::{
        drawing::{Drawing, Text, VerticalAlign, validate_limits},
        setup::{LayerPurpose, Side},
    },
    kicad_import::Report,
};
use pcbcraft_geometry::substrate::{BoardPoint, split_linked_polygon};
use pcbcraft_kicad::board::{SilkPolygon, SilkText};
use std::sync::Arc;

/// Keep simple polygons whole and import each linked fill atomically as a set of simple pieces.
///
/// `polygons` are board-level records and `footprint_polygons` the filled silkscreen of
/// board-only footprints, each with its footprint reference. Every polygon is validated before
/// it is counted: the report names the footprint of each transferred, repaired or rejected
/// footprint polygon, and board-level polygons keep their board notes. A filled polygon whose
/// outline is thinner than the native minimum track width keeps its fill without the outline,
/// as the fill already covers the area the stroke would, and the repair is reported.
pub(super) fn import(
    project: &mut Project,
    polygons: &[SilkPolygon],
    footprint_polygons: &[(String, SilkPolygon)],
    labels: &[SilkText],
    ids: &mut super::record_ids::RecordIds,
    report: &mut Report,
) -> Result<(), CommandError> {
    if polygons.is_empty() && footprint_polygons.is_empty() && labels.is_empty() {
        return Ok(());
    }
    let mut drawings = project.board.drawings.clone().unwrap_or_default();
    let setup = project.board.setup.as_ref().ok_or_else(|| CommandError::InvalidParams("KiCad silkscreen needs a native board setup".into()))?;
    let note = |report: &mut Report, owner: Option<&str>, what: &str| match owner {
        None => report.note(&format!("board silkscreen polygon {what}")),
        Some(reference) => report.note(&format!("footprint {reference:?}: filled silkscreen polygon {what}")),
    };
    let sources =
        polygons.iter().map(|polygon| (None, polygon)).chain(footprint_polygons.iter().map(|(owner, polygon)| (Some(owner.as_str()), polygon)));
    for (owner, polygon) in sources {
        let side = if polygon.bottom { Side::Back } else { Side::Front };
        let layer = setup
            .layers()
            .iter()
            .find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(side))
            .ok_or_else(|| CommandError::InvalidParams("KiCad silkscreen has no matching native face".into()))?;
        let face = if polygon.bottom { "silkscreen-back" } else { "silkscreen-front" };
        let thin = polygon.filled && polygon.stroke_nm.is_some_and(|width| width < crate::board::track::MIN_WIDTH_NM);
        let mut drawing = Drawing {
            id: uuid::Uuid::nil(),
            code: None,
            layer: layer.id,
            points: polygon.points.iter().map(|&point| local(point, false)).collect(),
            closed: true,
            filled: polygon.filled,
            stroke_nm: if thin { None } else { polygon.stroke_nm },
            arcs: Vec::new(),
            text: None,
        };
        drawing.id = ids.drawing(face, &drawing)?;
        let before = drawings.items.len();
        let mut collapsed = false;
        if drawing.validate().is_ok() {
            drawings.items.push(drawing);
        } else if drawing.filled && drawing.stroke_nm.is_none() {
            let path: Vec<_> = drawing.points.iter().map(|point| BoardPoint([point.x_nm, point.y_nm])).collect();
            if let Some((pieces, repaired)) = split_linked_polygon(&path) {
                collapsed = repaired;
                for piece in pieces {
                    let mut piece = Drawing {
                        id: uuid::Uuid::nil(),
                        code: None,
                        layer: layer.id,
                        points: piece.into_iter().map(|BoardPoint([x_nm, y_nm])| crate::Point { x_nm, y_nm }).collect(),
                        closed: true,
                        filled: true,
                        stroke_nm: None,
                        arcs: Vec::new(),
                        text: None,
                    };
                    piece.id = ids.drawing(face, &piece)?;
                    drawings.items.push(piece);
                }
                if drawings.items[before..].iter().any(|piece| piece.validate().is_err()) {
                    drawings.items.truncate(before);
                }
            }
        }
        if drawings.items.len() == before {
            note(report, owner, "left out because its contour or stroke is outside native limits");
            continue;
        }
        if validate_limits(&drawings.items).is_err() {
            drawings.items.truncate(before);
            note(report, owner, "left out because the board drawing limit was reached");
            continue;
        }
        if collapsed {
            note(report, owner, "repaired by collapsing contour edges up to 2 nm long");
        }
        if thin {
            note(report, owner, "outline thinner than the 0.01 mm minimum left off; its fill is kept");
        }
        if owner.is_some() {
            note(report, owner, "imported as board silkscreen at its placed position");
        }
    }
    for label in labels {
        let side = if label.bottom { Side::Back } else { Side::Front };
        let layer = setup
            .layers()
            .iter()
            .find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(side))
            .ok_or_else(|| CommandError::InvalidParams("KiCad silkscreen has no matching native face".into()))?;
        use crate::schematic::TextAlign;
        let before = drawings.items.len();
        let lines = label.content.split('\n').count();
        for (index, content) in label.content.split('\n').enumerate() {
            if content.trim().is_empty() {
                continue;
            }
            let mut drawing = Drawing {
                id: uuid::Uuid::nil(),
                code: None,
                layer: layer.id,
                points: vec![line_anchor(label, index, lines)],
                closed: false,
                filled: false,
                stroke_nm: Some(label.thickness_nm),
                arcs: Vec::new(),
                text: Some(Text {
                    content: content.to_owned(),
                    height_nm: label.height_nm,
                    width_nm: label.width_nm,
                    rotation_mdeg: label.rotation_mdeg,
                    horizontal: match label.horizontal {
                        -1 => TextAlign::Start,
                        1 => TextAlign::End,
                        _ => TextAlign::Middle,
                    },
                    vertical: match label.vertical {
                        -1 => VerticalAlign::Top,
                        1 => VerticalAlign::Bottom,
                        _ => VerticalAlign::Middle,
                    },
                    mirrored: label.mirrored,
                }),
            };
            drawing.id = ids.drawing(if label.bottom { "silkscreen-back" } else { "silkscreen-front" }, &drawing)?;
            if let Err(reason) = drawing.validate() {
                drawings.items.truncate(before);
                report.note(&format!("board silkscreen text {:?} left out: {reason}", label.content));
                break;
            }
            drawings.items.push(drawing);
        }
        if validate_limits(&drawings.items).is_err() {
            drawings.items.truncate(before);
            report.note("board silkscreen text left out because the board drawing limit was reached");
        } else if lines > 1 && drawings.items.len() > before {
            report.note("multiline board silkscreen text imported as separate editable lines");
        }
    }
    drawings.validate(project).map_err(CommandError::InvalidParams)?;
    if !drawings.items.is_empty() {
        Arc::make_mut(&mut project.board).drawings = Some(drawings);
    }
    Ok(())
}

/// Place each line along the rotated local Y axis. Mirroring flips only local X.
/// KiCad 10.0.9 Gerber exports of two regular stroke lines at 1 and 2 mm heights
/// measured 1.609944 and 3.219888 mm between corresponding strokes.
fn line_anchor(label: &SilkText, index: usize, lines: usize) -> crate::Point {
    let mut point = local(label.at, false);
    if lines > 1 {
        let origin = match label.vertical {
            -1 => 0.,
            1 => (lines - 1) as f64,
            _ => (lines - 1) as f64 / 2.,
        };
        let offset = (index as f64 - origin) * label.height_nm as f64 * 1.609944;
        let (sin, cos) = (label.rotation_mdeg as f64 / 1000.).to_radians().sin_cos();
        point.x_nm += (offset * sin).round() as i64;
        point.y_nm += (offset * cos).round() as i64;
    }
    point
}
