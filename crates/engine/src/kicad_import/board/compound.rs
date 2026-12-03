//! Reduce filled straight-edged KiCad pad primitives to an exact single native contour.

use pcbcraft_geometry::planar::{Edge, Regions};

use super::{PadShape, Point, source};

/// Return one native contour for the union. Disjoint pieces, holes and boundaries
/// that cannot be retained at whole-nanometre precision are rejected.
pub(super) fn straight_outline(custom: &source::CustomPolygon, size_nm: [i64; 2]) -> Result<Vec<Point>, String> {
    let simple = |source: &[pcbcraft_kicad::Point]| {
        let points: Vec<_> = source.iter().map(|p| Point { x_nm: p.x_nm, y_nm: p.y_nm }).collect();
        PadShape::valid_polygon(&points, 0).then_some(points).ok_or("invalid compound pad primitive")
    };
    let mut inputs =
        std::iter::once(custom.points.as_slice()).chain(custom.additional.iter().map(Vec::as_slice)).map(simple).collect::<Result<Vec<_>, _>>()?;
    if custom.anchor == source::CustomPadAnchor::Rectangle {
        let [width, height] = size_nm;
        if width % 2 != 0 || height % 2 != 0 {
            return Err("compound rectangular pad anchor sub-nanometre corners are unsupported".into());
        }
        let [x, y] = [width / 2, height / 2];
        inputs.push([[-x, -y], [x, -y], [x, y], [-x, y]].map(|[x_nm, y_nm]| Point { x_nm, y_nm }).to_vec());
    }
    let regions = inputs
        .iter()
        .map(|points| Regions::polygon(&points.iter().map(|point| [point.x_nm, point.y_nm]).collect::<Vec<_>>()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    let union = Regions::union_all(&regions).map_err(|e| format!("union of custom pad pieces: {e}"))?;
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
                return Err("a straight compound pad produced a curved outline");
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
    if !edges(&points).into_iter().all(|(a, b)| input_edges.iter().any(|&(c, d)| on_line(a, c, d) && on_line(b, c, d))) {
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
