//! Picking placed parts in the 3D view and the boxes that highlight and frame them.
//!
//! Everything here is in the scene frame the view draws: board/1 millimetres (Y up) around the
//! centre of the substrate's box. A part is picked by its bodies; a part that shows no body (no
//! model, a model that could not be read, or the Components filter off) is picked by its visible
//! copper pad lands on the displayed frame (respecting pad visibility filters, visible copper
//! layers, per-layer padstack overrides and drill/slot openings). The board hides what is behind
//! it: a hit beyond the point where the ray enters the substrate's box is discarded. The box
//! ignores outline cut-outs, so a part seen through a cut-out is not picked.
use super::components::Bodies;
use pcbcraft_chrome::render_workspace::Visibility;
use pcbcraft_engine::{
    board::{
        definition::CopperBinding,
        post_machining::ResolvedRecess,
        slot::ResolvedPlatedSlot,
        view::{BoardView, CopperLayers, PadLand},
    },
    schematic::Point,
};
use solidcore_record::Vec3;
use solidcraft_viewport::vec::{Bounds, Vec3Ops};
use std::collections::BTreeSet;

/// Directions and determinants smaller than this have no usable intersection.
const TINY: f64 = 1e-12;

/// A hit this far (mm) past the substrate's entry still counts, so a land drawn on the face the
/// ray enters is not hidden by the board it lies on.
const FACE_TOLERANCE: f64 = 1e-3;

/// The number in a canonical footprint ID, `footprint-{id}`.
pub(super) fn footprint_number(id: &str) -> Option<u64> {
    id.strip_prefix("footprint-")?.parse().ok()
}

/// The canonical footprint ID of a placement number.
pub(super) fn footprint_id(number: u64) -> String {
    format!("footprint-{number}")
}

/// Where a ray from `origin` along `direction` enters and leaves `bounds`, as distances along
/// the ray, the entry clamped to the origin. `None` when the ray misses the box, the box lies
/// behind the origin or the box is empty.
pub(super) fn ray_box(origin: Vec3, direction: Vec3, bounds: &Bounds) -> Option<(f64, f64)> {
    if bounds.is_empty() {
        return None;
    }
    let (mut near, mut far) = (f64::NEG_INFINITY, f64::INFINITY);
    for (o, d, low, high) in [
        (origin.x, direction.x, bounds.min.x, bounds.max.x),
        (origin.y, direction.y, bounds.min.y, bounds.max.y),
        (origin.z, direction.z, bounds.min.z, bounds.max.z),
    ] {
        if d.abs() < TINY {
            if o < low || o > high {
                return None;
            }
            continue;
        }
        let (a, b) = ((low - o) / d, (high - o) / d);
        near = near.max(a.min(b));
        far = far.min(a.max(b));
    }
    (near <= far && far >= 0.0).then_some((near.max(0.0), far))
}

/// How far along the ray from `origin` along `direction` it meets the triangle, from either
/// side; `None` for a miss, a degenerate triangle or a hit at or behind the origin.
pub(super) fn ray_triangle(origin: Vec3, direction: Vec3, [a, b, c]: [Vec3; 3]) -> Option<f64> {
    let (ab, ac) = (b - a, c - a);
    let p = direction.cross(ac);
    let determinant = ab.dot(p);
    if determinant.abs() < TINY || !determinant.is_finite() {
        return None;
    }
    let inverse = 1.0 / determinant;
    let s = origin - a;
    let u = s.dot(p) * inverse;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(ab);
    let v = direction.dot(q) * inverse;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let distance = ac.dot(q) * inverse;
    (distance > TINY).then_some(distance)
}

/// One pad land of a footprint on one board face, in the scene frame.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct PadFace {
    pub(super) footprint: u64,
    net: Option<usize>,
    pub(super) corners: [Vec3; 4],
    shape: PadFaceShape,
}

#[derive(Clone, Debug, PartialEq)]
struct PadFaceLand {
    center: Vec3,
    land: PadLand,
    depth_nm: i64,
    thickness_nm: i64,
}

/// Board-wide cutters belong to the displayed snapshot, not the footprint being picked.
/// Build them on the preview worker; highlight paints only need the land bounds.
#[derive(Default)]
pub(super) struct Openings {
    drills: BTreeSet<([i64; 2], i64)>,
    max_drill: i64,
    slots: Vec<ResolvedPlatedSlot>,
    recesses: Vec<ResolvedRecess>,
}

impl Openings {
    pub(super) fn new(board: BoardView<'_>) -> Self {
        let footprints: Vec<_> = board.footprints().collect();
        let drills = super::copper::round_drills(board, &footprints);
        let max_drill = drills.iter().map(|(_, diameter)| *diameter).max().unwrap_or_default();
        let slots = footprints
            .iter()
            .flat_map(|footprint| footprint.pads.iter().filter_map(|pad| pad.plated_slot).chain(footprint.mechanical_slots.iter().copied()))
            .collect();
        Self { drills, max_drill, slots, recesses: board.machined_recesses().collect() }
    }

    fn contains(&self, point: Point, depth_nm: i64, thickness_nm: i64) -> bool {
        let [x, y] = pcbcraft_board_solid::board1_xy(point).map(|v| v as f64);
        let inside = |[cx, cy]: [i64; 2], diameter: i64| {
            let (dx, dy) = (x - cx as f64, y - cy as f64);
            let radius = diameter as f64 * 0.5;
            dx * dx + dy * dy < radius * radius
        };
        // A secondary tool only widens its through pilot, and only at the depths it reaches.
        super::copper::nearby_drills(&self.drills, [x, y, x, y], self.max_drill).any(|&(at, diameter)| inside(at, diameter))
            || self.slots.iter().any(|&slot| in_slot(slot, point))
            || self.recesses.iter().any(|recess| {
                recess
                    .diameter_at_depth(depth_nm, thickness_nm)
                    .is_some_and(|diameter| inside(pcbcraft_board_solid::board1_xy(recess.center), diameter))
            })
    }
}

#[derive(Clone, Debug, PartialEq)]
enum PadFaceShape {
    /// Planar quad defined directly by `corners` (used by geometry unit tests).
    #[cfg(test)]
    Quad,
    /// Resolved copper land with board-to-scene centring and any through-hole opening excluded.
    Land(Box<PadFaceLand>),
}

/// Whether `point` lies strictly inside a plated through-slot opening.
fn in_slot(slot: ResolvedPlatedSlot, point: Point) -> bool {
    let [a, b] = slot.cap_centres();
    let (ax, ay) = (a.x_nm as f64, a.y_nm as f64);
    let (bx, by) = (b.x_nm as f64, b.y_nm as f64);
    let (px, py) = (point.x_nm as f64, point.y_nm as f64);
    let (abx, aby) = (bx - ax, by - ay);
    let len2 = abx * abx + aby * aby;
    let t = if len2 > 0.0 { (((px - ax) * abx + (py - ay) * aby) / len2).clamp(0.0, 1.0) } else { 0.0 };
    let (dx, dy) = (px - (ax + abx * t), py - (ay + aby * t));
    let radius = slot.width_nm() as f64 * 0.5;
    dx * dx + dy * dy < radius * radius
}

impl PadFace {
    /// Where the ray meets the land's copper on its face. First tests the bounding quad
    /// `corners` (which may come in any order: the four triangles through three of the corners
    /// cover their convex hull), then verifies the hit lies on the resolved land contour and
    /// outside board-wide drills, slots and recesses at this layer.
    fn hit(&self, origin: Vec3, direction: Vec3, openings: &Openings) -> Option<f64> {
        let [a, b, c, d] = self.corners;
        let distance = [[a, b, c], [a, b, d], [a, c, d], [b, c, d]]
            .into_iter()
            .filter_map(|triangle| ray_triangle(origin, direction, triangle))
            .min_by(f64::total_cmp)?;
        match &self.shape {
            #[cfg(test)]
            PadFaceShape::Quad => Some(distance),
            PadFaceShape::Land(face) => {
                let PadFaceLand { center, land, depth_nm, thickness_nm } = face.as_ref();
                let hit = origin + direction * distance;
                let point = Point { x_nm: ((hit.x + center.x) * 1e6).round() as i64, y_nm: (-(hit.y + center.y) * 1e6).round() as i64 };
                (land.contains_point(point) && !openings.contains(point, *depth_nm, *thickness_nm)).then_some(distance)
            }
        }
    }
}

#[cfg(test)]
std::thread_local! {
    pub(super) static PAD_FACE_FOOTPRINTS_RESOLVED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The pass that painted the frame, not the user's ray-tracing preference.
#[derive(Clone, Copy, Debug, Default)]
pub(super) enum CopperPass {
    #[default]
    Raster,
    Traced,
}

/// The visible copper pad lands of the canonical footprints in `ids`, resolved per copper layer
/// with the same visibility filters, copper-layer bitmask and padstack overrides as the 3D
/// copper renderer. `stock` is the substrate's box in board/1 millimetres before centring: its
/// top is the front face and its bottom the back face. Only `ids` are resolved from `board`; an
/// empty set or hidden pad filters do no geometry work.
pub(super) fn pad_faces(
    board: BoardView<'_>,
    stock: &Bounds,
    pass: CopperPass,
    visible_layers: u128,
    visibility: Visibility,
    inspection: &super::inspection::Inspection,
    ids: &BTreeSet<String>,
) -> Vec<PadFace> {
    if stock.is_empty() || ids.is_empty() || (!visibility.smd && !visibility.through_hole) {
        return Vec::new();
    }
    let stack = super::copper::layers(board);
    let thickness_nm = ((stock.max.z - stock.min.z) / super::copper::MM_PER_NM).round() as i64;
    let offset = match pass {
        CopperPass::Raster => super::copper::RASTER_OFFSET_MM,
        CopperPass::Traced => super::copper::RAYTRACE_OFFSET_MM,
    };
    let visible = super::copper::visible_faces(board, &stack, thickness_nm, offset, visible_layers);
    if !stack.is_empty() && visible.is_empty() {
        return Vec::new();
    }
    let center = stock.center();
    let (front, back) = (stock.max.z - center.z + offset, stock.min.z - center.z - offset);
    let mut faces = Vec::new();
    let push_face = |faces: &mut Vec<PadFace>, footprint: u64, net: Option<usize>, z: f64, land: PadLand| {
        let depth_nm = (((stock.max.z - center.z - z) / super::copper::MM_PER_NM).round() as i64).clamp(0, thickness_nm);
        let corners = land.bounds_points().map(|p| Vec3::new(p.x_nm as f64 * 1e-6 - center.x, -(p.y_nm as f64) * 1e-6 - center.y, z));
        let shape = PadFaceShape::Land(Box::new(PadFaceLand { center, land, depth_nm, thickness_nm }));
        faces.push(PadFace { footprint, net, corners, shape });
    };
    for footprint in board.footprints_for_ids(ids) {
        #[cfg(test)]
        PAD_FACE_FOOTPRINTS_RESOLVED.with(|count| count.set(count.get() + 1));
        let Some(number) = footprint_number(&footprint.id) else { continue };
        for pad in &footprint.pads {
            let shown = if pad.through_hole { visibility.through_hole } else { visibility.smd };
            if !shown {
                continue;
            }
            // Pad identities are carried by the tag itself, including during net isolation.
            let painted = |layer| inspection.color(super::inspection::Tag::pad(pad), layer, [255; 4], None)[3] != 0;
            match &pad.copper_layers {
                Some(CopperLayers::Resolved { layers, .. }) => {
                    for &layer_id in layers {
                        let Some(&face) = visible.get(&layer_id) else { continue };
                        if !painted(Some(layer_id)) {
                            continue;
                        }
                        let Some(land) = pad.copper_land_on(layer_id) else { continue };
                        let z = stock.max.z + face.z - center.z;
                        push_face(&mut faces, number, pad.net_membership, z, land);
                    }
                }
                Some(CopperLayers::Unconfigured { binding }) if stack.is_empty() && painted(None) => {
                    let Some(land) = pad.default_copper_land() else { continue };
                    match binding {
                        CopperBinding::AllCopper => {
                            push_face(&mut faces, number, pad.net_membership, front, land.clone());
                            push_face(&mut faces, number, pad.net_membership, back, land);
                        }
                        CopperBinding::ComponentSide => {
                            let z = if footprint.bottom { back } else { front };
                            push_face(&mut faces, number, pad.net_membership, z, land);
                        }
                    }
                }
                _ => continue,
            }
        }
    }
    faces
}

/// The footprint a ray from `origin` along the unit `direction` picks: the nearest body, or land
/// of a part without a body, that the board does not hide. `substrate` is the board's box in
/// the scene frame, or `None` while the substrate is hidden and hides nothing.
#[cfg(test)]
pub(super) fn pick(
    origin: Vec3,
    direction: Vec3,
    bodies: Option<&Bodies>,
    pads: &[PadFace],
    substrate: Option<&Bounds>,
    openings: &Openings,
) -> Option<u64> {
    nearest(origin, direction, bodies, pads, substrate, openings).map(|hit| hit.0)
}

/// Return the nearest visible placement and the exact land's membership when the
/// ray hits copper. A nearer body or unconnected pad blocks a net behind it.
pub(super) fn nearest(
    origin: Vec3,
    direction: Vec3,
    bodies: Option<&Bodies>,
    pads: &[PadFace],
    substrate: Option<&Bounds>,
    openings: &Openings,
) -> Option<(u64, Option<usize>)> {
    let mut best = bodies.and_then(|bodies| bodies.pick(origin, direction)).map(|(id, distance)| ((id, None), distance));
    for pad in pads {
        if let Some(distance) = pad.hit(origin, direction, openings)
            && best.is_none_or(|(_, nearest)| distance < nearest)
        {
            best = Some(((pad.footprint, pad.net), distance));
        }
    }
    let entry = substrate.and_then(|bounds| ray_box(origin, direction, bounds)).map(|(near, _)| near);
    best.filter(|&(_, distance)| entry.is_none_or(|entry| distance <= entry + FACE_TOLERANCE)).map(|(footprint, _)| footprint)
}

/// The box around each footprint of `footprints` as the view shows it: around its bodies, or
/// around its lands when it shows none. Footprints with neither are left out.
pub(super) fn footprint_boxes(bodies: Option<&Bodies>, pads: &[PadFace], footprints: &BTreeSet<u64>) -> Vec<Bounds> {
    footprints
        .iter()
        .filter_map(|&footprint| {
            let mut bounds = bodies.map_or(Bounds::EMPTY, |bodies| bodies.footprint_bounds(footprint));
            if bounds.is_empty() {
                for pad in pads.iter().filter(|pad| pad.footprint == footprint) {
                    pad.corners.into_iter().for_each(|corner| bounds.add(corner));
                }
            }
            (!bounds.is_empty()).then_some(bounds)
        })
        .collect()
}

/// The union of boxes; empty when there are none.
pub(super) fn union(boxes: &[Bounds]) -> Bounds {
    let mut all = Bounds::EMPTY;
    for bounds in boxes {
        all.add(bounds.min);
        all.add(bounds.max);
    }
    all
}

/// The selection a click leaves, following the PCB canvas: a plain click selects the part
/// under the pointer only, or clears the selection over empty space; Shift, Ctrl or Command
/// adds the part, and Ctrl or Command on a selected part removes it. `None` when the click
/// changes nothing: an extending click over empty space.
pub(super) fn clicked_selection(current: &BTreeSet<String>, hit: Option<u64>, modifiers: egui::Modifiers) -> Option<BTreeSet<String>> {
    let extend = modifiers.shift || modifiers.ctrl || modifiers.command;
    let Some(hit) = hit.map(footprint_id) else {
        return (!extend).then(BTreeSet::new);
    };
    if !extend {
        return Some(BTreeSet::from([hit]));
    }
    let mut selection = current.clone();
    if !(modifiers.ctrl || modifiers.command) || !selection.remove(&hit) {
        selection.insert(hit);
    }
    Some(selection)
}

/// The convex outline of points on screen, in order around it, for painting the outline of a
/// projected box. Points that do not span an area give no outline.
pub(super) fn hull(mut points: Vec<egui::Pos2>) -> Vec<egui::Pos2> {
    points.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    points.dedup();
    if points.len() < 3 {
        return Vec::new();
    }
    let turn = |o: egui::Pos2, a: egui::Pos2, b: egui::Pos2| (a.x - o.x) * (b.y - o.y) - (a.y - o.y) * (b.x - o.x);
    let mut hull: Vec<egui::Pos2> = Vec::with_capacity(points.len() * 2);
    for pass in [points.clone(), points.into_iter().rev().collect()] {
        let start = hull.len();
        for point in pass {
            while hull.len() >= start + 2 && turn(hull[hull.len() - 2], hull[hull.len() - 1], point) <= 0.0 {
                hull.pop();
            }
            hull.push(point);
        }
        hull.pop();
    }
    if hull.len() < 3 { Vec::new() } else { hull }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pad_openings_follow_the_countersink_at_the_hit_depth() {
        use pcbcraft_engine::board::{post_machining::Operation, user_artwork::LocalSide};
        let recess = ResolvedRecess {
            center: Point { x_nm: 0, y_nm: 0 },
            pilot_nm: 800_000,
            from_bottom: true,
            operation: Operation::Countersink { side: LocalSide::Mounting, diameter_nm: 1_600_000, angle_mdeg: 90_000 },
        };
        let openings = Openings { recesses: vec![recess], ..Default::default() };
        let point = Point { x_nm: 700_000, y_nm: 0 };
        assert!(!openings.contains(point, 0, 1_600_000));
        assert!(!openings.contains(point, 1_400_000, 1_600_000));
        assert!(openings.contains(point, 1_600_000, 1_600_000));
    }

    #[test]
    fn rays_meet_boxes_and_both_faces_of_triangles() {
        let unit = Bounds { min: Vec3::new(-1., -1., -1.), max: Vec3::new(1., 1., 1.) };
        assert_eq!(ray_box(Vec3::new(0., 0., 10.), -Vec3::Z, &unit), Some((9., 11.)));
        assert_eq!(ray_box(Vec3::ZERO, Vec3::Z, &unit), Some((0., 1.)));
        assert_eq!(ray_box(Vec3::new(2., 0., 10.), -Vec3::Z, &unit), None);
        assert_eq!(ray_box(Vec3::new(0., 0., 10.), Vec3::Z, &unit), None, "behind the origin");
        assert_eq!(ray_box(Vec3::ZERO, Vec3::Z, &Bounds::EMPTY), None);

        let triangle = [Vec3::new(0., 0., 1.), Vec3::new(2., 0., 1.), Vec3::new(0., 2., 1.)];
        let reversed = [triangle[0], triangle[2], triangle[1]];
        let down = |x, y| ray_triangle(Vec3::new(x, y, 5.), -Vec3::Z, triangle);
        assert_eq!(down(0.5, 0.5), Some(4.));
        assert_eq!(ray_triangle(Vec3::new(0.5, 0.5, 5.), -Vec3::Z, reversed), Some(4.));
        assert_eq!(ray_triangle(Vec3::new(0.5, 0.5, -5.), Vec3::Z, triangle), Some(6.));
        assert_eq!(down(1.5, 1.5), None);
        assert_eq!(ray_triangle(Vec3::new(0.5, 0.5, 5.), Vec3::Z, triangle), None, "behind the origin");
        assert_eq!(ray_triangle(Vec3::new(0.5, 0.5, 1.), Vec3::X, triangle), None, "parallel");
    }

    #[test]
    fn lands_pick_in_any_corner_order_and_the_board_hides_the_far_face() {
        let square = |footprint, z| PadFace {
            footprint,
            net: Some(42),
            corners: [Vec3::new(-1., -1., z), Vec3::new(1., 1., z), Vec3::new(1., -1., z), Vec3::new(-1., 1., z)],
            shape: PadFaceShape::Quad,
        };
        let board = Bounds { min: Vec3::new(-5., -5., -0.8), max: Vec3::new(5., 5., 0.8) };
        let (top, bottom) = (square(1, 0.8), square(2, -0.8));
        let from_above = (Vec3::new(0.5, -0.5, 50.), -Vec3::Z);
        let from_below = (Vec3::new(0.5, -0.5, -50.), Vec3::Z);
        let mut floating = top.clone();
        floating.net = None;
        let probe = |pads: &[PadFace]| nearest(from_above.0, from_above.1, None, pads, Some(&board), &Openings::default());
        assert_eq!(probe(std::slice::from_ref(&top)), Some((1, Some(42))));
        assert_eq!(probe(std::slice::from_ref(&bottom)), None);
        assert_eq!(probe(&[bottom.clone(), floating]), Some((1, None)));
        let pick = |origin, direction, bodies: Option<&Bodies>, pads: &[PadFace], substrate: Option<&Bounds>| {
            pick(origin, direction, bodies, pads, substrate, &Openings::default())
        };
        assert_eq!(pick(from_above.0, from_above.1, None, &[top.clone(), bottom.clone()], Some(&board)), Some(1));
        assert_eq!(pick(from_below.0, from_below.1, None, &[top.clone(), bottom.clone()], Some(&board)), Some(2));
        assert_eq!(pick(from_above.0, from_above.1, None, std::slice::from_ref(&bottom), Some(&board)), None, "the board hides the back face");
        assert_eq!(pick(from_above.0, from_above.1, None, std::slice::from_ref(&bottom), None), Some(2), "a hidden substrate hides nothing");
        assert_eq!(pick(Vec3::new(3., 3., 50.), -Vec3::Z, None, &[top, bottom], Some(&board)), None);
    }

    #[test]
    fn clicks_replace_extend_and_toggle_like_the_pcb_canvas() {
        let ids = |numbers: &[u64]| numbers.iter().map(|&n| footprint_id(n)).collect::<BTreeSet<_>>();
        let current = ids(&[1, 2]);
        let none = egui::Modifiers::NONE;
        assert_eq!(clicked_selection(&current, Some(3), none), Some(ids(&[3])));
        assert_eq!(clicked_selection(&current, None, none), Some(BTreeSet::new()));
        assert_eq!(clicked_selection(&current, Some(3), egui::Modifiers::SHIFT), Some(ids(&[1, 2, 3])));
        assert_eq!(clicked_selection(&current, Some(2), egui::Modifiers::SHIFT), Some(ids(&[1, 2])));
        assert_eq!(clicked_selection(&current, Some(2), egui::Modifiers::COMMAND), Some(ids(&[1])));
        assert_eq!(clicked_selection(&current, Some(3), egui::Modifiers::CTRL), Some(ids(&[1, 2, 3])));
        assert_eq!(clicked_selection(&current, None, egui::Modifiers::SHIFT), None);
        assert_eq!(footprint_number("footprint-42"), Some(42));
        assert_eq!(footprint_number("component-42"), None);
    }

    #[test]
    fn the_hull_of_a_projected_box_drops_inner_points() {
        let p = egui::pos2;
        let outline = hull(vec![p(0., 0.), p(4., 0.), p(4., 4.), p(0., 4.), p(2., 2.), p(4., 0.), p(1., 3.)]);
        assert_eq!(outline.len(), 4);
        for corner in [p(0., 0.), p(4., 0.), p(4., 4.), p(0., 4.)] {
            assert!(outline.contains(&corner), "{outline:?}");
        }
        assert!(hull(vec![p(0., 0.), p(1., 1.), p(2., 2.)]).is_empty(), "collinear points have no outline");
        let boxes = [Bounds { min: Vec3::ZERO, max: Vec3::new(1., 1., 1.) }, Bounds { min: Vec3::new(-1., 2., 0.), max: Vec3::new(0., 3., 1.) }];
        assert_eq!(union(&boxes), Bounds { min: Vec3::new(-1., 0., 0.), max: Vec3::new(1., 3., 1.) });
        assert!(union(&[]).is_empty());
    }
}
