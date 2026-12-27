//! Direct display triangulation of regions bounded by lines and circular arcs.
//!
//! Each loop is flattened to the display chord tolerance and the region is triangulated with a
//! constrained Delaunay triangulation, without building a kernel body. Loops that touch at a
//! point, such as two pad openings in a solder mask, are joined there. Anything this cannot
//! prove, such as loops that cross or a hole outside its outline, returns `None` so the caller
//! uses the kernel's display mesher instead.

use cavalier_contours::static_aabb2d_index::StaticAABB2DIndexBuilder;
use spade::{ConstrainedDelaunayTriangulation, Point2, Triangulation};
use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::FRAC_PI_2;

use super::{DisplayMesh, Region2, TOLERANCE_NM};
use pcbcraft_units::NM_PER_MM;
use solidcore_record::Seg2;

/// The most vertices one call flattens; larger meshes use the kernel mesher.
const MAX_VERTICES: usize = 1 << 20;
/// Consecutive flattened points closer than this are one point, in nanometres.
const SAME_POINT_NM: f64 = 1e-3;

/// Triangulate every region with counter-clockwise triangles, or return `None` when any region
/// has a segment other than a line or arc, or loops whose flattened form crosses, or a hole
/// that is not inside the outline.
pub(super) fn mesh(regions: &[Region2], chord_nm: i64) -> Option<DisplayMesh> {
    mesh_within(regions, chord_nm, MAX_VERTICES)
}

/// [`mesh`] with at most `budget` flattened points over all regions. Flattening stops as soon
/// as the next segment would pass the budget, before its points are allocated.
fn mesh_within(regions: &[Region2], chord_nm: i64, mut budget: usize) -> Option<DisplayMesh> {
    let mut mesh = DisplayMesh::default();
    for region in regions {
        let mut loops = Vec::new();
        for lp in region.loops() {
            let points = flatten(&lp.segs, chord_nm as f64, budget)?;
            budget = budget.checked_sub(points.len())?;
            loops.push(points);
        }
        triangulate(&loops, &mut mesh)?;
    }
    Some(mesh)
}

/// Flatten one closed loop to at most `budget` points in nanometres. Arc points lie on the arc
/// and no chord departs from it by more than `chord_nm`; every arc keeps at least one point per
/// quarter turn.
fn flatten(segs: &[Seg2], chord_nm: f64, budget: usize) -> Option<Vec<[f64; 2]>> {
    let nm = |v: solidcore_record::Vec2| [v.x * NM_PER_MM as f64, v.y * NM_PER_MM as f64];
    let push = |points: &mut Vec<[f64; 2]>, point: [f64; 2]| {
        if point.iter().all(|v| v.is_finite()) && points.last().is_none_or(|last| distance(*last, point) > SAME_POINT_NM) {
            points.push(point);
        }
    };
    let mut points: Vec<[f64; 2]> = Vec::new();
    for segment in segs {
        // Each segment adds at most its point count, so refusing before it keeps the budget.
        let room = budget.saturating_sub(points.len());
        match *segment {
            Seg2::Line { a, .. } if room >= 1 => push(&mut points, nm(a)),
            Seg2::Arc { center, radius, start, sweep } if radius.is_finite() && radius > 0.0 && sweep.is_finite() && sweep != 0.0 => {
                let radius_nm = radius * NM_PER_MM as f64;
                let step = 2.0 * (1.0 - chord_nm / radius_nm).clamp(-1.0, 1.0).acos();
                let count = (sweep.abs() / step).ceil().max((sweep.abs() / FRAC_PI_2).ceil()).max(1.0);
                if count > room as f64 {
                    return None;
                }
                let center = nm(center);
                for i in 0..count as usize {
                    let (sin, cos) = (start + sweep * i as f64 / count).sin_cos();
                    push(&mut points, [center[0] + radius_nm * cos, center[1] + radius_nm * sin]);
                }
            }
            _ => return None,
        }
    }
    if points.len() > 1 && distance(points[0], points[points.len() - 1]) <= SAME_POINT_NM {
        points.pop();
    }
    (points.len() >= 3).then_some(points)
}

/// Append one region's triangles. Loops that touch, at a shared point or where a vertex of one
/// lies on an edge of another, are welded there first. The constraints must then be inserted
/// without conflicts or merged points, the kept triangles must be bounded by exactly the loop
/// edges with the material on their left, and their area must equal the outline's less its
/// holes'.
fn triangulate(loops: &[Vec<[f64; 2]>], mesh: &mut DisplayMesh) -> Option<()> {
    let plain = Outline::new(loops);
    append(&plain, mesh).or_else(|| append(&plain.welded()?, mesh))
}

/// Triangulate one outline and append it, changing nothing unless every check passes.
fn append(outline: &Outline, mesh: &mut DisplayMesh) -> Option<()> {
    let cdt = outline.load()?;
    let inside = parity(&cdt)?;
    let polygons: Vec<Vec<[f64; 2]>> = outline.loops.iter().map(|lp| lp.iter().map(|&i| outline.points[i]).collect()).collect();
    let offset = u32::try_from(mesh.vertices_nm.len()).ok()?;
    let mut sides = BTreeSet::new();
    let mut area = 0.0;
    let mut triangles = Vec::new();
    for face in cdt.inner_faces() {
        if !inside.get(face.index()).copied().flatten()? {
            continue;
        }
        let [a, b, c] = face.vertices().map(|v| v.index());
        let [p, q, r] = [a, b, c].map(|i| outline.points[i]);
        let twice = (q[0] - p[0]) * (r[1] - p[1]) - (r[0] - p[0]) * (q[1] - p[1]);
        let [a, b, c] = if twice > 0.0 { [a, b, c] } else { [a, c, b] };
        for (u, v) in [(a, b), (b, c), (c, a)] {
            if !sides.remove(&(v, u)) {
                sides.insert((u, v));
            }
        }
        area += twice.abs() * 0.5;
        triangles.push([a, b, c]);
    }
    // The counter-clockwise triangles leave the material on the left of each boundary edge, so
    // the outline must run counter-clockwise and every hole clockwise. Comparing directed edges
    // refuses a loop whose inside was kept as material, such as a hole flattened outside its
    // outline at a coarse chord, which undirected edges and the area check could both miss.
    let mut boundary = BTreeSet::new();
    for (index, (lp, polygon)) in outline.loops.iter().zip(&polygons).enumerate() {
        let forward = (signed_area(polygon) > 0.0) == (index == 0);
        for (&a, &b) in lp.iter().zip(lp.iter().cycle().skip(1)) {
            boundary.insert(if forward { (a, b) } else { (b, a) });
        }
    }
    if sides != boundary {
        return None;
    }
    let [first, holes @ ..] = polygons.as_slice() else { return None };
    let expected = signed_area(first).abs() - holes.iter().map(|hole| signed_area(hole).abs()).sum::<f64>();
    if expected <= 0.0 || (area - expected).abs() > expected * 1e-7 {
        return None;
    }
    mesh.vertices_nm.extend(outline.points.iter().copied());
    for triangle in triangles {
        mesh.triangles.push(triangle.map(|i| offset + i as u32));
    }
    Some(())
}

type Cdt = ConstrainedDelaunayTriangulation<Point2<f64>>;

/// Even-odd membership of every face, by face index: the faces beyond the convex hull are
/// outside, and crossing a loop edge flips membership. Loops that touch at a point share no
/// edge there, so the count stays right. `None` when two paths to a face disagree.
fn parity(cdt: &Cdt) -> Option<Vec<Option<bool>>> {
    let mut inside = vec![None; cdt.num_all_faces()];
    let mut queue = Vec::new();
    for edge in cdt.directed_edges().filter(|edge| edge.face().is_outer()) {
        let Some(face) = edge.rev().face().as_inner() else { continue };
        let side = edge.is_constraint_edge();
        match inside.get(face.index()).copied()? {
            None => {
                inside[face.index()] = Some(side);
                queue.push(face.fix());
            }
            Some(known) if known != side => return None,
            Some(_) => {}
        }
    }
    while let Some(fixed) = queue.pop() {
        let face = cdt.face(fixed);
        let here = inside.get(face.index()).copied().flatten()?;
        for edge in face.adjacent_edges() {
            let Some(next) = edge.rev().face().as_inner() else { continue };
            let side = here != edge.is_constraint_edge();
            match inside.get(next.index()).copied()? {
                None => {
                    inside[next.index()] = Some(side);
                    queue.push(next.fix());
                }
                Some(known) if known != side => return None,
                Some(_) => {}
            }
        }
    }
    Some(inside)
}

/// The flattened loops of one region as indices into one point list.
struct Outline {
    points: Vec<[f64; 2]>,
    loops: Vec<Vec<usize>>,
}

impl Outline {
    fn new(loops: &[Vec<[f64; 2]>]) -> Self {
        let mut points = Vec::new();
        let mut indices = Vec::new();
        for lp in loops {
            indices.push((points.len()..points.len() + lp.len()).collect());
            points.extend_from_slice(lp);
        }
        Self { points, loops: indices }
    }

    fn constraints(&self) -> Vec<[usize; 2]> {
        self.loops.iter().flat_map(|lp| lp.iter().zip(lp.iter().cycle().skip(1)).map(|(&a, &b)| [a, b])).collect()
    }

    /// Triangulate with every loop edge as a constraint, or `None` when constraints cross or
    /// points coincide.
    fn load(&self) -> Option<Cdt> {
        let points = self.points.iter().map(|&[x, y]| Point2::new(x, y)).collect();
        let mut conflict = false;
        let cdt = Cdt::try_bulk_load_cdt(points, self.constraints(), |_| conflict = true).ok()?;
        (!conflict && cdt.num_vertices() == self.points.len()).then_some(cdt)
    }

    /// Join points closer than the model tolerance and split each edge where a point of any
    /// loop lies on it within that tolerance, so loops that touch share a vertex there.
    /// `None` when a loop collapses or two loops share an edge.
    fn welded(&self) -> Option<Self> {
        let cell = |[x, y]: [f64; 2]| ((x / TOLERANCE_NM).floor() as i64, (y / TOLERANCE_NM).floor() as i64);
        let mut points: Vec<[f64; 2]> = Vec::new();
        let mut cells: BTreeMap<(i64, i64), Vec<usize>> = BTreeMap::new();
        let mut ids = Vec::with_capacity(self.points.len());
        for &point in &self.points {
            let (x, y) = cell(point);
            let near = (-1..=1)
                .flat_map(|dx| (-1..=1).map(move |dy| (x + dx, y + dy)))
                .find_map(|key| cells.get(&key).and_then(|found| found.iter().copied().find(|&i| distance(points[i], point) <= TOLERANCE_NM)));
            ids.push(near.unwrap_or_else(|| {
                cells.entry((x, y)).or_default().push(points.len());
                points.push(point);
                points.len() - 1
            }));
        }
        let mut loops = Vec::with_capacity(self.loops.len());
        for lp in &self.loops {
            let mut welded: Vec<usize> = Vec::with_capacity(lp.len());
            for &i in lp {
                if welded.last() != Some(&ids[i]) {
                    welded.push(ids[i]);
                }
            }
            while welded.len() > 1 && welded.first() == welded.last() {
                welded.pop();
            }
            if welded.len() < 3 {
                return None;
            }
            loops.push(welded);
        }
        let edges: Vec<(usize, usize)> = loops.iter().enumerate().flat_map(|(l, lp)| (0..lp.len()).map(move |k| (l, k))).collect();
        let ends = |&(l, k): &(usize, usize)| {
            let lp: &Vec<usize> = &loops[l];
            (lp[k], lp[(k + 1) % lp.len()])
        };
        let mut builder = StaticAABB2DIndexBuilder::new(edges.len());
        for edge in &edges {
            let (a, b) = ends(edge);
            let ([ax, ay], [bx, by]) = (points[a], points[b]);
            builder.add(ax.min(bx) - TOLERANCE_NM, ay.min(by) - TOLERANCE_NM, ax.max(bx) + TOLERANCE_NM, ay.max(by) + TOLERANCE_NM);
        }
        let index = builder.build().ok()?;
        let mut splits: BTreeMap<usize, Vec<(f64, usize)>> = BTreeMap::new();
        for (v, &[x, y]) in points.iter().enumerate() {
            for e in index.query(x, y, x, y) {
                let (a, b) = ends(&edges[e]);
                if v == a || v == b {
                    continue;
                }
                let ([ax, ay], [bx, by]) = (points[a], points[b]);
                let (dx, dy) = (bx - ax, by - ay);
                let length2 = dx * dx + dy * dy;
                let t = ((x - ax) * dx + (y - ay) * dy) / length2;
                if length2 > 0.0 && t > 0.0 && t < 1.0 && ((x - ax) * dy - (y - ay) * dx).abs() <= TOLERANCE_NM * length2.sqrt() {
                    splits.entry(e).or_default().push((t, v));
                }
            }
        }
        if !splits.is_empty() {
            let mut split_loops: Vec<Vec<usize>> = loops.iter().map(|lp| Vec::with_capacity(lp.len())).collect();
            for (e, edge) in edges.iter().enumerate() {
                let (a, _) = ends(edge);
                split_loops[edge.0].push(a);
                if let Some(inner) = splits.get_mut(&e) {
                    inner.sort_by(|p, q| p.0.total_cmp(&q.0));
                    split_loops[edge.0].extend(inner.iter().map(|&(_, v)| v));
                }
            }
            loops = split_loops;
        }
        let welded = Self { points, loops };
        let mut seen = BTreeSet::new();
        welded.constraints().into_iter().all(|[a, b]| a != b && seen.insert((a.min(b), a.max(b)))).then_some(welded)
    }
}

fn distance(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// The shoelace area about the polygon's first point, so that a small loop far from the board
/// origin keeps its precision.
fn signed_area(polygon: &[[f64; 2]]) -> f64 {
    let Some(&[ox, oy]) = polygon.first() else { return 0.0 };
    polygon.iter().zip(polygon.iter().cycle().skip(1)).map(|(&[ax, ay], &[bx, by])| (ax - ox) * (by - oy) - (bx - ox) * (ay - oy)).sum::<f64>() * 0.5
}

#[cfg(test)]
mod tests {
    use super::super::{Loop2, Vec2};
    use super::*;

    /// One budget covers every loop of every region and is checked before a segment's points
    /// are made, so a face too large for the direct mesher falls back without allocating them.
    #[test]
    fn flattening_stops_at_the_shared_vertex_budget() {
        let circle = |x: f64| Loop2::circle(Vec2::new(x, 0.0), 1.0);
        let points = flatten(&circle(0.0).segs, 1_000.0, usize::MAX).unwrap().len();
        assert!(points > 4, "the chord sets the count, not the quarter-turn minimum");
        assert_eq!(flatten(&circle(0.0).segs, 1_000.0, points).unwrap().len(), points);
        assert!(flatten(&circle(0.0).segs, 1_000.0, points - 1).is_none());

        let two = [circle(0.0), circle(5.0)].map(|outer| Region2 { outer, holes: Vec::new() });
        assert!(mesh_within(&two, 1_000, 2 * points).is_some());
        assert!(mesh_within(&two, 1_000, 2 * points - 1).is_none());
    }
}
