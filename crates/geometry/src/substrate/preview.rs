//! A bounded display triangulation for separated, interior through holes, slots and holes that
//! stop inside the board.
use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::{FRAC_PI_2, PI};

use spade::{ConstrainedDelaunayTriangulation, Point2, Triangulation};

use super::{BoardMesh, BoardPoint, DepthDrill, Region, RoundDrill, SlotDrill, contains, segments};

const MAX_PROFILE_VERTICES: usize = 32_768;
const MIN_CIRCLE_VERTICES: usize = 12;

/// A round drill or a straight slot: a tool path from `ends[0]` to `ends[1]` (equal for a
/// drill) swept by a tool of `radius` nanometres.
#[derive(Clone, Copy)]
pub(crate) struct Opening {
    pub(crate) ends: [BoardPoint; 2],
    pub(crate) radius: f64,
}

impl Opening {
    pub(crate) fn path(self) -> [[f64; 2]; 2] {
        self.ends.map(|end| end.0.map(|v| v as f64))
    }

    /// The smallest X the swept tool reaches.
    pub(crate) fn min_x(self) -> f64 {
        self.ends[0].0[0].min(self.ends[1].0[0]) as f64 - self.radius
    }

    /// The width of the swept tool's envelope along X.
    pub(crate) fn extent_x(self) -> f64 {
        (self.ends[0].0[0] - self.ends[1].0[0]).abs() as f64 + 2.0 * self.radius
    }
}

/// Classify strictly interior, disjoint drill circles and slots without a planar Boolean.
/// Contacts, uncertain clearances, exterior openings and larger batches use the general
/// Boolean. Returns each opening's owning region, in input order.
fn separate_owners(regions: &[Region], openings: &[Opening]) -> Option<Vec<usize>> {
    const CLEARANCE_NM: f64 = 1_000.0;
    if openings.len() > MAX_PROFILE_VERTICES / MIN_CIRCLE_VERTICES {
        return None;
    }
    // Visit openings by their smallest X. Earlier openings whose envelope starts further left
    // than the widest envelope plus the clearance cannot touch the current one.
    let widest = openings.iter().map(|opening| opening.extent_x()).fold(0.0, f64::max);
    let mut order: Vec<_> = (0..openings.len()).collect();
    order.sort_by(|&a, &b| openings[a].min_x().total_cmp(&openings[b].min_x()));
    for (visited, &index) in order.iter().enumerate() {
        let opening = openings[index];
        if order[..visited].iter().rev().take_while(|&&other| opening.min_x() - openings[other].min_x() <= widest + CLEARANCE_NM).any(|&other| {
            let other = openings[other];
            path_distance(opening.path(), other.path()) <= opening.radius + other.radius + CLEARANCE_NM
        }) {
            return None;
        }
    }
    let mut owners = Vec::with_capacity(openings.len());
    for opening in openings {
        let inside = |region: &Region, point| contains(&region.outer, point) && !region.holes.iter().any(|hole| contains(hole, point));
        let owner = regions.iter().position(|region| inside(region, opening.ends[0]))?;
        let region = &regions[owner];
        for contour in std::iter::once(&region.outer).chain(region.holes.iter()) {
            for (a, b) in segments(contour) {
                if path_distance(opening.path(), [a.0, b.0].map(|p| p.map(|v| v as f64))) <= opening.radius + CLEARANCE_NM {
                    return None;
                }
            }
        }
        owners.push(owner);
    }
    Some(owners)
}

/// The distance between two closed segments; either may be a single point. Crossing
/// segments are zero apart.
pub(crate) fn path_distance(first: [[f64; 2]; 2], second: [[f64; 2]; 2]) -> f64 {
    let turn = |[ax, ay]: [f64; 2], [bx, by]: [f64; 2], [px, py]: [f64; 2]| (bx - ax) * (py - ay) - (by - ay) * (px - ax);
    let [a, b] = first;
    let [c, d] = second;
    if turn(a, b, c) * turn(a, b, d) < 0.0 && turn(c, d, a) * turn(c, d, b) < 0.0 {
        return 0.0;
    }
    let to_segment = |[px, py]: [f64; 2], [[ax, ay], [bx, by]]: [[f64; 2]; 2]| {
        let (dx, dy) = (bx - ax, by - ay);
        let length = dx * dx + dy * dy;
        let along = if length > 0.0 { (((px - ax) * dx + (py - ay) * dy) / length).clamp(0.0, 1.0) } else { 0.0 };
        (px - ax - along * dx).hypot(py - ay - along * dy)
    };
    to_segment(a, second).min(to_segment(b, second)).min(to_segment(c, first)).min(to_segment(d, first))
}

/// Triangulate a bounded set of proven non-crossing profile loops. Refuse any topology
/// mismatch, or a slot outside the geometry range, so callers can fall back to exact solid
/// tessellation.
/// Triangulate the board with its through drills and slots, and with `depths`, holes that stop
/// inside it. The board is stacked from slabs between the depths those holes reach: each slab
/// has the holes that pass through it, only the top and bottom slabs have caps, and a hole that
/// ends inside the board gets a flat floor or ceiling there. `None` sends the caller to the solid
/// kernel: openings that touch, cross, come near the outline or would need too many vertices.
pub(super) fn mesh(
    regions: &[Region],
    drills: &BTreeSet<RoundDrill>,
    slots: &[SlotDrill],
    depths: &[DepthDrill],
    thickness: i64,
    chord: i64,
) -> Option<BoardMesh> {
    let slots: BTreeSet<_> = slots.iter().copied().collect();
    if !slots.iter().all(|slot| slot.in_range()) {
        return None;
    }
    let openings: Vec<_> = drills
        .iter()
        .map(|drill| Opening { ends: [drill.center; 2], radius: drill.diameter_nm as f64 * 0.5 })
        .chain(slots.iter().map(|slot| Opening { ends: slot.ends, radius: slot.width_nm as f64 * 0.5 }))
        .chain(depths.iter().map(|hole| Opening { ends: [hole.drill.center; 2], radius: hole.drill.diameter_nm as f64 * 0.5 }))
        .collect();
    let owners = separate_owners(regions, &openings)?;
    let (through_owners, depth_owners) = owners.split_at(drills.len() + slots.len());
    let mut holes: Vec<_> = regions.iter().map(|region| region.holes.clone()).collect();
    let mut stopped: Vec<Vec<(DepthDrill, Vec<BoardPoint>)>> = vec![Vec::new(); regions.len()];
    let mut count: usize = regions.iter().map(|region| region.outer.len() + region.holes.iter().map(Vec::len).sum::<usize>()).sum();
    let rings = drills.iter().map(|drill| circle(*drill, chord)).chain(slots.iter().map(|slot| slot_ring(*slot, chord)));
    for (&owner, ring) in through_owners.iter().zip(rings) {
        let ring = ring?;
        count += ring.len();
        if count > MAX_PROFILE_VERTICES {
            return None;
        }
        holes[owner].push(ring);
    }
    for (&owner, &hole) in depth_owners.iter().zip(depths) {
        let ring = circle(hole.drill, chord)?;
        count += ring.len();
        if count > MAX_PROFILE_VERTICES {
            return None;
        }
        stopped[owner].push((hole, ring));
    }
    let mut mesh = BoardMesh { positions_nm: Vec::new(), triangles: Vec::new() };
    for ((region, holes), stopped) in regions.iter().zip(holes).zip(stopped) {
        let mut levels: Vec<i64> = [0, thickness].into_iter().chain(stopped.iter().flat_map(|(hole, _)| [hole.top_nm, hole.bottom_nm])).collect();
        levels.sort_unstable();
        levels.dedup();
        for slab in levels.windows(2) {
            let [top, bottom] = [slab[0], slab[1]];
            let passing = stopped.iter().filter(|(hole, _)| hole.top_nm <= top && hole.bottom_nm >= bottom).map(|(_, ring)| ring.clone());
            let slab_holes: Vec<_> = holes.iter().cloned().chain(passing).collect();
            add_slab(&mut mesh, &region.outer, &slab_holes, [top, bottom], [top == 0, bottom == thickness])?;
        }
        for (hole, ring) in &stopped {
            if hole.top_nm > 0 {
                add_disk(&mut mesh, ring, hole.top_nm, false)?;
            }
            if hole.bottom_nm < thickness {
                add_disk(&mut mesh, ring, hole.bottom_nm, true)?;
            }
        }
    }
    (!mesh.triangles.is_empty()).then_some(mesh)
}

/// The largest angle between two ring vertices on a circle of `radius` that keeps the chord
/// within the display tolerance, reserving 1 nm for rounding.
fn chord_step(radius: f64, chord: i64) -> f64 {
    2.0 * (1.0 - (chord - 1) as f64 / radius).clamp(-1.0, 1.0).acos()
}

/// Approximate the round opening to the display chord tolerance, reserving 1 nm for rounding.
fn circle(drill: RoundDrill, chord: i64) -> Option<Vec<BoardPoint>> {
    let radius = drill.diameter_nm as f64 * 0.5;
    let count = (std::f64::consts::TAU / chord_step(radius, chord)).ceil().max(MIN_CIRCLE_VERTICES as f64) as usize;
    if count > 256 {
        return None;
    }
    Some(
        (0..count)
            .map(|i| {
                let (sin, cos) = (std::f64::consts::TAU * i as f64 / count as f64).sin_cos();
                BoardPoint([drill.center.0[0] + (radius * cos).round() as i64, drill.center.0[1] + (radius * sin).round() as i64])
            })
            .collect(),
    )
}

/// Approximate a straight slot to the display chord tolerance: a half circle about each tool
/// centre, joined by the two straight sides. Both ends of each half circle lie on a side.
fn slot_ring(slot: SlotDrill, chord: i64) -> Option<Vec<BoardPoint>> {
    let [start, end] = slot.ends;
    let radius = slot.width_nm as f64 * 0.5;
    if start == end {
        return circle(RoundDrill { center: start, diameter_nm: slot.width_nm }, chord);
    }
    let steps = (PI / chord_step(radius, chord)).ceil().max((MIN_CIRCLE_VERTICES / 2) as f64) as usize;
    if steps > 128 {
        return None;
    }
    let heading = ((end.0[1] - start.0[1]) as f64).atan2((end.0[0] - start.0[0]) as f64);
    let mut ring = Vec::with_capacity(2 * steps + 2);
    for (centre, first) in [(end, heading - FRAC_PI_2), (start, heading + FRAC_PI_2)] {
        for i in 0..=steps {
            let (sin, cos) = (first + PI * i as f64 / steps as f64).sin_cos();
            ring.push(BoardPoint([centre.0[0] + (radius * cos).round() as i64, centre.0[1] + (radius * sin).round() as i64]));
        }
    }
    Some(ring)
}

struct Triangulated {
    points: Vec<Point2<f64>>,
    caps: Vec<[usize; 3]>,
    sides: BTreeSet<(usize, usize)>,
}

/// Keep only triangles inside the exterior and outside its cutouts.
fn triangulate(outer: &[BoardPoint], holes: &[Vec<BoardPoint>]) -> Option<Triangulated> {
    let mut points = Vec::new();
    let mut constraints = Vec::new();
    for contour in std::iter::once(outer).chain(holes.iter().map(Vec::as_slice)) {
        let start = points.len();
        points.extend(contour.iter().map(|p| Point2::new(p.0[0] as f64, p.0[1] as f64)));
        constraints.extend((0..contour.len()).map(|i| [start + i, start + (i + 1) % contour.len()]));
    }
    let mut conflict = false;
    let cdt = ConstrainedDelaunayTriangulation::<Point2<f64>>::try_bulk_load_cdt(points.clone(), constraints.clone(), |_| conflict = true).ok()?;
    if conflict || cdt.num_vertices() != points.len() {
        return None;
    }
    let hole_bounds: Vec<_> = holes
        .iter()
        .map(|hole| {
            hole.iter().fold([i64::MAX, i64::MAX, i64::MIN, i64::MIN], |[min_x, min_y, max_x, max_y], point| {
                let [x, y] = point.0;
                [min_x.min(x), min_y.min(y), max_x.max(x), max_y.max(y)]
            })
        })
        .collect();
    let mut caps = Vec::new();
    let mut sides = BTreeSet::new();
    for face in cdt.inner_faces() {
        let ix = face.vertices().map(|v| v.index());
        let [a, b, c] = face.positions();
        let sample = Point2::new((a.x + b.x + c.x) / 3.0, (a.y + b.y + c.y) / 3.0);
        if in_loop(outer, sample)
            && !holes.iter().zip(&hole_bounds).any(|(hole, &[min_x, min_y, max_x, max_y])| {
                sample.x >= min_x as f64 && sample.x <= max_x as f64 && sample.y >= min_y as f64 && sample.y <= max_y as f64 && in_loop(hole, sample)
            })
        {
            caps.push(ix);
            for (u, v) in [(ix[0], ix[1]), (ix[1], ix[2]), (ix[2], ix[0])] {
                if !sides.remove(&(v, u)) {
                    sides.insert((u, v));
                }
            }
        }
    }
    let undirected = |a: usize, b: usize| (a.min(b), a.max(b));
    if sides.iter().map(|&(a, b)| undirected(a, b)).collect::<BTreeSet<_>>() != constraints.into_iter().map(|[a, b]| undirected(a, b)).collect() {
        return None;
    }
    Some(Triangulated { points, caps, sides })
}

/// Triangulate one closed profile for flat display without generating back faces or walls.
pub(super) fn polygon_triangles(outer: &[BoardPoint]) -> Option<Vec<[u32; 3]>> {
    let result = triangulate(outer, &[])?;
    Some(result.caps.into_iter().map(|face| face.map(|index| index as u32)).collect())
}

/// Join adjacent triangles across a single edge while the boundary stays a simple loop.
pub(super) fn split_region(region: &Region) -> Option<Vec<Vec<BoardPoint>>> {
    let Triangulated { points, caps, .. } = triangulate(&region.outer, &region.holes)?;
    let mut neighbours = BTreeMap::new();
    for (index, &[a, b, c]) in caps.iter().enumerate() {
        for (u, v, opposite) in [(a, b, c), (b, c, a), (c, a, b)] {
            neighbours.insert((u, v), (index, opposite));
        }
    }
    let mut used = vec![false; caps.len()];
    let mut polygons = Vec::new();
    for (index, triangle) in caps.into_iter().enumerate() {
        if used[index] {
            continue;
        }
        used[index] = true;
        let mut boundary = triangle.to_vec();
        let mut vertices = BTreeSet::from(triangle);
        loop {
            let neighbour = boundary.iter().enumerate().find_map(|(i, &a)| {
                let b = boundary[(i + 1) % boundary.len()];
                let &(index, opposite) = neighbours.get(&(b, a))?;
                (!used[index] && !vertices.contains(&opposite)).then_some((i, index, opposite))
            });
            let Some((edge, index, opposite)) = neighbour else { break };
            used[index] = true;
            vertices.insert(opposite);
            boundary.insert(edge + 1, opposite);
        }
        polygons.push(boundary.into_iter().map(|index| BoardPoint([points[index].x as i64, points[index].y as i64])).collect());
    }
    Some(polygons)
}

/// Extrude exactly the recovered cap boundary as side walls.
/// Add one slab of a region between the depths `[top, bottom]` below the top face: walls on every
/// contour, and a cap on each side that `caps` marks as a face of the board.
fn add_slab(mesh: &mut BoardMesh, outer: &[BoardPoint], holes: &[Vec<BoardPoint>], [top, bottom]: [i64; 2], caps: [bool; 2]) -> Option<()> {
    let Triangulated { points, caps: faces, sides } = triangulate(outer, holes)?;
    let upper = mesh.positions_nm.len() as u32;
    let lower = upper + points.len() as u32;
    for z in [-top, -bottom] {
        mesh.positions_nm.extend(points.iter().map(|p| [p.x as i64, p.y as i64, z]));
    }
    for [a, b, c] in faces {
        let [a, b, c] = [a as u32, b as u32, c as u32];
        if caps[0] {
            mesh.triangles.push([upper + a, upper + b, upper + c]);
        }
        if caps[1] {
            mesh.triangles.push([lower + a, lower + c, lower + b]);
        }
    }
    for (a, b) in sides {
        let (a, b) = (a as u32, b as u32);
        mesh.triangles.extend([[upper + a, lower + a, upper + b], [upper + b, lower + a, lower + b]]);
    }
    Some(())
}

/// Close a hole that ends inside the board with a flat disk at `depth` below the top face. A floor
/// (`up`) faces up into the hole, as the top cap does; a ceiling faces down.
fn add_disk(mesh: &mut BoardMesh, ring: &[BoardPoint], depth: i64, up: bool) -> Option<()> {
    let faces = polygon_triangles(ring)?;
    let base = mesh.positions_nm.len() as u32;
    mesh.positions_nm.extend(ring.iter().map(|p| [p.0[0], p.0[1], -depth]));
    mesh.triangles.extend(faces.into_iter().map(|[a, b, c]| if up { [base + a, base + b, base + c] } else { [base + a, base + c, base + b] }));
    Some(())
}

/// Classify a triangle's interior sample against a constraint loop using half-open crossings.
fn in_loop(contour: &[BoardPoint], p: Point2<f64>) -> bool {
    segments(contour).fold(false, |inside, (a, b)| {
        let [ax, ay] = a.0.map(|v| v as f64);
        let [bx, by] = b.0.map(|v| v as f64);
        inside ^ ((ay > p.y) != (by > p.y) && p.x < ax + (bx - ax) * (p.y - ay) / (by - ay))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MM: i64 = 1_000_000;

    fn board(width: i64, height: i64) -> Vec<Region> {
        vec![Region { outer: [[0, 0], [width, 0], [width, height], [0, height]].map(BoardPoint).to_vec(), holes: Vec::new() }]
    }

    /// Whether the top cap covers a point, with the same edge-inclusive test as the board tests.
    fn top_covers(mesh: &BoardMesh, [x, y]: [i64; 2]) -> bool {
        let orient = |a: [i64; 3], b: [i64; 3], p: [i64; 2]| {
            i128::from(b[0] - a[0]) * i128::from(p[1] - a[1]) - i128::from(b[1] - a[1]) * i128::from(p[0] - a[0])
        };
        mesh.triangles.iter().any(|triangle| {
            let [a, b, c] = triangle.map(|i| mesh.positions_nm[i as usize]);
            let sign = orient(a, b, [c[0], c[1]]).signum();
            a[2] == 0
                && b[2] == 0
                && c[2] == 0
                && sign != 0
                && [orient(a, b, [x, y]), orient(b, c, [x, y]), orient(c, a, [x, y])].into_iter().all(|t| sign * t >= 0)
        })
    }

    /// A USB-C shell slot beside round drills no longer sends the whole board to the solid
    /// kernel: the slot and drills are cut by direct triangulation, the slot to its rounded ends.
    #[test]
    fn interior_slots_are_triangulated_with_the_drills() {
        let drills = BTreeSet::from([RoundDrill { center: BoardPoint([2 * MM, 2 * MM]), diameter_nm: 300_000 }]);
        let slot = SlotDrill { ends: [BoardPoint([5 * MM, 3 * MM]), BoardPoint([5 * MM, 4_400_000])], width_nm: 600_000 };
        let mesh = mesh(&board(10 * MM, 8 * MM), &drills, &[slot], &[], 1_600_000, 500).unwrap();
        assert!(!top_covers(&mesh, [2 * MM, 2 * MM]));
        assert!(top_covers(&mesh, [2_200_000, 2 * MM]));
        // Inside the slot near both rounded ends and beside its straight side.
        for open in [[5 * MM, 2_710_000], [5 * MM, 4_690_000], [5_280_000, 3_700_000]] {
            assert!(!top_covers(&mesh, open), "{open:?} is in the slot");
        }
        for solid in [[5 * MM, 2_690_000], [5 * MM, 4_710_000], [5_310_000, 3_700_000]] {
            assert!(top_covers(&mesh, solid), "{solid:?} is board material");
        }
        // The slot's wall joins the top and bottom caps.
        assert!(mesh.triangles.iter().any(|triangle| {
            let points = triangle.map(|i| mesh.positions_nm[i as usize]);
            points.iter().any(|p| p[2] == 0) && points.iter().any(|p| p[2] == -1_600_000) && points.iter().all(|p| (p[0] - 5 * MM).abs() <= 300_000)
        }));
    }

    /// Openings that touch each other or come near the outline are left to the exact Boolean.
    #[test]
    fn slots_near_other_openings_or_the_edge_use_the_exact_cut() {
        let slot = SlotDrill { ends: [BoardPoint([5 * MM, 3 * MM]), BoardPoint([5 * MM, 4_400_000])], width_nm: 600_000 };
        // A drill whose rim meets the slot's straight side.
        let touching = BTreeSet::from([RoundDrill { center: BoardPoint([5_450_000, 3_700_000]), diameter_nm: 300_000 }]);
        assert!(mesh(&board(10 * MM, 8 * MM), &touching, &[slot], &[], 1_600_000, 500).is_none());
        // Two slots crossing each other.
        let crossing = SlotDrill { ends: [BoardPoint([4 * MM, 3_700_000]), BoardPoint([6 * MM, 3_700_000])], width_nm: 600_000 };
        assert!(mesh(&board(10 * MM, 8 * MM), &BTreeSet::new(), &[slot, crossing], &[], 1_600_000, 500).is_none());
        // A slot reaching the board edge.
        assert!(mesh(&board(5_200_000, 8 * MM), &BTreeSet::new(), &[slot], &[], 1_600_000, 500).is_none());
        // A slot of no width.
        let empty = SlotDrill { ends: [BoardPoint([5 * MM, 3 * MM]); 2], width_nm: 0 };
        assert!(mesh(&board(10 * MM, 8 * MM), &BTreeSet::new(), &[empty], &[], 1_600_000, 500).is_none());
    }

    /// A blind hole from the top and a buried hole are triangulated without the kernel. The mesh is
    /// closed, holds the board's volume less the two holes, opens only the top face over the blind
    /// hole, and has a floor or ceiling wherever a hole ends inside the board.
    #[test]
    fn holes_that_stop_inside_the_board_are_triangulated() {
        let thickness = 1_600_000;
        let blind = DepthDrill { drill: RoundDrill { center: BoardPoint([3 * MM, 3 * MM]), diameter_nm: 300_000 }, top_nm: 0, bottom_nm: 200_000 };
        let buried =
            DepthDrill { drill: RoundDrill { center: BoardPoint([6 * MM, 3 * MM]), diameter_nm: 300_000 }, top_nm: 200_000, bottom_nm: 1_400_000 };
        let through = BTreeSet::from([RoundDrill { center: BoardPoint([8 * MM, 5 * MM]), diameter_nm: 400_000 }]);
        let mesh = mesh(&board(10 * MM, 8 * MM), &through, &[], &[blind, buried], thickness, 500).unwrap();
        let point = |i: u32| mesh.positions_nm[i as usize];
        let mut edges = BTreeMap::new();
        for &[a, b, c] in &mesh.triangles {
            for (u, v) in [(a, b), (b, c), (c, a)] {
                *edges.entry((point(u), point(v))).or_insert(0i32) += 1;
            }
        }
        for (&(u, v), &n) in &edges {
            assert_eq!(edges.get(&(v, u)).copied().unwrap_or(0), n, "edge {u:?}-{v:?} has no matching neighbour");
        }
        let volume: f64 = mesh
            .triangles
            .iter()
            .map(|&[a, b, c]| {
                let [a, b, c] = [a, b, c].map(|i| point(i).map(|v| v as f64 * 1e-6));
                (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0]) + a[2] * (b[0] * c[1] - b[1] * c[0])) / 6.0
            })
            .sum();
        let ring_area = |drill: RoundDrill| {
            let ring = circle(drill, 500).unwrap();
            segments(&ring).map(|(p, q)| (p.0[0] as f64 * q.0[1] as f64 - q.0[0] as f64 * p.0[1] as f64) * 1e-12 / 2.0).sum::<f64>().abs()
        };
        let expected = 80.0 * 1.6 - ring_area(through.first().copied().unwrap()) * 1.6 - ring_area(blind.drill) * 0.2 - ring_area(buried.drill) * 1.2;
        assert!((volume.abs() - expected).abs() < 1e-6, "volume {volume} against {expected}");
        assert!(!top_covers(&mesh, [3 * MM, 3 * MM]), "the blind hole opens the top");
        assert!(top_covers(&mesh, [6 * MM, 3 * MM]), "the buried hole leaves the top closed");
        let bottom_covers = |at: [i64; 2]| {
            let flipped = BoardMesh {
                positions_nm: mesh.positions_nm.iter().map(|p| [p[0], p[1], if p[2] == -thickness { 0 } else { 1 }]).collect(),
                triangles: mesh.triangles.clone(),
            };
            top_covers(&flipped, at)
        };
        assert!(bottom_covers([3 * MM, 3 * MM]) && bottom_covers([6 * MM, 3 * MM]) && !bottom_covers([8 * MM, 5 * MM]));
        for depth in [200_000, 1_400_000] {
            assert!(mesh.triangles.iter().any(|t| t.iter().all(|&i| point(i)[2] == -depth && (point(i)[0] - 6 * MM).abs() <= 150_000)));
        }
    }

    /// A depth drill centred at the far end of the coordinate range is refused, not an overflow.
    #[test]
    fn a_depth_drill_at_the_range_limit_is_refused() {
        for center in [[i64::MIN, 0], [0, i64::MIN], [i64::MAX, i64::MAX]] {
            let hole = DepthDrill { drill: RoundDrill { center: BoardPoint(center), diameter_nm: 300_000 }, top_nm: 0, bottom_nm: 200_000 };
            let refused = super::super::check_depth_drills(&[hole], 1_600_000);
            assert_eq!(refused.unwrap_err().code(), crate::ErrorCode::InvalidParams);
        }
        let inside = DepthDrill { drill: RoundDrill { center: BoardPoint([3 * MM, 3 * MM]), diameter_nm: 300_000 }, top_nm: 0, bottom_nm: 200_000 };
        assert!(super::super::check_depth_drills(&[inside], 1_600_000).is_ok());
    }
}
