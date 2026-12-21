//! Resolve custom pad material, and lower unions that have an exact straight outline.

use pcbcraft_geometry::planar::{Edge, Regions};

use super::{PadShape, Point, source};
use crate::board::compound_pad::{Anchor, CompoundPad, Primitive};

/// Return one native contour for the union. Disjoint pieces, holes and boundaries
/// that cannot be retained at whole-nanometre precision are rejected.
pub(super) fn straight_outline(custom: &source::custom::PolygonLand, size_nm: [i64; 2]) -> Result<Vec<Point>, String> {
    let simple = |source: &[pcbcraft_kicad::Point]| {
        let points: Vec<_> = source.iter().map(|p| Point { x_nm: p.x_nm, y_nm: p.y_nm }).collect();
        PadShape::valid_polygon(&points, 0).then_some(points).ok_or("invalid compound pad primitive")
    };
    let inputs =
        std::iter::once(custom.points.as_slice()).chain(custom.additional.iter().map(Vec::as_slice)).map(simple).collect::<Result<Vec<_>, _>>()?;
    let mut regions = inputs
        .iter()
        .map(|points| Regions::polygon(&points.iter().map(|point| [point.x_nm, point.y_nm]).collect::<Vec<_>>()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    let rectangular_anchor = (custom.anchor == source::custom::Anchor::Rectangle).then_some(size_nm);
    if rectangular_anchor.is_some() {
        regions.push(Regions::centered_rectangle(size_nm).map_err(|e| e.to_string())?);
    }
    let union = Regions::union_all(&regions).map_err(|e| format!("union of custom pad pieces: {e}"))?;
    line_outline(&union, &inputs, rectangular_anchor)
}

/// Resolve every recognized piece, including rings and arcs. Lower the result only
/// when the exported union has a single straight outline at native precision.
pub(super) fn mixed_outline(custom: &source::custom::Geometry, size_nm: [i64; 2]) -> Result<source::custom::PolygonLand, String> {
    use source::custom::Shape;
    let pad = native_pad(custom)?;
    let union = pad.material(size_nm)?;
    let lines: Vec<_> = custom
        .primitives
        .iter()
        .filter_map(|piece| match &piece.shape {
            Shape::Polygon(points) if piece.filled && piece.stroke_nm == 0 => Some(points.iter().copied().map(point).collect::<Vec<_>>()),
            _ => None,
        })
        .collect();
    let rectangular_anchor = (pad.anchor == Anchor::Rectangle).then_some(size_nm);
    let points =
        line_outline(&union, &lines, rectangular_anchor)?.into_iter().map(|p| pcbcraft_kicad::Point { x_nm: p.x_nm, y_nm: p.y_nm }).collect();
    Ok(source::custom::PolygonLand { anchor: custom.anchor, points, stroke_nm: 0, additional: Vec::new() })
}

/// Preserve the source primitives with outline clearance. The caller validates the resulting placed material.
pub(super) fn native_pad(custom: &source::custom::Geometry) -> Result<CompoundPad, String> {
    use source::custom::Clearance;
    if custom.clearance != Clearance::Outline {
        return Err("custom pad primitives require outline clearance".into());
    }
    let anchor = match custom.anchor {
        source::custom::Anchor::Circle => Anchor::Circle,
        source::custom::Anchor::Rectangle => Anchor::Rectangle,
    };
    let pieces = custom.primitives.iter().map(native_primitives).collect::<Result<Vec<_>, _>>()?;
    Ok(CompoundPad { anchor, primitives: pieces.into_iter().flatten().collect() })
}

pub(super) fn point(source: pcbcraft_kicad::Point) -> Point {
    Point { x_nm: source.x_nm, y_nm: source.y_nm }
}

/// Most vertices one native compound polygon holds.
const MAX_PIECE_VERTICES: usize = 64;

/// Convert one source piece. A filled polygon beyond the native vertex limit becomes several
/// polygons that cover it exactly. Each keeps the stroke: widening the pieces and joining them
/// gives the same copper as widening the whole.
fn native_primitives(primitive: &source::custom::Primitive) -> Result<Vec<Primitive>, String> {
    use source::custom::Shape;
    let stroke_nm = primitive.stroke_nm;
    let filled = primitive.filled;
    Ok(vec![match &primitive.shape {
        Shape::Line { start, end } => Primitive::Line { start: point(*start), end: point(*end), stroke_nm },
        Shape::Circle { center, end } => Primitive::Circle { center: point(*center), end: point(*end), stroke_nm, filled },
        Shape::Arc { start, mid, end } => Primitive::Arc { start: point(*start), mid: point(*mid), end: point(*end), stroke_nm },
        Shape::Polygon(points) if filled && points.len() > MAX_PIECE_VERTICES => {
            let pieces = split_polygon(points.iter().copied().map(point).collect())?;
            return Ok(pieces.into_iter().map(|points| Primitive::Polygon { points, stroke_nm, filled }).collect());
        }
        Shape::Polygon(points) => Primitive::Polygon { points: points.iter().copied().map(point).collect(), stroke_nm, filled },
    }])
}

/// Cut a simple polygon along diagonals between its own vertices until every piece fits one
/// native polygon. The pieces share only their cuts and add no vertices, so their union is the
/// source outline. Fails on outlines that cross or repeat themselves.
pub(super) fn split_polygon(points: Vec<Point>) -> Result<Vec<Vec<Point>>, String> {
    use crate::board::geometry::polygon::simple;
    if !simple(&points) {
        return Err("custom pad outline must be simple".into());
    }
    let mut pending = vec![points];
    let mut pieces = Vec::new();
    while let Some(points) = pending.pop() {
        let count = points.len();
        if count <= MAX_PIECE_VERTICES {
            pieces.push(points);
            continue;
        }
        let side = signed_area(&points).signum();
        // Try balanced cuts first. Two simple halves that keep the outline's direction mean the
        // diagonal runs inside it without touching another edge.
        let cut = (count / 8..=count / 2).rev().find_map(|span| {
            (0..count).find_map(|start| {
                let take = |from: usize, edges: usize| (0..=edges).map(|step| points[(from + step) % count]).collect::<Vec<_>>();
                let halves = [take(start, span), take(start + span, count - span)];
                halves.iter().all(|half| signed_area(half).signum() == side && simple(half)).then_some(halves)
            })
        });
        pending.extend(cut.ok_or("custom pad outline can't be divided into native pieces")?);
    }
    Ok(pieces)
}

/// Twice the signed area of a closed ring. The sign gives its direction.
pub(super) fn signed_area(points: &[Point]) -> i128 {
    let next = points.iter().cycle().skip(1);
    points.iter().zip(next).map(|(a, b)| i128::from(a.x_nm) * i128::from(b.y_nm) - i128::from(b.x_nm) * i128::from(a.y_nm)).sum()
}

/// Lower a connected line-only union when it has no enclosed openings and keeps its boundary at native precision.
fn line_outline(union: &Regions, inputs: &[Vec<Point>], rectangular_anchor: Option<[i64; 2]>) -> Result<Vec<Point>, String> {
    let boundaries = union.boundaries().map_err(|e| e.to_string())?;
    let [boundary] = boundaries.as_slice() else {
        return Err("compound pad pieces must form one continuous outline".into());
    };
    if !boundary.holes.is_empty() {
        return Err("compound pad copper with enclosed openings is unsupported".into());
    }
    let points = boundary
        .outer
        .iter()
        .map(|edge| {
            let Edge::Line { start_nm: [x, y] } = *edge else {
                return Err("compound pad copper has a curved boundary requiring native compound geometry");
            };
            if (x - x.round()).abs() > 1e-4 || (y - y.round()).abs() > 1e-4 {
                return Err("compound pad has an intersection between whole-nanometre coordinates");
            }
            Ok(Point { x_nm: x.round() as i64, y_nm: y.round() as i64 })
        })
        .collect::<Result<Vec<_>, _>>()?;

    // Verify that rounding to whole nanometres did not move an edge off every source line.
    let on_line = |p: Point, a: Point, b: Point| {
        i128::from(b.x_nm - a.x_nm) * i128::from(p.y_nm - a.y_nm) == i128::from(b.y_nm - a.y_nm) * i128::from(p.x_nm - a.x_nm)
    };
    let edges = |points: &[Point]| points.iter().copied().enumerate().map(|(i, p)| (p, points[(i + 1) % points.len()])).collect::<Vec<_>>();
    let input_edges: Vec<_> = inputs.iter().flat_map(|ring| edges(ring)).collect();
    let on_anchor_edge = |a: Point, b: Point| {
        rectangular_anchor.is_some_and(|[w, h]| a.x_nm == b.x_nm && 2 * a.x_nm.abs() == w || a.y_nm == b.y_nm && 2 * a.y_nm.abs() == h)
    };
    if !edges(&points).into_iter().all(|(a, b)| on_anchor_edge(a, b) || input_edges.iter().any(|&(c, d)| on_line(a, c, d) && on_line(b, c, d))) {
        return Err("compound pad outline does not lie on its source edges at native precision".into());
    }
    let count = points.len();
    let simple: Vec<_> = (0..count)
        .filter_map(|i| {
            let a = points[(i + count - 1) % count];
            let b = points[i];
            let c = points[(i + 1) % count];
            (!on_line(b, a, c) || a == c).then_some(b)
        })
        .collect();
    if !PadShape::valid_polygon(&simple, 0) {
        return Err("compound pad outline exceeds native polygon limits".into());
    }
    Ok(simple)
}
