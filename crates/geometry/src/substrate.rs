//! Exact board-outline assembly and the kernel-neutral substrate interface.

use std::collections::{BTreeMap, BTreeSet};

use crate::{Body, ErrorCode, GeometryError, MAX_LENGTH_NM, Result, kernel};

mod preview;
mod steps;

pub use steps::{CutoutSteps, OutlineSteps};

/// A point in the PCB's XY plane, in authored board coordinates and whole nanometres.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct BoardPoint(pub [i64; 2]);

/// One Board Outline drawing. Closed drawings omit the repeated end point.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlinePath {
    pub points: Vec<BoardPoint>,
    pub closed: bool,
}

/// One through drill, without its copper land or plating, in board nanometres.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RoundDrill {
    pub center: BoardPoint,
    pub diameter_nm: i64,
}

/// A straight routed opening, described by the two tool centres and tool width.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SlotDrill {
    pub ends: [BoardPoint; 2],
    pub width_nm: i64,
}

/// A recess profile cut concentrically into a round through drill.
#[derive(Clone, Copy, Debug)]
pub enum RecessProfile {
    Counterbore { depth_nm: i64 },
    Countersink { included_angle_mdeg: u32 },
}

/// A secondary stock removal starting on either face of the substrate.
#[derive(Clone, Copy, Debug)]
pub struct Recess {
    pub pilot: RoundDrill,
    pub diameter_nm: i64,
    pub from_bottom: bool,
    pub profile: RecessProfile,
}

/// A round hole between two depths below the top face, such as the drill of a blind or buried via.
/// A hole from the top face has `top_nm` 0, one to the bottom face has `bottom_nm` equal to the
/// thickness, and a hole between neither is closed inside the stock.
#[derive(Clone, Copy, Debug)]
pub struct DepthDrill {
    pub drill: RoundDrill,
    pub top_nm: i64,
    pub bottom_nm: i64,
}

/// A derived triangle mesh, in board coordinates rounded to whole nanometres.
#[derive(Debug)]
pub struct BoardMesh {
    pub positions_nm: Vec<[i64; 3]>,
    pub triangles: Vec<[u32; 3]>,
}

/// Build substrate from the Board Outline centre lines and round through drills, in the XY frame
/// the caller chooses. Material starts at Z=0 and ends at `thickness_nm`. Closed contours alternate material and void by nesting,
/// independent of winding; open paths must join at exactly matching endpoints. Drawings that
/// cross, touch or leave an unclosed contour are refused, never replaced with a bounding box.
/// Drills are subtracted as circles, including where they overlap or meet a board edge.
///
/// This does not change the document, write a file, or construct any component models.
/// A build without a kernel returns [`ErrorCode::KernelUnavailable`] for valid inputs.
/// Kernel modelling tolerances can refuse features that are too small or close to resolve.
pub fn build(paths: &[OutlinePath], drills: &[RoundDrill], thickness_nm: i64) -> Result<Body> {
    build_with_slots(paths, drills, &[], thickness_nm)
}

/// Build the board substrate with both round drills and straight slots.
pub fn build_with_slots(paths: &[OutlinePath], drills: &[RoundDrill], slots: &[SlotDrill], thickness_nm: i64) -> Result<Body> {
    build_with_recesses(paths, drills, slots, &[], thickness_nm)
}

/// Build the substrate with concentric counterbores or countersinks in round drills.
pub fn build_with_recesses(
    paths: &[OutlinePath],
    drills: &[RoundDrill],
    slots: &[SlotDrill],
    recesses: &[Recess],
    thickness_nm: i64,
) -> Result<Body> {
    build_with_depth_drills(paths, drills, slots, recesses, &[], thickness_nm)
}

/// Build the substrate as [`build_with_recesses`] does, and cut holes that stop inside the stock.
/// A depth drill must lie in the geometry range, have a positive diameter and run downwards
/// within the thickness without going through it; otherwise the build is refused.
pub fn build_with_depth_drills(
    paths: &[OutlinePath],
    drills: &[RoundDrill],
    slots: &[SlotDrill],
    recesses: &[Recess],
    depth_drills: &[DepthDrill],
    thickness_nm: i64,
) -> Result<Body> {
    check_depth_drills(depth_drills, thickness_nm)?;
    let (regions, drills) = inputs(paths, drills, thickness_nm)?;
    check_recesses(recesses, &drills, thickness_nm)?;
    let solid = kernel::substrate(&regions, drills, slots, thickness_nm)?;
    cut_openings(solid, recesses, depth_drills, thickness_nm)
}

/// Build the substrate as [`build_with_depth_drills`] does, from planar board material instead
/// of outline vertices. The boundary of the material is extruded as it is: a circular arc
/// becomes a cylindrical wall and is never replaced by chords. The material lies in the XY frame
/// the caller chooses and already has its cut-outs removed. Drills, slots, recesses and depth
/// drills are checked and cut as for a vertex outline.
///
/// Empty material is refused. A build without a kernel returns [`ErrorCode::KernelUnavailable`]
/// for valid inputs.
pub fn build_from_material(
    material: &crate::planar::Regions,
    drills: &[RoundDrill],
    slots: &[SlotDrill],
    recesses: &[Recess],
    depth_drills: &[DepthDrill],
    thickness_nm: i64,
) -> Result<Body> {
    check_depth_drills(depth_drills, thickness_nm)?;
    check_thickness(thickness_nm)?;
    if material.is_empty() {
        return Err(invalid("the Board Outline encloses no board material"));
    }
    let drills = checked_drills(drills)?;
    check_recesses(recesses, &drills, thickness_nm)?;
    let solid = kernel::material_substrate(material, drills, slots, thickness_nm)?;
    cut_openings(solid, recesses, depth_drills, thickness_nm)
}

/// Refuse a recess that does not widen an existing round drill, lies outside the geometry
/// range, has a countersink angle outside 0 to 180 degrees, or is as deep as the board.
fn check_recesses(recesses: &[Recess], drills: &BTreeSet<RoundDrill>, thickness_nm: i64) -> Result<()> {
    for recess in recesses {
        if !drills.contains(&recess.pilot)
            || !((recess.pilot.diameter_nm + 1)..=MAX_LENGTH_NM).contains(&recess.diameter_nm)
            || i128::from(recess.pilot.center.0.into_iter().map(i64::abs).max().unwrap_or_default()) * 2 + i128::from(recess.diameter_nm)
                > i128::from(MAX_LENGTH_NM) * 2
        {
            return Err(invalid("a recess must fit in the geometry range and widen an existing round drill"));
        }
        let depth_nm = match recess.profile {
            RecessProfile::Counterbore { depth_nm } => depth_nm as f64,
            RecessProfile::Countersink { included_angle_mdeg } => {
                if !(1..180_000).contains(&included_angle_mdeg) {
                    return Err(invalid("the countersink angle must be between 0 and 180 degrees"));
                }
                let half_angle = (f64::from(included_angle_mdeg) / 2_000.0).to_radians();
                (recess.diameter_nm - recess.pilot.diameter_nm) as f64 / (2.0 * half_angle.tan())
            }
        };
        if depth_nm <= 0.0 || depth_nm >= thickness_nm as f64 {
            return Err(invalid("the recess depth must be positive and less than the finished board thickness"));
        }
    }
    Ok(())
}

/// Cut the checked recesses and depth drills into the drilled substrate and name the body.
fn cut_openings(solid: kernel::KernelBody, recesses: &[Recess], depth_drills: &[DepthDrill], thickness_nm: i64) -> Result<Body> {
    let solid = if recesses.is_empty() { solid } else { kernel::cut_recesses(solid, recesses, thickness_nm)? };
    let solid = if depth_drills.is_empty() { solid } else { kernel::cut_depth_drills(solid, depth_drills, thickness_nm)? };
    Ok(Body { name: "Board substrate".into(), solid, block: None })
}

/// Mesh the board with Z = 0 at the top. Use direct profile triangulation for separated
/// holes and slots, and fall back to the solid kernel when an opening crosses or comes near
/// a boundary or another opening.
pub fn display_board(paths: &[OutlinePath], drills: &[RoundDrill], thickness_nm: i64, chord_nm: i64) -> Result<BoardMesh> {
    display_board_with_slots(paths, drills, &[], thickness_nm, chord_nm)
}

/// Mesh the same substrate used for STEP, including straight slots.
pub fn display_board_with_slots(
    paths: &[OutlinePath],
    drills: &[RoundDrill],
    slots: &[SlotDrill],
    thickness_nm: i64,
    chord_nm: i64,
) -> Result<BoardMesh> {
    if !(1..=MAX_LENGTH_NM).contains(&chord_nm) {
        return Err(invalid("mesh chord tolerance must be positive and within the geometry range"));
    }
    let (regions, drills) = inputs(paths, drills, thickness_nm)?;
    if let Some(mesh) = preview::mesh(&regions, &drills, slots, &[], thickness_nm, chord_nm) {
        return Ok(mesh);
    }
    let solid = kernel::substrate(&regions, drills, slots, thickness_nm)?;
    let mut mesh = kernel::substrate_mesh(&solid, chord_nm)?;
    for point in &mut mesh.positions_nm {
        point[2] -= thickness_nm;
    }
    Ok(mesh)
}

/// Mesh the substrate as [`display_board_with_slots`] does, with holes that stop inside the board.
/// Separated holes are triangulated directly, like through drills; others are cut by the solid
/// kernel. The depth drills are checked as [`build_with_depth_drills`] checks them.
pub fn display_board_with_depth_drills(
    paths: &[OutlinePath],
    drills: &[RoundDrill],
    slots: &[SlotDrill],
    depth_drills: &[DepthDrill],
    thickness_nm: i64,
    chord_nm: i64,
) -> Result<BoardMesh> {
    if depth_drills.is_empty() {
        return display_board_with_slots(paths, drills, slots, thickness_nm, chord_nm);
    }
    if !(1..=MAX_LENGTH_NM).contains(&chord_nm) {
        return Err(invalid("mesh chord tolerance must be positive and within the geometry range"));
    }
    check_depth_drills(depth_drills, thickness_nm)?;
    let (regions, drills) = inputs(paths, drills, thickness_nm)?;
    if let Some(mesh) = preview::mesh(&regions, &drills, slots, depth_drills, thickness_nm, chord_nm) {
        return Ok(mesh);
    }
    let solid = kernel::cut_depth_drills(kernel::substrate(&regions, drills, slots, thickness_nm)?, depth_drills, thickness_nm)?;
    let mut mesh = kernel::substrate_mesh(&solid, chord_nm)?;
    for point in &mut mesh.positions_nm {
        point[2] -= thickness_nm;
    }
    Ok(mesh)
}

/// Refuse a depth drill outside the geometry range, without a positive diameter, or that does not
/// run downwards between two depths within the thickness without going through the board.
fn check_depth_drills(depth_drills: &[DepthDrill], thickness_nm: i64) -> Result<()> {
    for hole in depth_drills {
        let [x, y] = hole.drill.center.0.map(i128::from);
        let reach = x.abs().max(y.abs()) * 2 + i128::from(hole.drill.diameter_nm);
        if !(1..=MAX_LENGTH_NM).contains(&hole.drill.diameter_nm)
            || reach > i128::from(MAX_LENGTH_NM) * 2
            || hole.top_nm < 0
            || hole.bottom_nm > thickness_nm
            || hole.top_nm >= hole.bottom_nm
            || (hole.top_nm == 0 && hole.bottom_nm == thickness_nm)
        {
            return Err(invalid("a depth drill must fit in the geometry range and run between two depths within the board"));
        }
    }
    Ok(())
}

/// Resolve the board's planar stock before drilling, preserving cutouts and nested islands.
pub fn planar_outline(paths: &[OutlinePath]) -> Result<crate::planar::Regions> {
    crate::planar::Regions::from_outline(outline_regions(closed_loops(paths)?)?)
}

impl SlotDrill {
    /// Build the exact round-ended cutter profile in the substrate plane.
    pub fn profile(self) -> Result<crate::planar::Regions> {
        if !self.in_range() {
            return Err(invalid("through slot must be positive and lie within the geometry range"));
        }
        crate::planar::Regions::rounded_core(&self.ends.map(|end| end.0), self.width_nm as f64 / 2.)
    }

    /// Whether the width is positive and the whole slot lies within the geometry range.
    pub(crate) fn in_range(self) -> bool {
        (1..=MAX_LENGTH_NM).contains(&self.width_nm)
            && self
                .ends
                .iter()
                .all(|&end| bounded(end) && end.0.iter().map(|p| p.abs()).max().unwrap_or_default() * 2 + self.width_nm <= MAX_LENGTH_NM * 2)
    }
}

/// Assemble and validate outline centerlines, returning each exterior and cutout as a
/// closed contour without a repeated endpoint. Contours must be closed and must not touch.
pub fn outline_contours(paths: &[OutlinePath]) -> Result<Vec<Vec<BoardPoint>>> {
    Ok(outline_pieces(paths)?.into_iter().flat_map(|region| std::iter::once(region.outer).chain(region.holes)).collect())
}

/// Assemble and validate outline centerlines like [`outline_contours`], keeping each piece of
/// material with its own cutouts.
pub fn outline_pieces(paths: &[OutlinePath]) -> Result<Vec<Region>> {
    outline_regions(closed_loops(paths)?)
}

/// Assemble the validated material exteriors without returning holes.
pub fn outline_exteriors(paths: &[OutlinePath]) -> Result<Vec<Vec<BoardPoint>>> {
    Ok(outline_pieces(paths)?.into_iter().map(|region| region.outer).collect())
}

/// Check that every added cutout is a distinct void and leaves the existing exteriors intact.
pub fn validate_outline_cutouts(outline: &[OutlinePath], cutouts: &[OutlinePath]) -> Result<()> {
    if cutouts.is_empty() {
        return outline_regions(closed_loops(outline)?).map(|_| ());
    }
    let contours = closed_loops(cutouts)?;
    let original = outline_regions(closed_loops(outline)?)?;
    let combined: Vec<_> = outline.iter().chain(cutouts).cloned().collect();
    let resolved = outline_regions(closed_loops(&combined)?)?;
    if !original.iter().map(|region| &region.outer).eq(resolved.iter().map(|region| &region.outer))
        || contours.iter().any(|cutout| !resolved.iter().any(|region| region.holes.contains(cutout)))
    {
        return Err(invalid("footprint cutouts must be enclosed by board material and clear of other contours"));
    }
    Ok(())
}

/// Triangulate one simple polygon for display. Returned indices address the original points.
pub fn polygon_triangles(points: &[BoardPoint]) -> Result<Vec<[u32; 3]>> {
    if !(3..=MAX_OUTLINE_POINTS).contains(&points.len()) || points.iter().any(|&p| !bounded(p)) {
        return Err(invalid("polygon points are outside the display limits"));
    }
    preview::polygon_triangles(points).filter(|faces| !faces.is_empty()).ok_or_else(|| invalid("unable to triangulate simple polygon"))
}

/// Remove exactly retraced edges from a filled path and partition the resulting
/// material into simple polygons. The boolean reports when quantization left a short
/// crossing or reversal that could be repaired by collapsing edges up to 2 nm long.
pub fn split_linked_polygon(points: &[BoardPoint]) -> Option<(Vec<Vec<BoardPoint>>, bool)> {
    let mut loops = unlink_contours(points)?;
    let (regions, repaired) = match outline_regions(loops.clone()) {
        Ok(regions) => (regions, false),
        Err(_) => {
            for ring in &mut loops {
                collapse_quantized_edges(ring, 2);
            }
            (outline_regions(loops).ok()?, true)
        }
    };
    let mut polygons = Vec::new();
    for region in regions {
        if region.holes.is_empty() {
            polygons.push(region.outer);
        } else {
            polygons.extend(preview::split_region(&region)?);
        }
    }
    (!polygons.is_empty()).then_some((polygons, repaired))
}

/// Maximum short edge collapsed before comparing cached fill with a native pour.
pub const CACHED_FILL_SHORT_EDGE_NM: i64 = 10;

/// Construct reference copper by removing literal retraced edges. Normalize tiny edges
/// before using the planar Boolean kernel, which can refuse these valid contours.
pub fn cached_polygon_region(points: Vec<BoardPoint>) -> Result<(crate::planar::Regions, bool)> {
    let paths =
        unlink_contours(&points).unwrap_or_else(|| vec![points]).into_iter().map(|points| OutlinePath { points, closed: true }).collect::<Vec<_>>();
    let mut loops = closed_loops(&paths)?;
    let mut changed = false;
    for ring in &mut loops {
        let len = ring.len();
        collapse_quantized_edges(ring, CACHED_FILL_SHORT_EDGE_NM);
        changed |= len != ring.len();
    }
    let region = crate::planar::Regions::from_outline(outline_regions(loops)?)?;
    Ok((region, changed))
}

/// Remove the traversals of each bridge when the remaining edges form ordinary closed loops.
fn unlink_contours(points: &[BoardPoint]) -> Option<Vec<Vec<BoardPoint>>> {
    if !(3..=MAX_OUTLINE_POINTS).contains(&points.len()) || points.iter().any(|&p| !bounded(p)) {
        return None;
    }
    let mut edges = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut linked = false;
    for (a, b) in segments(points) {
        if a == b || !seen.insert((a, b)) {
            return None;
        }
        if edges.remove(&(b, a)) {
            linked = true;
        } else {
            edges.insert((a, b));
        }
    }
    if !linked {
        return None;
    }
    let mut next = BTreeMap::new();
    for (a, b) in edges {
        if next.insert(a, b).is_some() {
            return None;
        }
    }
    let mut loops = Vec::new();
    while let Some((start, mut end)) = next.pop_first() {
        let mut polygon = vec![start];
        while end != start {
            polygon.push(end);
            end = next.remove(&end)?;
        }
        loops.push(polygon);
    }
    Some(loops)
}

/// Prefer the first retained endpoint of a short edge when rebuilding a quantized contour.
fn collapse_quantized_edges(ring: &mut Vec<BoardPoint>, limit_nm: i64) {
    let close = |BoardPoint([ax, ay]), BoardPoint([bx, by])| {
        ax.abs_diff(bx) <= limit_nm as u64 && ay.abs_diff(by) <= limit_nm as u64 && (ax - bx).pow(2) + (ay - by).pow(2) <= limit_nm.pow(2)
    };
    ring.dedup_by(|next, previous| close(*next, *previous));
    if ring.len() > 1 && close(ring[0], ring[ring.len() - 1]) {
        ring.pop();
    }
}

/// Share contour nesting and drill validation between display and solid construction.
fn inputs(paths: &[OutlinePath], drills: &[RoundDrill], thickness_nm: i64) -> Result<(Vec<Region>, BTreeSet<RoundDrill>)> {
    check_thickness(thickness_nm)?;
    let loops = closed_loops(paths)?;
    let regions = outline_regions(loops)?;
    Ok((regions, checked_drills(drills)?))
}

/// Refuse a substrate thickness that is not positive or lies outside the geometry range.
fn check_thickness(thickness_nm: i64) -> Result<()> {
    if !(1..=MAX_LENGTH_NM).contains(&thickness_nm) {
        return Err(invalid("substrate thickness must be positive and within the geometry range"));
    }
    Ok(())
}

/// Collect each distinct round drill once, refusing one that is not positive or does not lie
/// within the geometry range.
fn checked_drills(drills: &[RoundDrill]) -> Result<BTreeSet<RoundDrill>> {
    let mut unique = BTreeSet::new();
    for &drill in drills {
        let [x, y] = drill.center.0;
        if !(1..=MAX_LENGTH_NM).contains(&drill.diameter_nm)
            || !bounded(drill.center)
            || i128::from(x.abs().max(y.abs())) * 2 + i128::from(drill.diameter_nm) > i128::from(MAX_LENGTH_NM) * 2
        {
            return Err(invalid("through drill must be positive and lie within the geometry range"));
        }
        unique.insert(drill);
    }
    Ok(unique)
}

/// Tessellate a substrate body using the same kernel family that constructed it. The tolerance
/// is chord error in nanometres, not a change to the body. A tolerance finer than a millionth of
/// the body's largest extent (100 nm on a 100 mm board) is refused, since the kernel would
/// silently coarsen it. Refused faces return an error instead
/// of a partial mesh; this function never writes a file or consumes the body.
pub fn tessellate(body: &Body, chord_nm: i64) -> Result<BoardMesh> {
    if !(1..=MAX_LENGTH_NM).contains(&chord_nm) {
        return Err(invalid("mesh chord tolerance must be positive and within the geometry range"));
    }
    kernel::substrate_mesh(&body.solid, chord_nm)
}

/// Display mesh with opaque STEP surface colors. Unstyled faces use the viewer default.
pub struct ColoredMesh {
    /// Triangle indices and positions in nanometres.
    pub mesh: BoardMesh,
    /// One optional RGBA per triangle, empty for entirely unstyled geometry.
    pub colors: Vec<Option<[u8; 4]>>,
}

/// Tessellate an imported model while retaining direct STEP body and face colors.
///
/// # Errors
/// Returns the same tolerance and meshing errors as [`tessellate`].
pub fn tessellate_colored(body: &Body, chord_nm: i64) -> Result<ColoredMesh> {
    if !(1..=MAX_LENGTH_NM).contains(&chord_nm) {
        return Err(invalid("mesh chord tolerance must be positive and within the geometry range"));
    }
    kernel::colored_mesh(&body.solid, chord_nm)
}

/// One piece of board material: its exterior and the cutouts inside it, as simple contours
/// without a repeated endpoint.
#[derive(Clone, Debug)]
#[cfg_attr(all(target_arch = "wasm32", not(feature = "wasm-kernel")), allow(dead_code))]
pub struct Region {
    pub outer: Vec<BoardPoint>,
    pub holes: Vec<Vec<BoardPoint>>,
}

/// Match the authored Board Outline's existing total vertex limit; keep the exact pair checks bounded.
pub const MAX_OUTLINE_POINTS: usize = 4096;

/// Turn paths into degree-two cycles in board coordinates, without snapping or reversing the
/// authored document. Consuming each path at most once also bounds malformed input.
fn closed_loops(paths: &[OutlinePath]) -> Result<Vec<Vec<BoardPoint>>> {
    if paths.is_empty() {
        return Err(invalid("draw a closed Board Outline before building the substrate"));
    }
    let mut total = 0_usize;
    let mut loops = Vec::new();
    let mut ends = BTreeMap::<_, Vec<usize>>::new();
    for (index, path) in paths.iter().enumerate() {
        let points = &path.points;
        total = total.saturating_add(points.len());
        if total > MAX_OUTLINE_POINTS
            || points.len() < if path.closed { 3 } else { 2 }
            || points.iter().any(|&p| !bounded(p))
            || points.windows(2).any(|pair| pair[0] == pair[1])
        {
            return Err(invalid("outline paths need bounded, distinct vertices within the board drawing limit"));
        }
        let first = points[0];
        let last = points[points.len() - 1];
        if path.closed {
            if first == last {
                return Err(invalid("a closed drawing must not repeat its first vertex"));
            }
            loops.push(points.clone());
        } else if first == last {
            loops.push(points[..points.len() - 1].to_vec());
        } else {
            ends.entry(first).or_default().push(index);
            ends.entry(last).or_default().push(index);
        }
    }
    if ends.values().any(|indices| indices.len() != 2) {
        return Err(invalid("Board Outline endpoints must form closed, unbranched contours"));
    }
    let mut used = vec![false; paths.len()];
    for (index, path) in paths.iter().enumerate() {
        if path.closed || path.points.first() == path.points.last() || used[index] {
            continue;
        }
        used[index] = true;
        let mut points = path.points.clone();
        let first = points[0];
        while let Some(&end) = points.last() {
            if end == first {
                points.pop();
                break;
            }
            let next = ends.get(&end).and_then(|indices| indices.iter().copied().find(|&i| !used[i]));
            let next = next.ok_or_else(|| invalid("Board Outline is not a closed contour"))?;
            used[next] = true;
            let part = &paths[next].points;
            if part.first() == Some(&end) {
                points.extend(part.iter().skip(1));
            } else {
                points.extend(part.iter().rev().skip(1));
            }
        }
        loops.push(points);
    }
    Ok(loops)
}

/// Contours cannot touch or cross (including themselves). Once that is proved, a contour's
/// first vertex determines its nesting. Attach each odd-depth loop to its immediate parent.
fn outline_regions(loops: Vec<Vec<BoardPoint>>) -> Result<Vec<Region>> {
    let mut edges = Vec::new();
    for (owner, points) in loops.iter().enumerate() {
        if points.len() < 3 {
            return Err(invalid("an outline contour needs at least three vertices"));
        }
        for (i, (a, b)) in segments(points).enumerate() {
            let c = points[(i + 2) % points.len()];
            if turn(a, b, c) == 0 && (between(a, b, c) || between(b, c, a)) {
                return Err(invalid("an outline contour doubles back along an edge"));
            }
            edges.push((owner, i, a, b));
        }
    }
    for (index, &(owner, i, a, b)) in edges.iter().enumerate() {
        for &(other, j, c, d) in &edges[index + 1..] {
            if owner == other && (j == i + 1 || (i == 0 && j + 1 == loops[owner].len())) {
                continue;
            }
            if intersects(a, b, c, d) {
                return Err(invalid("Board Outline contours cross or touch"));
            }
        }
    }
    let parents: Vec<Vec<usize>> = loops
        .iter()
        .enumerate()
        .map(|(i, points)| loops.iter().enumerate().filter(|&(j, ring)| i != j && contains(ring, points[0])).map(|(j, _)| j).collect())
        .collect();
    let mut regions = BTreeMap::new();
    for (i, points) in loops.into_iter().enumerate() {
        let nesting = &parents[i];
        if nesting.len().is_multiple_of(2) {
            regions.entry(i).or_insert_with(|| Region { outer: Vec::new(), holes: Vec::new() }).outer = points;
        } else if let Some(parent) = nesting.iter().max_by_key(|&&j| parents[j].len()) {
            regions.entry(*parent).or_insert_with(|| Region { outer: Vec::new(), holes: Vec::new() }).holes.push(points);
        }
    }
    Ok(regions.into_values().collect())
}

/// Traverse all sides, including the closing edge, without duplicating vertices.
fn segments(points: &[BoardPoint]) -> impl Iterator<Item = (BoardPoint, BoardPoint)> + '_ {
    points.iter().copied().zip(points.iter().copied().cycle().skip(1))
}

/// Exact orientation on bounded integer board coordinates, including near-collinear segments.
fn turn(BoardPoint([ax, ay]): BoardPoint, BoardPoint([bx, by]): BoardPoint, BoardPoint([cx, cy]): BoardPoint) -> i128 {
    i128::from(bx - ax) * i128::from(cy - ay) - i128::from(by - ay) * i128::from(cx - ax)
}

/// Whether p lies in the closed box of a segment; callers establish collinearity when required.
fn between(BoardPoint(a): BoardPoint, BoardPoint(b): BoardPoint, BoardPoint(p): BoardPoint) -> bool {
    (0..2).all(|axis| (a[axis].min(b[axis])..=a[axis].max(b[axis])).contains(&p[axis]))
}

/// Count touching and crossing, with a cheap box rejection before exact orientations.
fn intersects(a: BoardPoint, b: BoardPoint, c: BoardPoint, d: BoardPoint) -> bool {
    if (0..2).any(|i| a.0[i].min(b.0[i]) > c.0[i].max(d.0[i]) || c.0[i].min(d.0[i]) > a.0[i].max(b.0[i])) {
        return false;
    }
    let (ab_c, ab_d, cd_a, cd_b) = (turn(a, b, c), turn(a, b, d), turn(c, d, a), turn(c, d, b));
    (ab_c == 0 && between(a, b, c))
        || (ab_d == 0 && between(a, b, d))
        || (cd_a == 0 && between(c, d, a))
        || (cd_b == 0 && between(c, d, b))
        || (ab_c.signum() * ab_d.signum() < 0 && cd_a.signum() * cd_b.signum() < 0)
}

/// Half-open horizontal ray parity; boundary points are excluded by the preceding intersection check.
fn contains(points: &[BoardPoint], p: BoardPoint) -> bool {
    segments(points).fold(false, |inside, (a, b)| {
        let (ay, by, py) = (a.0[1], b.0[1], p.0[1]);
        inside ^ ((ay > py) != (by > py) && ((turn(a, b, p) > 0) == (by > ay)))
    })
}

/// Check each coordinate independently, including both endpoints of the allowed range.
fn bounded(BoardPoint(p): BoardPoint) -> bool {
    p.into_iter().all(|v| (-MAX_LENGTH_NM..=MAX_LENGTH_NM).contains(&v))
}

fn invalid(message: &str) -> GeometryError {
    GeometryError::new(ErrorCode::InvalidParams, message)
}
