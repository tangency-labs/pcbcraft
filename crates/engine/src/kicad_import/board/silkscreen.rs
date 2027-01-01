//! Preserve supported board artwork using the native silkscreen layer identities.

use super::{local, outline, routing};
use crate::{
    CommandError, Project,
    board::{
        arc::{ArcTrack, Direction},
        drawing::{Drawing, DrawingArc, Text, VerticalAlign, validate_limits},
        fabrication::plottable_arc,
        setup::{LayerPurpose, Side},
    },
    kicad_import::Report,
};
use pcbcraft_geometry::substrate::{BoardPoint, split_linked_polygon};
use pcbcraft_kicad::board::{Edge, SilkPolygon, SilkShape, SilkText};
use std::sync::Arc;

/// Keep simple polygons whole and import each linked fill atomically as a set of simple pieces.
///
/// `polygons` are board-level records and `footprint_polygons` the filled silkscreen of
/// board-only footprints, each with its footprint reference. Every polygon is validated before
/// it is counted: the report names the footprint of each transferred, repaired or rejected
/// footprint polygon, and board-level polygons keep their board notes. A filled polygon whose
/// outline is thinner than the native minimum track width keeps its fill without the outline,
/// as the fill already covers the area the stroke would, and the repair is reported.
/// `shapes` are placed last ([`import_shapes`]), so they never take a polygon's or text's place
/// within the board drawing limit.
pub(super) fn import(
    project: &mut Project,
    polygons: &[SilkPolygon],
    footprint_polygons: &[(String, SilkPolygon)],
    labels: &[SilkText],
    shapes: &[SilkShape],
    ids: &mut super::record_ids::RecordIds,
    report: &mut Report,
) -> Result<(), CommandError> {
    if polygons.is_empty() && footprint_polygons.is_empty() && labels.is_empty() && shapes.is_empty() {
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
    import_shapes(&mut drawings.items, setup.layers(), shapes, ids, report)?;
    drawings.validate(project).map_err(CommandError::InvalidParams)?;
    if !drawings.items.is_empty() {
        Arc::make_mut(&mut project.board).drawings = Some(drawings);
    }
    Ok(())
}

/// Append the board's lines, arcs, rectangles and circles to `items` as silkscreen drawings.
///
/// An arc keeps its exact circle when one with a whole-nanometre centre fits its three points; any
/// other arc, and every filled circle, becomes chords within 10 µm and is counted in the report.
/// A shape outside native limits, or past the board drawing limit, is left out and reported by
/// kind; the shapes after it are still tried.
fn import_shapes(
    items: &mut Vec<Drawing>,
    layers: &[crate::board::setup::Layer],
    shapes: &[SilkShape],
    ids: &mut super::record_ids::RecordIds,
    report: &mut Report,
) -> Result<(), CommandError> {
    for shape in shapes {
        let name = match shape.edge {
            Edge::Line(..) => "line",
            Edge::Arc(..) => "arc",
            Edge::Rectangle(..) => "rectangle",
            Edge::Circle(..) => "circle",
            Edge::Polygon(..) => "polygon",
        };
        let (side, face) = if shape.bottom { (Side::Back, "silkscreen-back") } else { (Side::Front, "silkscreen-front") };
        let Some(layer) = layers.iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(side)) else {
            report.note(&format!("board silkscreen {name} left out because the board has no such silkscreen layer"));
            continue;
        };
        let thin = shape.filled && shape.stroke_nm.is_some_and(|width| width < crate::board::track::MIN_WIDTH_NM);
        let path = match exact_curve(shape) {
            Some((points, arcs)) => Ok((points, arcs, matches!(shape.edge, Edge::Circle(..)), false)),
            None => outline::path(&shape.edge).map(|path| {
                let points = path.points.into_iter().map(|BoardPoint([x_nm, y_nm])| crate::Point { x_nm, y_nm }).collect();
                (points, Vec::new(), path.closed, matches!(shape.edge, Edge::Arc(..) | Edge::Circle(..)))
            }),
        };
        let (points, arcs, closed, chorded) = match path {
            Ok(path) => path,
            Err(reason) => {
                report.note(&format!("board silkscreen {name} left out: {reason}"));
                continue;
            }
        };
        let mut drawing = Drawing {
            id: uuid::Uuid::nil(),
            code: None,
            layer: layer.id,
            points,
            closed,
            filled: shape.filled,
            stroke_nm: if thin { None } else { shape.stroke_nm },
            arcs,
            text: None,
        };
        drawing.id = ids.drawing(face, &drawing)?;
        if drawing.validate().is_err() {
            report.note(&format!("board silkscreen {name} left out because its size, position or stroke is outside native limits"));
            continue;
        }
        items.push(drawing);
        if validate_limits(items).is_err() {
            items.pop();
            report.note(&format!("board silkscreen {name} left out because the board drawing limit was reached"));
            continue;
        }
        if chorded {
            report.note(&format!("board silkscreen {name} converted to chords within 10 µm"));
        }
        if thin {
            report.note(&format!("board silkscreen {name} outline thinner than the 0.01 mm minimum left off; its fill is kept"));
        }
    }
    Ok(())
}

/// The points and circular edges of an unfilled arc or circle that a native drawing holds exactly:
/// a circle as two half turns. `None` for other shapes, for fills, which native drawings bound
/// with straight edges only, for an arc no whole-nanometre centre fits, and for a curve too small
/// for the Gerber writer to plot as an arc, which would block fabrication output.
fn exact_curve(shape: &SilkShape) -> Option<(Vec<crate::Point>, Vec<DrawingArc>)> {
    if shape.filled {
        return None;
    }
    match shape.edge {
        Edge::Arc(start, mid, end) => {
            let [start, mid, end] = [start, mid, end].map(|point| local(point, false));
            // The width only has to be a supported one here; the drawing's own is checked later.
            let width = crate::board::track::MIN_WIDTH_NM;
            let arc = routing::native_arc(uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(1), width, [start, mid, end]).ok()?;
            if !plottable_arc(&arc) {
                return None;
            }
            Some((vec![start, end], vec![DrawingArc { edge: 0, center: arc.center, direction: arc.direction }]))
        }
        Edge::Circle(center, start) => {
            let [center, start] = [center, start].map(|point| local(point, false));
            let opposite = crate::Point {
                x_nm: center.x_nm.checked_mul(2)?.checked_sub(start.x_nm)?,
                y_nm: center.y_nm.checked_mul(2)?.checked_sub(start.y_nm)?,
            };
            let (id, width_nm, direction) = (uuid::Uuid::from_u128(1), crate::board::track::MIN_WIDTH_NM, Direction::Clockwise);
            if !plottable_arc(&ArcTrack { id, layer: id, width_nm, center, start, end: opposite, direction }) {
                return None;
            }
            let half = |edge| DrawingArc { edge, center, direction: Direction::Clockwise };
            Some((vec![start, opposite], vec![half(0), half(1)]))
        }
        _ => None,
    }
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
