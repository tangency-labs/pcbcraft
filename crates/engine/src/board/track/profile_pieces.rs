//! Clip one conductor to resolved board stock, without assigning electrical connectivity.

use crate::{
    board::{arc::geometry::ArcGeometry, geometry::Contour},
    schematic::Point,
};
use pcbcraft_geometry::{
    ErrorCode, GeometryError, Result,
    planar::{Operation, Regions},
};
use std::{cmp::Ordering, sync::Arc};

/// Intersect a validated copper contour with strict stock in board coordinates. Each output
/// represents one positive-area analytic face with its own bounds and any holes. Contact with
/// no shared area produces no faces; touching faces are not merged here into graph components.
/// The source anchor is retained for display only. Fragments are ordered by bounds, with ties
/// in the kernel's order.
///
/// The caller handles missing or unresolvable stock; an empty region set is empty stock.
/// An unresolvable copper profile or refused clip is an error, not missing copper. A native
/// arc is preserved or rejected by box proofs when possible. Otherwise the analytic
/// sweep and its authored end cap are clipped together.
pub(super) fn fragments(stock: &Regions, contour: &Contour) -> Result<Vec<Contour>> {
    let resolved = contour.resolved_regions();
    if resolved.is_some_and(Regions::is_empty) {
        return Err(GeometryError::new(ErrorCode::OperationFailed, "Could not resolve conductor material for board profile clipping"));
    }
    let bounds = contour.bounds();
    if bounds.iter().any(|n| !n.is_finite()) || bounds[0] > bounds[2] || bounds[1] > bounds[3] {
        return Err(GeometryError::new(ErrorCode::InvalidParams, "Conductor bounds must be finite and ordered"));
    }
    // A legacy marker can have a point or line core without any copper thickness.
    // Box containment alone cannot distinguish these from positive-area conductors.
    if let Some((core, 0.0)) = contour.rounded_core()
        && !spans_area(core)
    {
        return Ok(Vec::new());
    }
    let anchor = contour.core[0];
    if stock.covers_box(bounds)? {
        return Ok(match resolved {
            Some(material) if material.region_count() > 1 => region_fragments(material, anchor),
            _ => vec![contour.clone()],
        });
    }
    if !stock.may_intersect_box(bounds)? {
        return Ok(Vec::new());
    }
    let material = if let Some(material) = resolved {
        material.clone()
    } else if let Some(geometry) = contour.arc_geometry() {
        arc_copper(geometry)?
    } else {
        contour.planar_region(|p| [p.x_nm, p.y_nm], 0)?
    };
    let clipped = material.boolean(stock, Operation::Intersection)?;
    Ok(region_fragments(&clipped, anchor))
}

/// Resolve the analytic circular sweep and preserve any cap off the projected circle.
pub(super) fn arc_copper(geometry: &ArcGeometry) -> Result<Regions> {
    let sweep = geometry.stroke_regions(0.0)?;
    if !geometry.has_off_circle_end() {
        return Ok(sweep);
    }
    let end = geometry.end_point();
    let diameter = (2.0 * geometry.half_width()) as i64;
    let cap = Regions::circle([end.x_nm, end.y_nm], diameter)?;
    sweep.boolean(&cap, Operation::Union)
}

/// A validated convex core has positive area iff it has three noncollinear vertices.
/// Widen before subtracting; products fit in i128 for supported board coordinates.
fn spans_area(core: &[Point]) -> bool {
    let Some(&a) = core.first() else { return false };
    let Some(&b) = core.iter().find(|&&p| p != a) else { return false };
    let delta = |p: Point| (i128::from(p.x_nm) - i128::from(a.x_nm), i128::from(p.y_nm) - i128::from(a.y_nm));
    let (bx, by) = delta(b);
    core.iter().copied().map(delta).any(|(px, py)| bx * py != by * px)
}

/// Publish one contour per analytic face, never one envelope for disconnected material.
fn region_fragments(material: &Regions, anchor: Point) -> Vec<Contour> {
    let mut pieces: Vec<_> = material.islands().map(|island| Contour::from_regions(Arc::new(island), anchor)).collect();
    pieces.sort_by(|a, b| {
        a.bounds().into_iter().zip(b.bounds()).map(|(x, y)| x.total_cmp(&y)).find(|&order| order != Ordering::Equal).unwrap_or(Ordering::Equal)
    });
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::arc::{ArcTrack, Direction};
    use uuid::Uuid;

    fn at(x_nm: i64, y_nm: i64) -> Point {
        Point { x_nm, y_nm }
    }

    fn stock_rectangle(x0: i64, y0: i64, x1: i64, y1: i64) -> Regions {
        Regions::polygon(&[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]).unwrap()
    }

    fn capsule(a: [i64; 2], b: [i64; 2], width: i64) -> Contour {
        Contour::segment(at(a[0], a[1]), at(b[0], b[1]), width).unwrap()
    }

    /// A slot through the copper divides it, even though the board itself remains connected.
    /// A fully contained probe must contact just the fragment containing it, not the original track.
    #[test]
    fn through_split_yields_independent_fragments_with_local_containment() {
        let rectangle = stock_rectangle(-5_000_000, -4_000_000, 5_000_000, 4_000_000);
        let cutout = stock_rectangle(-300_000, -2_000_000, 300_000, 2_000_000);
        let stock = rectangle.boolean(&cutout, Operation::Difference).unwrap();
        assert_eq!(stock.region_count(), 1);
        let track = capsule([-2_000_000, 0], [2_000_000, 0], 200_001);
        let pieces = fragments(&stock, &track).unwrap();
        let [left, right] = pieces.as_slice() else { panic!("expected two pieces: {pieces:?}") };
        assert!(left.bounds()[2] < 0.0 && right.bounds()[0] > 0.0);
        assert!(!left.touches(right));
        for (x, expected) in [(-1_000_000, [true, false]), (0, [false, false]), (1_000_000, [false, true])] {
            let p = [x, 0];
            let via = capsule(p, p, 20_000);
            assert!(via.touches(&track));
            assert_eq!([via.touches(left), via.touches(right)], expected);
        }
        assert_eq!(fragments(&stock, &track).unwrap(), pieces);
    }

    /// Preserve an interior source contour; reject exterior copper and keep the one surviving
    /// region for copper that enters at an edge.
    #[test]
    fn ordinary_copper_can_yield_zero_or_one_fragment() {
        let stock = stock_rectangle(0, 0, 5_000_000, 4_000_000);
        let inside = capsule([1_000_000, 1_000_000], [3_000_000, 1_000_000], 200_001);
        assert_eq!(fragments(&stock, &inside).unwrap(), vec![inside]);
        let outside = capsule([-2_000_000, 1_000_000], [-1_000_000, 1_000_000], 200_001);
        assert!(fragments(&stock, &outside).unwrap().is_empty());
        assert!(fragments(&Regions::default(), &outside).unwrap().is_empty());
        let enters = capsule([-1_000_000, 1_000_000], [1_000_000, 1_000_000], 200_001);
        let pieces = fragments(&stock, &enters).unwrap();
        let [piece] = pieces.as_slice() else { panic!("expected one piece: {pieces:?}") };
        assert!(piece.bounds()[0].abs() <= 1.0);
        assert!(piece.touches(&capsule([250_000, 1_000_000], [250_000, 1_000_000], 20_000)));
        assert!(!piece.touches(&outside));
    }

    /// Stock and conductor can touch at a point or along an edge without any shared material area.
    #[test]
    fn tangency_and_a_shared_edge_yield_no_fragments() {
        let stock = stock_rectangle(0, 0, 5_000_000, 4_000_000);
        let disk = capsule([-100_000, 1_000_000], [-100_000, 1_000_000], 200_000);
        let pad = Contour::quadrilateral([at(-1_000_000, 1_000_000), at(0, 1_000_000), at(0, 2_000_000), at(-1_000_000, 2_000_000)]);
        assert!(fragments(&stock, &disk).unwrap().is_empty());
        assert!(fragments(&stock, &pad).unwrap().is_empty());
    }

    /// The interior box proof must not treat legacy point or line markers as copper,
    /// but zero expansion on a genuine two-dimensional core still has copper area.
    #[test]
    fn an_interior_core_needs_area_or_positive_radius() {
        let stock = stock_rectangle(-3_000_000, -3_000_000, 3_000_000, 3_000_000);
        let a = at(-1_000_000, -1_000_000);
        let b = at(1_000_000, 1_000_000);
        for marker in [Contour::capsule(a, a, 0.0), Contour::capsule(a, b, 0.0)] {
            assert!(stock.covers_box(marker.bounds()).unwrap());
            assert!(fragments(&stock, &marker).unwrap().is_empty());
        }
        let pad = Contour::quadrilateral([a, at(1_000_000, -1_000_000), b, at(-1_000_000, 1_000_000)]);
        assert_eq!(fragments(&stock, &pad).unwrap(), vec![pad]);
    }

    /// A circular cutout is not replaced by its polygonal envelope or filled back in.
    #[test]
    fn analytic_stock_hole_survives_in_a_connected_fragment() {
        let stock = Regions::circular_ring([0, 0], 2_000_000.0, 500_000.0).unwrap();
        let entirely_in_hole = capsule([-50_000, 0], [50_000, 0], 100_000);
        assert!(fragments(&stock, &entirely_in_hole).unwrap().is_empty());
        let land = capsule([0, 0], [0, 0], 6_000_000);
        let pieces = fragments(&stock, &land).unwrap();
        let [piece] = pieces.as_slice() else { panic!("expected one ring: {pieces:?}") };
        let boundaries = piece.resolved_regions().unwrap().boundaries().unwrap();
        assert_eq!(boundaries[0].holes.len(), 1);
        assert!(boundaries[0].holes[0].iter().all(|edge| matches!(edge, pcbcraft_geometry::planar::Edge::Arc { .. })));
        assert!(!piece.touches(&entirely_in_hole));
        assert!(piece.touches(&capsule([2_000_000, 0], [2_000_000, 0], 100_000)));
    }

    /// Resolved material is authoritative even if its anchor is outside the stock, and its
    /// independent islands must not be recombined by the interior box proof.
    #[test]
    fn resolved_copper_uses_material_and_splits_existing_islands() {
        let regions =
            Regions::union_all(&[Regions::circle([1_000_000, 0], 200_001).unwrap(), Regions::circle([-1_000_000, 0], 200_001).unwrap()]).unwrap();
        let copper = Contour::from_regions(Arc::new(regions), at(5_000_000, 0));
        let stock = stock_rectangle(-2_000_000, -2_000_000, 2_000_000, 2_000_000);
        let pieces = fragments(&stock, &copper).unwrap();
        let [left, right] = pieces.as_slice() else { panic!("expected two circles: {pieces:?}") };
        assert!(left.bounds()[2] < 0.0 && right.bounds()[0] > 0.0);
        let edge_stock = stock_rectangle(1_000_000, -2_000_000, 2_000_000, 2_000_000);
        let pieces = fragments(&edge_stock, &copper).unwrap();
        let [remaining] = pieces.as_slice() else { panic!("expected one partial circle: {pieces:?}") };
        assert!(remaining.bounds()[0] >= 999_999.0);
        assert!(remaining.touches(&capsule([1_050_000, 0], [1_050_000, 0], 20_000)));
        assert!(!remaining.touches(&capsule([950_000, 0], [950_000, 0], 20_000)));
        let unresolved = Contour::from_regions(Arc::new(Regions::default()), at(0, 0));
        assert_eq!(fragments(&stock, &unresolved).unwrap_err().code(), ErrorCode::OperationFailed);
    }

    /// The authored endpoint is 1 nm outside its projected circle. A stock sliver meets the
    /// authored cap but not the projected cap; reporting zero or clipping only the sweep is wrong.
    #[test]
    fn native_arcs_are_clipped_with_the_authored_cap() {
        let arc = Contour::circular(&ArcTrack {
            id: Uuid::from_u128(1),
            layer: Uuid::from_u128(2),
            center: at(0, 0),
            start: at(3_000_000, 0),
            end: at(0, 3_000_001),
            width_nm: 200_001,
            direction: Direction::Clockwise,
        })
        .unwrap();
        let interior = stock_rectangle(-1_000_000, -1_000_000, 4_000_000, 4_000_000);
        assert_eq!(fragments(&interior, &arc).unwrap(), vec![arc.clone()]);
        let exterior = stock_rectangle(-4_000_000, -4_000_000, -2_000_000, -2_000_000);
        assert!(fragments(&exterior, &arc).unwrap().is_empty());
        let crosses_sweep = stock_rectangle(2_000_000, -1_000_000, 4_000_000, 4_000_000);
        let sliver_at_authored_cap = stock_rectangle(-250_000, 3_100_001, 250_000, 3_200_000);
        assert_eq!(fragments(&crosses_sweep, &arc).unwrap().len(), 1);
        assert_eq!(fragments(&sliver_at_authored_cap, &arc).unwrap().len(), 1);
    }

    /// This quarter arc is inside the diagonal even though one corner of its box is outside.
    #[test]
    fn a_diagonal_stock_edge_does_not_refuse_an_interior_arc() {
        let arc = Contour::circular(&ArcTrack {
            id: Uuid::from_u128(1),
            layer: Uuid::from_u128(2),
            center: at(0, 0),
            start: at(-1_000_000, 0),
            end: at(0, 1_000_000),
            width_nm: 200_000,
            direction: Direction::Counterclockwise,
        })
        .unwrap();
        let stock = Regions::polygon(&[[-2_000_000, -2_000_000], [2_000_000, 2_000_000], [-2_000_000, 2_000_000]]).unwrap();
        assert!(!stock.covers_box(arc.bounds()).unwrap());
        let pieces = fragments(&stock, &arc).unwrap();
        let [piece] = pieces.as_slice() else { panic!("expected one piece: {pieces:?}") };
        assert!(piece.touches(&capsule([-1_000_000, 0], [-1_000_000, 0], 20_000)));
        assert!(piece.touches(&capsule([0, 1_000_000], [0, 1_000_000], 20_000)));
    }
}
