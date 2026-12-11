//! Resolve pad-to-via contact through copper clipped to the board stock.
use super::{BoardView, CopperShape, IslandBuilder, PadContour, compares_every_pair, find, join, profile_material};
use crate::{
    Point,
    board::{clearance::index::Tree, fill::Fill},
};
use pcbcraft_geometry::planar::{Operation, Regions, TOLERANCE_NM};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

// Both exact comparisons and spatial-index visits are bounded. No partly connected result
// escapes if the overall candidate cap, per-pair work cap, preparation cap, or cancellation
// is reached.
const MAX_PAIR_VISITS: usize = 2_000_000;
const MAX_OVERLAYS: usize = 4096;
const PAIR_BATCH: usize = 2048;
/// Total boundary comparisons one walk may spend across all candidate pairs. The kernel caps
/// a single gap query at 4,194,304 edge pairs; this aggregate cap stops thousands of complex
/// fragments from multiplying that per-query cap by the whole visit budget.
const MAX_PAIR_WORK: usize = 1 << 28;

/// Debit the product of the candidate pair's boundary counts, charging at least one unit.
/// Saturation prevents an oversized comparison count from wrapping into a small charge.
fn charge_pair(work: &mut usize, left: usize, right: usize) -> Result<(), String> {
    let cost = left.saturating_mul(right).max(1);
    *work = work.checked_sub(cost).ok_or("Profile connectivity exceeded its pair work budget")?;
    Ok(())
}

/// A contact-only or numerically indistinguishable boundary may connect but cannot establish
/// a positive-area path. Preserve it for refusing a negative result when it could matter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Contact {
    Separate,
    Possible,
    Definite,
}

/// Convert a non-arc contact operand to the exact checked material recipe already used for
/// clipping. Reuse an existing analytic profile instead of reconstructing its holes.
fn regions(contour: &PadContour) -> Result<std::borrow::Cow<'_, Regions>, String> {
    if let Some(regions) = contour.resolved_regions() {
        Ok(std::borrow::Cow::Borrowed(regions))
    } else {
        contour.planar_region(|p| [p.x_nm, p.y_nm], 0).map(std::borrow::Cow::Owned).map_err(|e| e.to_string())
    }
}

/// Any authored core vertex of an unresolved conductor strictly inside the other conductor's
/// copper proves a positive-area overlap — a small wedge at the vertex lies inside both —
/// without running an exact Boolean on the pair. Only unresolved cores are probed: a resolved
/// face's inline points are an arbitrary construction seed, not a geometric feature. This is
/// the interior witness the arc endpoints already use, generalized to capsules and area cores;
/// it makes absorbed same-zone contacts cheap against a large resolved island.
fn interior_vertex(a: &PadContour, b: &PadContour) -> bool {
    let inside = |point: Point, other: &PadContour| other.boundary_margin_nm(point) > TOLERANCE_NM;
    let probe = |x: &PadContour, y: &PadContour| {
        y.resolved_regions().is_some()
            && x.resolved_regions().is_none()
            && x.arc_geometry().is_none()
            && x.vertices().iter().any(|&point| inside(point, y))
    };
    probe(a, b) || probe(b, a)
}

/// Classify two already prepared pieces on one layer. A positive gap outside the checked
/// envelope is separate. Simple negative distance is penetration; for zero/rounded gaps
/// use an analytic intersection rather than promoting tangency to a connection.
fn contact(a: &PadContour, b: &PadContour, overlays: &mut usize) -> Result<Contact, String> {
    if interior_vertex(a, b) {
        return Ok(Contact::Definite);
    }
    let gap = match (a.resolved_regions(), b.resolved_regions()) {
        (Some(region), _) => b.gap_to_region(region).map_err(|e| e.to_string())?,
        (_, Some(region)) => a.gap_to_region(region).map_err(|e| e.to_string())?,
        _ => a.gap(b),
    };
    if !gap.is_finite() {
        return Err("Cannot resolve separation between clipped copper pieces".into());
    }
    if gap > TOLERANCE_NM {
        return Ok(Contact::Separate);
    }
    if gap < -TOLERANCE_NM {
        return Ok(Contact::Definite);
    }
    // A native arc endpoint carried strictly inside the other conductor proves its whole
    // round cap overlaps that conductor with positive area, without an exact arc material
    // recipe; the arc's modeled copper includes a half-width disc at each authored endpoint.
    let cap_inside = |arc: &crate::board::arc::geometry::ArcGeometry, other: &PadContour| {
        [arc.start_point(), arc.end_point()].into_iter().any(|point| other.boundary_margin_nm(point) > arc.half_width() + TOLERANCE_NM)
    };
    if a.arc_geometry().is_some_and(|arc| cap_inside(arc, b)) || b.arc_geometry().is_some_and(|arc| cap_inside(arc, a)) {
        return Ok(Contact::Definite);
    }
    if let Some(arc) = a.arc_geometry().or_else(|| b.arc_geometry()) {
        let other = if a.arc_geometry().is_some() { b } else { a };
        if gap > 0.0 || other.resolved_regions().is_none() {
            // A near miss carries no certificate, and an analytic tangency against an
            // unresolved core stays unproven.
            return Ok(Contact::Possible);
        }
        // Overlap with a resolved face rounds the projected gap to zero without a sign.
        // Certify the arc's exact projected sweep and authored end cap by area, so a sweep
        // crossing a plated annulus mid-arc proves contact like any other positive overlap.
        *overlays = overlays.checked_sub(1).ok_or("Profile connectivity exceeded its contact overlay budget")?;
        let recipe = arc_recipe(arc)?;
        let other_regions = regions(other)?;
        let overlap = recipe.boolean(&other_regions, Operation::Intersection).map_err(|e| e.to_string())?;
        let area = overlap.area().map_err(|e| e.to_string())?;
        return Ok(if area.value_nm2 > area.error_bound_nm2 { Contact::Definite } else { Contact::Possible });
    }
    *overlays = overlays.checked_sub(1).ok_or("Profile connectivity exceeded its contact overlay budget")?;
    let left = regions(a)?;
    let right = regions(b)?;
    let overlap = left.boolean(&right, Operation::Intersection).map_err(|e| e.to_string())?;
    let area = overlap.area().map_err(|e| e.to_string())?;
    Ok(if area.value_nm2 > area.error_bound_nm2 { Contact::Definite } else { Contact::Possible })
}

/// The arc's exact projected sweep copper. This is a subset of the arc's modeled material —
/// the authored end cap only adds copper — so any positive overlap it has with another
/// conductor certifies contact; the end cap keeps its own endpoint witness above.
fn arc_recipe(arc: &crate::board::arc::geometry::ArcGeometry) -> Result<Regions, String> {
    let (x, y) = arc.center();
    let sweep = if arc.direction() == crate::board::arc::Direction::Clockwise { arc.sweep() } else { -arc.sweep() };
    Regions::circular_stroke([x as i64, y as i64], arc.radius(), arc.start_angle(), sweep, arc.half_width()).map_err(|e| e.to_string())
}

/// Resolve pad-to-via continuity from physical pieces and pre-proved plated edges, not
/// authored island IDs. A supplied fill must be the immutable source's current Ready slot at
/// both ends. No refill is started. `None` for a via means a boundary-sensitive path or omitted
/// zone copper could connect it.
pub(in crate::board) fn profile_pad_connections(
    view: BoardView<'_>,
    fill: Option<&Fill>,
    mut check: impl FnMut() -> Result<(), String>,
) -> Result<BTreeMap<Uuid, Option<bool>>, String> {
    let ready_generation = || {
        view.completed_zone_fill()
            .filter(|(_, ready)| fill.is_some_and(|requested| std::ptr::eq(requested, ready.as_ref())))
            .map(|(generation, _)| generation)
    };
    let generation = match (fill, view.zones().is_empty()) {
        // A supplied fill binds the Ready slot at both ends. Without one, zone copper is
        // simply omitted and there is no slot to bind.
        (Some(_), false) => Some(ready_generation().ok_or("Profile connectivity requires the exact current Ready zone fill")?),
        _ => None,
    };
    let material = profile_material::prepare(view, fill, &mut check)?;
    let results = connected_vias(material, &mut check)?;
    check()?;
    if generation.is_some() && ready_generation() != generation {
        return Err("Profile connectivity's Ready zone fill changed during calculation".into());
    }
    Ok(results)
}

/// Walk the prepared material one copper layer at a time so through-hole lands duplicated on
/// every layer are never enumerated as cross-layer candidates, then compose the per-layer
/// contact groups with the certified plated edges in one shared definite/possible pair of
/// union-find tables. The visit budget is shared across layers, not per layer.
fn connected_vias(
    material: profile_material::Material,
    mut check: impl FnMut() -> Result<(), String>,
) -> Result<BTreeMap<Uuid, Option<bool>>, String> {
    let count = material.contours.len();
    let mut definite: Vec<usize> = (0..count).collect();
    let mut possible: Vec<usize> = (0..count).collect();
    for (a, b) in &material.plated {
        check()?;
        join(&mut definite, *a, *b);
        join(&mut possible, *a, *b);
    }
    let mut layers: BTreeMap<Uuid, Vec<usize>> = BTreeMap::new();
    for (index, (layer, _)) in material.contours.iter().enumerate() {
        layers.entry(*layer).or_default().push(index);
    }
    let mut overlays = MAX_OVERLAYS;
    let mut visits = MAX_PAIR_VISITS;
    // Charge each pair by the edge count its gap query can compare over. A resolved contour's
    // regions are borrowed, so its expanded count — including the closing joins the kernel
    // adds between unequal adjacent endpoints — is exact and cheap to read from the shared
    // conversion cache. An unresolved core in a pair with a resolved side is charged by a
    // conservative bound instead of its planar conversion, which many such pairs never run
    // because an interior witness settles them first; a pair of two unresolved cores compares
    // stored contour segments directly, so it charges those exactly.
    let expanded: Vec<Option<usize>> = material
        .contours
        .iter()
        .map(|(_, contour)| contour.resolved_regions().map(|regions| regions.boundary_edge_count().map_err(|error| error.to_string())).transpose())
        .collect::<Result<_, _>>()?;
    let mut pair_work = MAX_PAIR_WORK;
    for nodes in layers.values() {
        let shapes: Vec<_> = nodes.iter().map(|&index| CopperShape::Linear(material.contours[index].1.clone())).collect();
        let bounds = shapes.iter().map(CopperShape::bounds).collect();
        let same: Vec<_> = std::iter::repeat_with(|| Some(vec![material.contours[nodes[0]].0])).take(nodes.len()).collect();
        let mut builder = IslandBuilder::with_path(0, shapes, bounds, same, compares_every_pair(nodes.len()));
        loop {
            check()?;
            let batch = visits.min(PAIR_BATCH);
            if batch == 0 {
                return Err("Profile connectivity exceeded its candidate visit budget".into());
            }
            // Debit the whole batch up front: a layer that completes early still consumed
            // its traversal, so the declared cap bounds the actual iteration count.
            visits -= batch;
            let done = builder.advance_with(nodes.len(), batch, TOLERANCE_NM, |builder, i, j| {
                let [left, top, right, bottom] = builder.bounds[i];
                let [x0, y0, x1, y1] = builder.bounds[j];
                if left > x1 + TOLERANCE_NM || x0 > right + TOLERANCE_NM || top > y1 + TOLERANCE_NM || y0 > bottom + TOLERANCE_NM {
                    return Ok(false);
                }
                check()?;
                let (CopperShape::Linear(a), CopperShape::Linear(b)) = (&builder.shapes[i], &builder.shapes[j]) else {
                    return Err("Profile connectivity must use prepared contours".to_owned());
                };
                let stored = |contour: &PadContour| 4 * contour.edges().count() + 4;
                let (left, right) = match (expanded[nodes[i]], expanded[nodes[j]]) {
                    (Some(left), Some(right)) => (left, right),
                    (Some(left), None) => (left, stored(b)),
                    (None, Some(right)) => (stored(a), right),
                    (None, None) => (a.edges().count(), b.edges().count()),
                };
                charge_pair(&mut pair_work, left, right)?;
                let kind = contact(a, b, &mut overlays)?;
                if kind != Contact::Separate {
                    join(&mut possible, nodes[i], nodes[j]);
                }
                Ok(kind == Contact::Definite)
            })?;
            if done {
                break;
            }
        }
        // Fold this layer's contact groups into the shared tables by joining every node to
        // its local root; cross-layer composition happens only through certified plating.
        for (local, &index) in nodes.iter().enumerate() {
            let root = find(&mut builder.parent, local);
            if root != local {
                join(&mut definite, index, nodes[root]);
                join(&mut possible, index, nodes[root]);
            }
        }
        check()?;
    }
    connect_possible_omitted_zones(&material, &layers, &mut possible, &mut visits, &mut check)?;
    let definite_pad_roots: BTreeSet<_> = material.pad_nodes.iter().map(|&node| find(&mut definite, node)).collect();
    let possible_pad_roots: BTreeSet<_> = material.pad_nodes.iter().map(|&node| find(&mut possible, node)).collect();
    let mut results = BTreeMap::new();
    for (via, nodes) in material.via_nodes {
        check()?;
        let answer = if nodes.iter().any(|&node| definite_pad_roots.contains(&find(&mut definite, node))) {
            Some(true)
        } else if nodes.iter().any(|&node| possible_pad_roots.contains(&find(&mut possible, node))) {
            None
        } else {
            Some(false)
        };
        results.insert(via, answer);
    }
    Ok(results)
}

/// Treat every stock region on an omitted layer as potentially filled. Envelopes can merge
/// nearby regions conservatively, so these joins can only yield unknown contact. They do not
/// bridge layers without a plated connection already in the possible-contact graph.
fn connect_possible_omitted_zones(
    material: &profile_material::Material,
    layers: &BTreeMap<Uuid, Vec<usize>>,
    possible: &mut Vec<usize>,
    visits: &mut usize,
    check: &mut impl FnMut() -> Result<(), String>,
) -> Result<(), String> {
    if material.omitted_zone_layers.is_empty() || material.pad_nodes.is_empty() {
        return Ok(());
    }
    let stock = &material.stock_regions;
    let index = Tree::new(stock.clone());
    let mut candidates = |bounds| -> Result<Vec<usize>, String> {
        check()?;
        let hits = index.candidates(bounds, TOLERANCE_NM);
        *visits = visits.checked_sub(hits.len().max(1)).ok_or("Profile connectivity exceeded its omitted-zone visit budget")?;
        Ok(hits)
    };
    let mut regions: Vec<_> = (0..stock.len()).collect();
    for (region, &bounds) in stock.iter().enumerate() {
        for other in candidates(bounds)?.into_iter().filter(|&other| other > region) {
            join(&mut regions, region, other);
        }
    }
    for nodes in material.omitted_zone_layers.iter().filter_map(|layer| layers.get(layer)) {
        let first = possible.len();
        possible.extend(first..first + stock.len());
        for &node in nodes {
            for region in candidates(material.contours[node].1.bounds())? {
                join(possible, node, first + find(&mut regions, region));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schematic::Point;

    /// A checked annulus rejects a conductor wholly inside its bore. A point tangent is
    /// possible, but penetration establishes a definite edge without changing authored rules.
    #[test]
    fn modeled_contact_distinguishes_bore_tangency_and_overlap() {
        // Mean radius 325 µm ± 175 µm gives a 150 µm bore and 500 µm rim.
        let annulus = Regions::circular_ring([0, 0], 325_000.0, 175_000.0).unwrap();
        let annulus = PadContour::from_regions(std::sync::Arc::new(annulus), Point { x_nm: 0, y_nm: 0 });
        let disk = |x_nm| {
            let point = Point { x_nm, y_nm: 0 };
            PadContour::capsule(point, point, 50_000.)
        };
        let mut budget = 4;
        assert_eq!(contact(&annulus, &disk(0), &mut budget).unwrap(), Contact::Separate);
        assert_eq!(contact(&annulus, &disk(550_000), &mut budget).unwrap(), Contact::Possible);
        assert_eq!(contact(&annulus, &disk(525_000), &mut budget).unwrap(), Contact::Definite);
    }

    /// A cutout vertex where two faces meet at one point must not certify a conductive neck.
    #[test]
    fn corner_contact_is_not_a_definite_stock_edge() {
        let contour = |points| PadContour::from_regions(std::sync::Arc::new(Regions::polygon(points).unwrap()), Point { x_nm: 0, y_nm: 0 });
        let left = contour(&[[-1_000_000, -1_000_000], [0, -1_000_000], [0, 0], [-1_000_000, 0]]);
        let corner = contour(&[[0, 0], [1_000_000, 0], [1_000_000, 1_000_000], [0, 1_000_000]]);
        let overlap = contour(&[[-10_000, -10_000], [1_000_000, -10_000], [1_000_000, 1_000_000], [-10_000, 1_000_000]]);
        let mut budget = 2;
        assert_eq!(contact(&left, &corner, &mut budget).unwrap(), Contact::Possible);
        assert_eq!(contact(&left, &overlap, &mut budget).unwrap(), Contact::Definite);
        assert_eq!(budget, 0);
        assert!(contact(&left, &corner, &mut budget).unwrap_err().contains("overlay budget"));
    }

    /// Two fragments sharing a whole edge also have no pairwise area to certify, even though
    /// that shared edge can lie in the interior of their union and carry a full-width crossing.
    #[test]
    fn a_shared_edge_between_fragments_is_not_definite_contact() {
        let contour = |points| PadContour::from_regions(std::sync::Arc::new(Regions::polygon(points).unwrap()), Point { x_nm: 0, y_nm: 0 });
        let left = contour(&[[-1_000_000, -1_000_000], [0, -1_000_000], [0, 1_000_000], [-1_000_000, 1_000_000]]);
        let abutting = contour(&[[0, -1_000_000], [1_000_000, -1_000_000], [1_000_000, 1_000_000], [0, 1_000_000]]);
        let overlapping = contour(&[[-10, -1_000_000], [1_000_000, -1_000_000], [1_000_000, 1_000_000], [-10, 1_000_000]]);
        let mut budget = 2;
        assert_eq!(contact(&left, &abutting, &mut budget).unwrap(), Contact::Possible);
        assert_eq!(contact(&left, &overlapping, &mut budget).unwrap(), Contact::Definite);
    }

    /// An arc endpoint carried inside a rectangular land either proves its whole round cap
    /// overlaps that land with positive area, or, when the cap straddles the land's boundary,
    /// stays an unproven contact. The same arc passing through the land is definite by gap.
    #[test]
    fn an_arc_ending_inside_a_pad_core_proves_only_a_contained_cap() {
        use crate::board::arc::{ArcTrack, Direction};

        let arc = PadContour::circular(&ArcTrack {
            id: Uuid::from_u128(0x26341),
            layer: Uuid::from_u128(0x26342),
            center: Point { x_nm: 0, y_nm: 0 },
            start: Point { x_nm: 2_000_000, y_nm: 0 },
            end: Point { x_nm: 0, y_nm: 2_000_000 },
            width_nm: 200_000,
            direction: Direction::Counterclockwise,
        })
        .unwrap();
        let pad = |x0: i64, y0: i64, x1: i64, y1: i64| {
            PadContour::quadrilateral([
                Point { x_nm: x0, y_nm: y0 },
                Point { x_nm: x1, y_nm: y0 },
                Point { x_nm: x1, y_nm: y1 },
                Point { x_nm: x0, y_nm: y1 },
            ])
        };
        // The endpoint sits 0.5 mm inside this land: its 0.1 mm cap disc is wholly contained.
        let deep = pad(-500_000, 1_500_000, 1_500_000, 4_000_000);
        // Here the endpoint is only 0.05 mm inside, so the cap disc straddles the boundary.
        let shallow = pad(-50_000, 1_950_000, 1_950_000, 4_000_000);
        let mut budget = 8;
        assert_eq!(contact(&arc, &deep, &mut budget).unwrap(), Contact::Definite);
        assert_eq!(contact(&deep, &arc, &mut budget).unwrap(), Contact::Definite);
        assert_eq!(contact(&arc, &shallow, &mut budget).unwrap(), Contact::Possible);
        assert_eq!(contact(&shallow, &arc, &mut budget).unwrap(), Contact::Possible);
        let distant = pad(-4_000_000, -4_000_000, -2_000_000, -2_000_000);
        assert_eq!(contact(&arc, &distant, &mut budget).unwrap(), Contact::Separate);
    }

    /// One thousand separated through-hole lands duplicated across sixty-four layers stay
    /// within the shared visit budget: the walk is layer-local, so identical XY positions on
    /// different layers are never enumerated as candidate pairs. A whole-board index would
    /// visit two million same-outline cross-layer candidates and exhaust the budget.
    #[test]
    fn many_separated_vias_across_layers_stay_within_the_visit_budget() {
        const LAYERS: usize = 64;
        const VIAS: usize = 1_000;
        let layers: Vec<_> = (0..LAYERS).map(|index| Uuid::from_u128(0x30000 + index as u128)).collect();
        let mut material = profile_material::Material::default();
        for via in 0..VIAS {
            let x = (via % 40) as i64 * 2_000_000;
            let y = (via / 40) as i64 * 2_000_000;
            let land = PadContour::from_regions(
                std::sync::Arc::new(Regions::circular_ring([x, y], 325_000.0, 175_000.0).unwrap()),
                Point { x_nm: x, y_nm: y },
            );
            let nodes: Vec<_> = layers
                .iter()
                .map(|layer| {
                    let node = material.contours.len();
                    material.contours.push((*layer, land.clone()));
                    node
                })
                .collect();
            material.via_nodes.insert(Uuid::from_u128(0x40000 + via as u128), nodes);
        }
        let results = connected_vias(material, || Ok(())).unwrap();
        assert_eq!(results.len(), VIAS);
        assert!(results.values().all(|answer| *answer == Some(false)), "a separated land must prove no pad contact");
    }

    /// The shared work budget debits each candidate pair by its operand edge product and
    /// refuses, rather than wrapping, when a degenerate count saturates the multiplication.
    #[test]
    fn pair_work_charges_edge_products_and_refuses_on_exhaustion() {
        let mut work = 100;
        assert!(charge_pair(&mut work, 5, 5).is_ok());
        assert_eq!(work, 75);
        assert!(charge_pair(&mut work, 0, 9).is_ok());
        assert_eq!(work, 74, "an empty complexity still costs one comparison");
        assert_eq!(charge_pair(&mut work, 10, 10).unwrap_err(), "Profile connectivity exceeded its pair work budget");
        assert_eq!(work, 74, "a refused charge must not debit");
        assert!(charge_pair(&mut work, usize::MAX, usize::MAX).is_err(), "saturation must not wrap into a cheap pass");
    }

    /// A sweep crossing a plated annulus mid-arc proves contact by area even though neither
    /// endpoint is near the land; a rim tangency stays unproven and a distant land separate.
    #[test]
    fn an_arc_crossing_an_annulus_mid_sweep_proves_contact() {
        use crate::board::arc::{ArcTrack, Direction};

        let arc = PadContour::circular(&ArcTrack {
            id: Uuid::from_u128(0x26351),
            layer: Uuid::from_u128(0x26352),
            center: Point { x_nm: 0, y_nm: 0 },
            start: Point { x_nm: 1_800_000, y_nm: -2_400_000 },
            end: Point { x_nm: 1_800_000, y_nm: 2_400_000 },
            width_nm: 200_000,
            direction: Direction::Clockwise,
        })
        .unwrap();
        let annulus = |x_nm: i64| {
            PadContour::from_regions(
                std::sync::Arc::new(Regions::circular_ring([x_nm, 0], 325_000.0, 175_000.0).unwrap()),
                Point { x_nm: 0, y_nm: 0 },
            )
        };
        // The sweep copper spans 2.9–3.1 mm radially: it crosses the 3.4 mm land's inner
        // material (3.25 mm inward) without touching its 0.15 mm bore.
        let mut budget = 4;
        assert_eq!(contact(&arc, &annulus(3_400_000), &mut budget).unwrap(), Contact::Definite);
        // 3.6 mm lands start exactly where the sweep copper ends: a point tangency.
        assert_eq!(contact(&arc, &annulus(3_600_000), &mut budget).unwrap(), Contact::Possible);
        assert_eq!(contact(&arc, &annulus(4_000_000), &mut budget).unwrap(), Contact::Separate);
    }

    /// A single pair of ~2,100-edge polygons exceeds the kernel's own per-query comparison
    /// cap and fails closed before any comparison runs, rather than returning a verdict.
    #[test]
    fn one_oversized_pair_fails_closed_on_the_kernel_budget() {
        // One sawtooth comb holds 234 vertices within the polygon limit; nine disjoint rows
        // union into one face set of 2,106 boundary edges.
        let comb = |offset: i64, row: i64| {
            let mut points = vec![[offset, row * 1_000_000], [offset, row * 1_000_000 + 400_000]];
            for tooth in 1..=231 {
                let height = if tooth % 2 == 1 { 100_000 } else { 400_000 };
                points.push([offset + tooth * 100_000, row * 1_000_000 + height]);
            }
            points.push([offset + 23_100_000, row * 1_000_000]);
            Regions::polygon(&points).unwrap()
        };
        let face_set = |offset: i64| {
            let rows: Vec<_> = (0..9).map(|row| comb(offset, row)).collect();
            Regions::union_all(&rows).unwrap()
        };
        let (left, right) = (face_set(0), face_set(10_000_000));
        let contour = |regions: Regions| PadContour::from_regions(std::sync::Arc::new(regions), Point { x_nm: 0, y_nm: 0 });
        let (left, right) = (contour(left), contour(right));
        assert!(left.bounds()[2] > right.bounds()[0] && right.bounds()[2] > left.bounds()[0], "the two sets must be real candidates");
        let mut budget = 4;
        let error = contact(&left, &right, &mut budget).unwrap_err();
        assert!(error.contains("boundary comparison budget"), "{error}");
    }

    /// Distance queries expand stored segments with closing joins between unequal adjacent
    /// endpoints, so the walk charges each pair by the expanded count, not the stored one.
    /// A capsule's planar region grows from four stored segments to six query edges, and a
    /// plated annulus from two to four — the shapes every board walk compares most.
    #[test]
    fn gap_queries_expand_capsule_and_annulus_edges_with_joins() {
        let capsule = PadContour::capsule(Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 2_000_000, y_nm: 0 }, 250_000.);
        let capsule = regions(&capsule).unwrap();
        let stored = capsule.boundaries().unwrap().iter().map(|b| b.outer.len() + b.holes.iter().map(Vec::len).sum::<usize>()).sum::<usize>();
        assert_eq!((stored, capsule.boundary_edge_count().unwrap()), (4, 6), "a capsule region gains two closing joins");
        let annulus = Regions::circular_ring([0, 0], 325_000.0, 175_000.0).unwrap();
        let stored = annulus.boundaries().unwrap().iter().map(|b| b.outer.len() + b.holes.iter().map(Vec::len).sum::<usize>()).sum::<usize>();
        assert_eq!((stored, annulus.boundary_edge_count().unwrap()), (2, 4), "an annulus gains one join per loop");
    }
}
