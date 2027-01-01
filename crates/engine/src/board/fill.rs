//! Source-owned copper fill derived from authored zones and existing physical copper contours.
//! Nothing in this module is encoded in a native project document.
use super::{
    clearance::{BoardGeometry, Object, ObjectKind},
    geometry::Contour,
    pad_process::Process,
    track::Copper,
    view::{BoardTarget, BoardView},
    zones::{Connection, PourKeepout, Zone},
};
use crate::schematic::Point;
use pcbcraft_geometry::{
    GeometryError,
    planar::{DisplayMesh, Edge, Operation, Regions},
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

pub(in crate::board) mod arcs;
mod batch;
mod bites;
mod cache;
mod connectivity;
pub(in crate::board) mod coverage;
mod cuts;
mod dead_ends;
mod hatch;
pub(crate) mod inspect;
mod necks;
pub(crate) mod reference;
mod templates;
pub mod worker;
pub(super) use cache::CheckerFill;
pub(crate) use cache::{Cache, CapturedZoneFill, Observation as FillObservation, SlotStamp};
pub use cache::{FillIdentity, FillJob};
pub use connectivity::{IslandConnectivity, IslandStatus};
use cuts::{Cuts, near};
pub use inspect::{ZoneMetrics, summarize_fill};
use templates::{Keepout, Memo, Thermal};

/// Subtract display openings with the same local grouping used by copper fill. Only
/// overlapping source envelopes need to share a Boolean, so dense independent holes
/// can stay separate. Returns a derived region without changing the board.
pub fn subtract_display_openings(stock: &Regions, openings: Vec<Regions>) -> Result<Regions, String> {
    Cuts::new(openings).subtract(stock.clone(), None)
}

/// Numerical reserve outside requested copper/edge clearances. The offset kernel's 0.1 nm
/// loop tolerance and derived floating coordinates never authorize rounding into an obstacle.
pub const CLEARANCE_RESERVE_NM: i64 = 2;
/// Recalculate current board copper without changing authored intent or document history.
pub const REFILL_ZONES: &str = "pcb.refill_zones";
/// Remove derived zone copper until an explicit pour, retaining all authored zone intent.
pub const UNFILL_ZONES: &str = "pcb.unfill_zones";
/// Inspect the current source's pending/ready/unavailable fill without scheduling work.
pub const INSPECT_FILL: &str = "pcb.inspect_zone_fill";
/// Spokes a thermal-relief pad needs to reach its zone's fill. With two, losing one
/// spoke does not isolate the pad. A pad reached by at least one but fewer spokes is still
/// joined by its copper, and is reported as a finding.
pub const MIN_THERMAL_SPOKES: usize = 2;

/// Typed fill diagnostics retain their meaning independently of human-readable messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ProblemKind {
    NetUnavailable,
    RemovedIslandPads,
    Unavailable,
    Clearance,
    BoardEdge,
    /// A thermal-relief pad reaches the fill with fewer than [`MIN_THERMAL_SPOKES`] spokes.
    ThermalSpokes,
    /// Retained fill that fabrication export cannot write as Gerber regions, such as edges
    /// closer than the §4.14.2 processing tolerance allows; located at the offending feature.
    Fabrication,
}

/// An explicit zone problem; unavailable copper is never an empty successful fill.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Problem {
    pub kind: ProblemKind,
    pub zone: Uuid,
    pub message: String,
    pub at: Point,
    pub items: Vec<String>,
    /// The measured value and its limit, for problems that have one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measure: Option<super::drc::waivers::Measure>,
}

/// One retained material island with exact geometry and display-only triangles.
#[derive(Clone, Debug)]
pub struct Island {
    pub region: Regions,
    pub mesh: DisplayMesh,
    pub contacts: Vec<usize>,
}

/// Why a zone policy removed an island from the fill.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemovalReason {
    /// Smaller than the zone's minimum island area.
    MinimumArea,
    /// Touches no pad, via or track of the zone's net, and the zone removes every such island
    /// or this one is smaller than its unconnected-island area limit.
    Unconnected,
    /// No part of the island is as wide as the zone's minimum width.
    MinimumWidth,
}

/// One island a zone policy removed, reported so the removal can be reviewed.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemovedIsland {
    pub reason: RemovalReason,
    pub area_nm2: f64,
    /// Minimum x, minimum y, maximum x and maximum y.
    pub bounds_nm: [f64; 4],
}

/// Completed fill of one authored zone on one of its copper layers; every island retains that
/// zone's UUID/net and this layer. A zone on several layers has one entry per layer, in the
/// zone's layer order, so `(id, layer)` identifies an entry.
#[derive(Clone, Debug)]
pub struct ZoneFill {
    pub id: Uuid,
    pub net: Uuid,
    pub layer: Uuid,
    pub islands: Vec<Island>,
    /// The number of removed islands, equal to the length of `removed`.
    pub dropped: usize,
    pub removed: Vec<RemovedIsland>,
    pub clearance_nm: i64,
    /// The board-edge clearance this copper was poured with, without the numerical reserve:
    /// the larger of the board rule and the zone net's class rule at that time.
    pub edge_clearance_nm: i64,
}

/// A modeled group in the completed fill graph. IDs are local to this result and give neither
/// stable identity nor proof of finished copper continuity or an electrical return path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IslandComponent {
    /// The canonical component also used by `Fill::copper` for pads, tracks, vias and arcs.
    Copper(usize),
    /// A graph component with no represented non-zone copper root. Several islands can share it.
    Floating(usize),
}

/// Keep the graph partition and its display classification together per zone. Geometry-only
/// consumers can collect components without needing to construct display data.
#[derive(Clone, Debug)]
struct ZonePartition {
    components: Vec<IslandComponent>,
    connectivity: Vec<IslandConnectivity>,
}

impl FromIterator<IslandComponent> for ZonePartition {
    fn from_iter<T: IntoIterator<Item = IslandComponent>>(iter: T) -> Self {
        Self { components: iter.into_iter().collect(), connectivity: Vec::new() }
    }
}

/// One complete derived result for one immutable board input. Snapshot authority lives in
/// the job/cache owner, so the result cannot keep a project/cache reference cycle alive.
#[derive(Clone, Debug)]
pub struct Fill {
    pub board: BoardTarget,
    pub zones: Vec<ZoneFill>,
    pub problems: Vec<Problem>,
    pub copper: Copper,
    pub(crate) members: Vec<Vec<usize>>,
    island_components: Vec<ZonePartition>,
}

impl Fill {
    /// Return the completed graph component at these positions in `zones` and `ZoneFill::islands`.
    /// Legacy graph consumers retain their native-only evidence. For both native and isolated
    /// fills, read the display partition via [`Self::island_connectivity`] instead.
    pub fn island_component(&self, zone: usize, island: usize) -> Option<IslandComponent> {
        self.island_components.get(zone)?.components.get(island).copied()
    }

    /// Read the modeled connectivity of a retained island without doing graph work.
    pub fn island_connectivity(&self, zone: usize, island: usize) -> Option<IslandConnectivity> {
        self.island_components.get(zone)?.connectivity.get(island).copied()
    }

    fn connectivity(&self) -> impl Iterator<Item = &[IslandConnectivity]> {
        self.island_components.iter().map(|zone| zone.connectivity.as_slice())
    }
}

/// Prepared raw physical objects retain their existing contour vocabulary and exact logical
/// membership. Primitive geometry is converted lazily once for each operation's required margin.
struct Obstacle {
    object: Object,
    net: Option<Uuid>,
    pad: bool,
    process: Process,
    through_hole: bool,
    classes: Vec<Uuid>,
    clearance_nm: i64,
}

/// Convert the existing physical core plus radius, without approximating pad shapes a second
/// time or rounding odd copper widths. All generation and contact checks call this adapter.
pub(super) fn region(contour: &Contour, margin: i64) -> Result<Regions, String> {
    if let Some(material) = contour.resolved_regions() {
        if material.is_empty() {
            return Err("Compound material could not be placed in the board coordinate range.".into());
        }
        return if margin == 0 { Ok(material.clone()) } else { material.offset_line_arc(margin).map_err(|e| e.to_string()) };
    }
    contour.planar_region(|p| [p.x_nm, p.y_nm], margin).map_err(|e| e.to_string())
}

/// Offset a board or pour outline that new copper is cut back from, with lines and arcs where
/// possible: the cut becomes part of the pour's own outline, and a free-form curve in it would
/// stop a later minimum-width pass or export. Where the kernel refuses the exact distance, the
/// cut is up to [`OPENING_RETRIES`] steps of [`OPENING_RETRY_STEP_NM`] farther away, never
/// nearer. Keeps the free-form outline when there is no line and arc form at all, so that the
/// pour itself still fills.
///
/// # Errors
/// Returns the kernel's message when it cannot offset the outline at all.
fn keep_away(outline: &Regions, distance_nm: i64) -> Result<Regions, String> {
    let farther = |step: i64| distance_nm + distance_nm.signum() * step * OPENING_RETRY_STEP_NM;
    (0..=OPENING_RETRIES)
        .find_map(|step| outline.offset_line_arc(farther(step)).ok())
        .map_or_else(|| outline.offset(distance_nm).map_err(|error| error.to_string()), Ok)
}

/// Test the actual copper boundary, including a circular track's authored end cap.
pub(super) fn intersects_copper(island: &Regions, contour: &Contour, margin: i64) -> Result<bool, String> {
    if let Some(arc) = contour.arc_geometry() {
        return arcs::intersects(island, arc, margin);
    }
    Ok(!clip(island, &region(contour, margin)?, Operation::Intersection)?.is_empty())
}

/// Use an anchor or compact contour where available. Resolved profiles require a material intersection and propagate geometry errors.
/// Routing uses the same predicate to find copper whose plane connection it must keep.
pub(super) fn island_contacts_copper(island: &Regions, object: &Object) -> Result<bool, String> {
    let contour = &object.contour;
    // A compact conductor's anchor is in copper. A resolved profile may have
    // its anchor in a void, so test the actual intersection for those profiles.
    if contour.arc_geometry().is_none()
        && contour.resolved_regions().is_none()
        && island.contains([object.at.x_nm, object.at.y_nm]).map_err(|e| e.to_string())? == Some(true)
    {
        return Ok(true);
    }
    if !island.may_intersect_box(contour.bounds()).map_err(|e| e.to_string())? {
        return Ok(false);
    }
    intersects_copper(island, contour, 0).map_err(|err| format!("contact with {}: {err}", object.name))
}

/// Whether `object`'s copper touches a retained island of zone `zone` on one of `layers` in
/// `fill`. A zone absent from the fill, filled only on other layers, or whose islands miss the
/// object, does not; geometry errors propagate.
pub(super) fn zone_contacts(fill: &Fill, zone: Uuid, layers: &[Uuid], object: &Object) -> Result<bool, String> {
    for island in fill.zones.iter().filter(|filled| filled.id == zone && layers.contains(&filled.layer)).flat_map(|filled| &filled.islands) {
        if island_contacts_copper(&island.region, object)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Clip without translating a kernel refusal into empty material.
pub(super) fn clip(a: &Regions, b: &Regions, operation: Operation) -> Result<Regions, String> {
    a.boolean(b, operation).map_err(|e| e.to_string())
}

/// Resolve raw intended memberships against current persistent terminals. An accepted net
/// containing missing or competing terminal identities stays unknown, rather than being
/// silently assigned the first name or UUID found on its copper island.
pub(super) fn persistent_memberships(view: BoardView<'_>) -> Result<BTreeMap<usize, Option<Uuid>>, String> {
    let project = view.project();
    let current = project.persistent_terminal_nets().map_err(|e| e.to_string())?;
    let mut membership = BTreeMap::<usize, Option<Uuid>>::new();
    if let Some(baseline) = &project.board.baseline {
        for ((component, pin), index) in baseline.terminal_net_index() {
            let id = current.get(&(component, pin.to_owned())).copied();
            membership
                .entry(index)
                .and_modify(|previous| {
                    if *previous != id {
                        *previous = None
                    }
                })
                .or_insert(id);
        }
    } else {
        let graph = project.electrical_connectivity();
        for ((component, pin), id) in &current {
            let Some(index) = project.component_terminal(*component, pin).and_then(|t| graph.net_index_for(t)) else { continue };
            membership
                .entry(index)
                .and_modify(|previous| {
                    if *previous != Some(*id) {
                        *previous = None
                    }
                })
                .or_insert(Some(*id));
        }
    }
    for (id, index) in project.board_intent_memberships().ids {
        membership
            .entry(index)
            .and_modify(|previous| {
                if *previous != Some(id) {
                    *previous = None;
                }
            })
            .or_insert(Some(id));
    }
    Ok(membership)
}

/// Pair each shared copper or mechanical contour with its fill net and effective clearance.
fn obstacles(view: BoardView<'_>, geometry: &BoardGeometry) -> Result<Vec<Obstacle>, String> {
    let membership = persistent_memberships(view)?;
    let effective = view.effective_rules();
    let default_clearance = effective.values.clearance_nm;
    let process = super::pad_process::projected(view, |process| {
        process.zone_connection.is_some()
            || process.thermal_gap_nm.is_some()
            || process.thermal_spoke_width_nm.is_some()
            || process.thermal_spoke_angle_mdeg.is_some()
    });
    let class_rules = super::class_rules::NetRules::new(view, effective).map_err(|e| e.to_string())?;
    Ok(geometry
        .items
        .iter()
        .cloned()
        .enumerate()
        .map(|(node, object)| {
            let intended_nets = geometry.fill_intended_nets(node);
            let net = match intended_nets {
                [index] => membership.get(index).copied().flatten(),
                _ => None,
            };
            let pad = object.kind == ObjectKind::Pad;
            let spacing_nets = geometry.spacing_memberships(node);
            let clearance_nm = class_rules.as_ref().map_or(default_clearance, |rules| rules.clearance(spacing_nets)).max(object.local_clearance_nm);
            let (process, through_hole) = process.get(&object.name).copied().unwrap_or_default();
            let classes = class_rules.as_ref().map_or_else(Vec::new, |rules| rules.classes(spacing_nets));
            Obstacle { object, net, pad, process, through_hole, classes, clearance_nm }
        })
        .collect())
}

/// Exact board geometry for inspection and mass calculations, keeping original circular arcs
/// without fill's chord approximation or sub-micron stock guard.
pub(super) fn board_region(view: BoardView<'_>) -> Result<Regions, String> {
    let board = view.outline_edges().exact_material()?;
    if board.is_empty() {
        return Err("Zone fill needs a closed Board Outline.".into());
    }
    Ok(board)
}

/// Resolve closed components and nested cutouts from an already-captured outline, returning the
/// flattened board material and the distance to keep from its edges beyond a clearance: the
/// maximum chord error plus the sub-micron stock guard (zero for straight outlines). The guard
/// is not applied to the returned material, so the caller erodes it once by the whole distance.
///
/// # Errors
/// Refuses missing closure, unresolved footprint cut-outs, or outlines exceeding the point budget.
fn board_from_outline(outline: &super::drc::Outline, clearance_nm: i64) -> Result<(Regions, i64), String> {
    let material = outline.flattened_material(clearance_nm)?;
    if material.board.is_empty() {
        return Err("Zone fill needs a closed Board Outline.".into());
    }
    Ok((material.board, material.chord_error_nm + material.guard_nm))
}

/// Resolve the same closed components and nested cutouts used by DRC and fabrication, with the
/// largest distance between the returned material's edges and the authored outline. Curved
/// edges, including those of cut-outs, are flattened to chords within that distance of the true
/// arcs (zero for a straight outline), so a clearance kept from the returned edges plus that
/// distance also holds from the authored curves. Missing closure makes fill unavailable; zone
/// outlines never substitute for it.
fn board_with_error(view: BoardView<'_>) -> Result<(Regions, i64), String> {
    board_from_outline(&view.outline_edges(), view.effective_rules().values.edge_clearance_nm)
}

/// Choose a verified point strictly on one retained island's copper, never in a hole or void.
/// Bounding-box centers, mesh centroids and analytic boundary-normal probes are only candidates:
/// each candidate is checked against the exact analytic region (`contains == Ok(Some(true))`)
/// before acceptance. Returns `None` when no verified integer-nanometre interior witness exists.
pub fn island_point(island: &Island) -> Option<Point> {
    const MAX_TRIANGLE_PROBES: usize = 64;
    const MAX_BOUNDARY_EDGES: usize = 64;
    const INWARD_STEPS_NM: [f64; 9] = [1.0, 2.0, 5.0, 10.0, 50.0, 250.0, 1_000.0, 10_000.0, 100_000.0];

    let inside = |point| matches!(island.region.contains(point), Ok(Some(true)));
    if let Some([left, top, right, bottom]) = island.region.bounds_nm() {
        let center = [((left + right) / 2.0).round() as i64, ((top + bottom) / 2.0).round() as i64];
        if inside(center) {
            return Some(Point { x_nm: center[0], y_nm: center[1] });
        }
    }
    if let Some([x_nm, y_nm]) = mesh_center([(&island.region, &island.mesh)]) {
        return Some(Point { x_nm, y_nm });
    }
    // Thin or sharply curved slivers may have centroids slightly outside an arc edge; probe
    // interior barycentric points of the largest triangles before falling back to analytic edges.
    let mut ranked: Vec<(f64, [[f64; 2]; 3])> = island
        .mesh
        .triangles
        .iter()
        .filter_map(|triangle| {
            let a = *island.mesh.vertices_nm.get(triangle[0] as usize)?;
            let b = *island.mesh.vertices_nm.get(triangle[1] as usize)?;
            let c = *island.mesh.vertices_nm.get(triangle[2] as usize)?;
            let area = ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])).abs();
            (area > 0.0).then_some((area, [a, b, c]))
        })
        .collect();
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (_, [a, b, c]) in ranked.into_iter().take(MAX_TRIANGLE_PROBES) {
        for weights in [[0.5, 0.25, 0.25], [0.25, 0.5, 0.25], [0.25, 0.25, 0.5]] {
            let x_nm = (a[0] * weights[0] + b[0] * weights[1] + c[0] * weights[2]).round() as i64;
            let y_nm = (a[1] * weights[0] + b[1] * weights[1] + c[1] * weights[2]).round() as i64;
            if inside([x_nm, y_nm]) {
                return Some(Point { x_nm, y_nm });
            }
        }
    }
    // Analytic interior witness: step inward along the exact outer contour normals (outer loops
    // are oriented with positive signed area, so the left normal points strictly into copper).
    if let Ok(boundaries) = island.region.boundaries() {
        let edge_start = |edge: Edge| match edge {
            Edge::Line { start_nm } | Edge::Arc { start_nm, .. } => start_nm,
        };
        let mut tested = 0usize;
        for boundary in boundaries {
            let len = boundary.outer.len();
            if len == 0 {
                continue;
            }
            let stride = (len / MAX_BOUNDARY_EDGES).max(1);
            for index in (0..len).step_by(stride) {
                if tested >= MAX_BOUNDARY_EDGES {
                    break;
                }
                tested += 1;
                let (origin, inward) = match boundary.outer[index] {
                    Edge::Line { start_nm } => {
                        let end_nm = edge_start(boundary.outer[(index + 1) % len]);
                        let dx = end_nm[0] - start_nm[0];
                        let dy = end_nm[1] - start_nm[1];
                        let length = dx.hypot(dy);
                        if !length.is_finite() || length <= 0.0 {
                            continue;
                        }
                        ([(start_nm[0] + end_nm[0]) * 0.5, (start_nm[1] + end_nm[1]) * 0.5], [-dy / length, dx / length])
                    }
                    Edge::Arc { start_nm, center_nm, radius_nm, sweep_rad } => {
                        if !radius_nm.is_finite() || radius_nm <= 0.0 || !sweep_rad.is_finite() || sweep_rad == 0.0 {
                            continue;
                        }
                        let start = (start_nm[1] - center_nm[1]).atan2(start_nm[0] - center_nm[0]);
                        let mid = start + sweep_rad * 0.5;
                        let (sin_m, cos_m) = mid.sin_cos();
                        let sign = sweep_rad.signum();
                        ([center_nm[0] + radius_nm * cos_m, center_nm[1] + radius_nm * sin_m], [-sign * cos_m, -sign * sin_m])
                    }
                };
                for step in INWARD_STEPS_NM {
                    let x_nm = (origin[0] + inward[0] * step).round() as i64;
                    let y_nm = (origin[1] + inward[1] * step).round() as i64;
                    if inside([x_nm, y_nm]) {
                        return Some(Point { x_nm, y_nm });
                    }
                }
            }
            if tested >= MAX_BOUNDARY_EDGES {
                break;
            }
        }
    }
    None
}

/// The board material a zone with board-edge clearance `edge_nm` may fill: `board` moved in by
/// that clearance and the numerical reserve, less the same band around open Board Outline paths.
/// Flattened curved edges can lie up to the chord error outside the true curve, so the board
/// moves in `chord_error_nm` farther to hold the clearance from the curve itself. That is the
/// distance [`board_from_outline`] returns, which includes any sub-micron stock guard: the
/// board is eroded once for each clearance, since the kernel cannot erode an already guarded
/// curved board a second time.
fn edge_inset(board: &Regions, outline: &super::drc::Outline, edge_nm: i64, chord_error_nm: i64) -> Result<Regions, String> {
    let inset = keep_away(board, -(edge_nm + CLEARANCE_RESERVE_NM + chord_error_nm))?;
    match outline.open_edge_exclusions(edge_nm + CLEARANCE_RESERVE_NM)? {
        Some(open) => clip(&inset, &open, Operation::Difference),
        None => Ok(inset),
    }
}

/// Choose a camera target on retained copper, falling back to the authored zone when
/// unfilled. Mesh centroids are only candidates: check against the analytic region so
/// chord approximations, holes and rounding cannot put the camera in empty space.
pub fn pour_center(zone: &Zone, filled: Option<&ZoneFill>) -> Option<Point> {
    let outline = zone_material(zone).ok()?;
    let [left, top, right, bottom] = outline.bounds_nm()?;
    let center = [((left + right) / 2.0).round() as i64, ((top + bottom) / 2.0).round() as i64];
    let inside = |region: &Regions, point| matches!(region.contains(point), Ok(Some(true)));
    let islands = filled.map_or(&[][..], |fill| fill.islands.as_slice());
    let [x_nm, y_nm] = if islands.iter().any(|island| inside(&island.region, center)) {
        center
    } else {
        mesh_center(islands.iter().map(|island| (&island.region, &island.mesh))).or_else(|| {
            if inside(&outline, center) {
                return Some(center);
            }
            let mesh = outline.display_mesh(5_000).ok()?;
            mesh_center([(&outline, &mesh)])
        })?
    };
    Some(Point { x_nm, y_nm })
}

fn mesh_center<'a>(meshes: impl IntoIterator<Item = (&'a Regions, &'a DisplayMesh)>) -> Option<[i64; 2]> {
    let mut best = None;
    let mut largest = 0.0;
    for (region, mesh) in meshes {
        for triangle in &mesh.triangles {
            let [[ax, ay], [bx, by], [cx, cy]] = triangle.map(|index| mesh.vertices_nm[index as usize]);
            let area = ((bx - ax) * (cy - ay) - (cx - ax) * (by - ay)).abs();
            if area > largest {
                let point = [((ax + bx + cx) / 3.0).round() as i64, ((ay + by + cy) / 3.0).round() as i64];
                if matches!(region.contains(point), Ok(Some(true))) {
                    best = Some(point);
                    largest = area;
                }
            }
        }
    }
    best
}

/// Keep the simple-polygon fast path for zones with no internal cutouts.
pub(super) fn zone_material(zone: &Zone) -> Result<Regions, String> {
    if zone.holes.is_empty() {
        return Regions::polygon(&zone.points.iter().map(|point| [point.x_nm, point.y_nm]).collect::<Vec<_>>()).map_err(|e| e.to_string());
    }
    super::zones::projected_material(&zone.points, &zone.holes)
}

/// Prefix a finding about one layer of a zone on several layers with that layer's name, so
/// findings on different layers of one zone stay distinguishable. A one-layer zone keeps
/// `message` unchanged; an unknown layer is named by its UUID.
fn layer_message(view: BoardView<'_>, zone: &Zone, layer: Uuid, message: String) -> String {
    if zone.layers.len() < 2 {
        return message;
    }
    let name = view.layers().into_iter().find(|l| l.id == layer).map_or_else(|| layer.to_string(), |l| l.name);
    format!("{name}: {message}")
}

type ZoneRules = BTreeMap<Uuid, (i64, Vec<Uuid>)>;

/// Resolve each active zone net's clearance rules once, skipping duplicate or inactive nets.
fn pour_rules(view: BoardView<'_>) -> Result<ZoneRules, String> {
    // Zones address persistent nets directly, even when no pad or via projects that net.
    let project = view.project();
    let mut zone_rules = BTreeMap::new();
    for zone in view.zones() {
        if zone_rules.contains_key(&zone.net) || project.zone_net_state(zone.net) != "active" {
            continue;
        }
        let rules = super::class_rules::zone_clearance_rules(view, zone.net).map_err(|error| error.to_string())?;
        zone_rules.insert(zone.net, rules);
    }
    Ok(zone_rules)
}

/// Collect placed footprint pour keepouts with the persistent nets each area allows through;
/// skips persistent-net lookup when no area carries exceptions, and omits unmapped or ambiguous nets.
fn pour_keepouts(view: BoardView<'_>) -> Result<Vec<(PourKeepout, BTreeSet<Uuid>)>, String> {
    use super::footprint_rule_area::Restriction;
    let areas = super::footprint_rule_area::placed(view, |area| area.disallow.contains(&Restriction::Pours))?;
    // Zones carry persistent nets, so an area's pad nets are matched in that form. A pad whose
    // persistent net is missing or ambiguous lets no zone through.
    let persistent = if areas.iter().any(|placed| !placed.exception.nets().is_empty()) { persistent_memberships(view)? } else { BTreeMap::new() };
    let footprint_keepouts: Vec<_> = areas
        .into_iter()
        .map(|placed| {
            let allowed: BTreeSet<_> = placed.exception.nets().iter().filter_map(|net| persistent.get(net).copied().flatten()).collect();
            (placed.area, allowed)
        })
        .collect();
    Ok(footprint_keepouts)
}

/// The outlines of hatched fills before their openings were cut, by zone and layer.
type Solids = BTreeMap<(Uuid, Uuid), Vec<Regions>>;

struct ZoneSources<'a> {
    objects: &'a [Obstacle],
    pairs: &'a super::class_rules::PairRules,
    zone_rules: &'a ZoneRules,
    /// Board-edge clearance of each active zone net: the board rule or its larger class rule.
    zone_edges: &'a BTreeMap<Uuid, i64>,
    /// Pour exclusions on placed footprints, each with the nets it lets through.
    footprint_keepouts: &'a [(PourKeepout, BTreeSet<Uuid>)],
    build_mesh: bool,
    /// Other zones keep clear of a hatched zone as a whole and never pour into its openings.
    solids: &'a Solids,
    /// Per-zone worker budget for independent internal batches (`1` when peer zones already run in parallel).
    workers: usize,
}

/// Generate one zone on one of its copper layers, `(zone, layer)`, against an immutable board
/// and already completed higher-priority fills. Only copper, keepouts and zones on `layer` take
/// part. Equal-priority foreign outlines receive mutual clearance, avoiding a UUID-order winner.
/// An island below `min_island_area_nm2` is removed whatever it touches. Otherwise an island
/// with no same-net contact is removed when the zone removes unconnected islands or when it is
/// below `min_unconnected_island_area_nm2`. A hatched zone's openings are cut before contacts and
/// areas are taken; the kept islands as they were before that are returned beside the
/// fill, in the same order. `inset` is the board material already moved in by the board-edge
/// clearance of the zone's net, which the result records.
fn zone_fill(
    view: BoardView<'_>,
    (zone, layer): (&Zone, Uuid),
    inset: &Regions,
    sources: &ZoneSources<'_>,
    prior: &[ZoneFill],
    memo: &Memo,
    canceled: Option<&AtomicBool>,
) -> Result<(ZoneFill, Vec<Problem>, Vec<Regions>), String> {
    let mut problems = Vec::new();
    let ZoneSources { objects, footprint_keepouts, pairs, zone_rules, zone_edges, solids, build_mesh, workers } = *sources;
    let rules = view.effective_rules().values;
    let (minimum, classes) = &zone_rules[&zone.net];
    let clearance = zone.options.clearance_nm.unwrap_or_default().max(*minimum) + CLEARANCE_RESERVE_NM;
    let zone_margin = |net: Uuid, local: i64| {
        let (other, theirs) = &zone_rules[&net];
        clearance.max(pairs.between(classes, theirs, *other) + CLEARANCE_RESERVE_NM).max(local)
    };
    let outline = zone_material(zone)?;
    let base = clip(&outline, inset, Operation::Intersection).map_err(|err| format!("clip zone to board: {err}"))?;
    let bounds = base.bounds_nm();
    let mut cuts = Vec::new();
    let excluded = footprint_keepouts.iter().filter(|(_, allowed)| !allowed.contains(&zone.net)).map(|(area, _)| area);
    for keepout in view.pour_keepouts().iter().chain(excluded).filter(|area| area.layers.contains(&layer)) {
        check_cancel(canceled)?;
        // A saved keepout may predate the minimum area, and rounding may take a placed footprint
        // area just under it.
        let region = super::zones::projected_material(&keepout.points, &keepout.holes).map_err(|e| format!("{}: {e}", keepout.name))?;
        if bounds.zip(region.bounds_nm()).is_some_and(|(stock, exclusion)| near(stock, exclusion, cuts::BOUND_RESERVE_NM)) {
            cuts.push(Keepout::plane(region));
        }
    }
    for other in objects.iter().filter(|o| o.object.layers.contains(&layer) && o.net != Some(zone.net)) {
        check_cancel(canceled)?;
        let margin = clearance.max(pairs.between(classes, &other.classes, other.clearance_nm) + CLEARANCE_RESERVE_NM);
        if bounds.is_some_and(|b| near(b, other.object.contour.bounds(), margin as f64 + cuts::BOUND_RESERVE_NM)) {
            cuts.push(Keepout::physical(&other.object.contour, margin, memo)?);
        }
    }
    let peers: Vec<_> = view
        .zones()
        .iter()
        .filter(|other| {
            other.id != zone.id
                && other.on_layer(layer)
                && other.net != zone.net
                && other.options.priority == zone.options.priority
                && view.project().zone_net_state(other.net) == "active"
        })
        .collect();
    // Equal-priority foreign outlines already reserve their full clearance below.
    let peer_ids: std::collections::BTreeSet<_> = peers.iter().map(|z| z.id).collect();
    let mut expansions = Vec::new();
    for other in prior.iter().filter(|other| other.layer == layer && other.net != zone.net && !peer_ids.contains(&other.id)) {
        let solid = solids.get(&(other.id, layer)).map(Vec::as_slice).unwrap_or_default();
        let filled = other.islands.iter().map(|island| &island.region).filter(|_| solid.is_empty());
        for region in solid.iter().chain(filled) {
            check_cancel(canceled)?;
            let margin = zone_margin(other.net, other.clearance_nm);
            if let (Some(base), Some(foreign)) = (bounds, region.bounds_nm())
                && !near(base, foreign, margin as f64 + cuts::BOUND_RESERVE_NM)
            {
                continue;
            }
            expansions.push((other.id, region, margin));
        }
    }
    // Expansion is independent, but folding a plane into preceding keepouts
    // depends on the order of those keepouts.
    for group in expansions.chunks(batch::LIMIT) {
        let expanded = batch::ordered(group, workers, |&(id, region, margin)| {
            check_cancel(canceled)?;
            keep_away(region, margin).map_err(|e| format!("expanding zone {id} for clearance: {e}"))
        });
        for plane in expanded {
            cuts::add_plane(&mut cuts, plane?, canceled)?;
        }
    }
    for other in peers {
        check_cancel(canceled)?;
        let polygon = zone_material(other)?;
        let pair_clearance = zone_margin(other.net, other.options.clearance_nm.unwrap_or_default() + CLEARANCE_RESERVE_NM);
        cuts.push(Keepout::plane(keep_away(&polygon, pair_clearance)?));
    }
    check_cancel(canceled)?;
    let mut thermals = Vec::new();
    let mut thermal_pads = Vec::new();
    // Net-class thermal intent replaces the zone's own connection, gap and spoke width; pad and
    // footprint overrides still win in `Process::resolve`, which also raises every spoke to the
    // zone's minimum width so the trim below keeps it. Clearances above are unaffected.
    let thermal_options = view.project().effective_zone_options(zone)?;
    let scope =
        objects.iter().enumerate().filter(|(_, obstacle)| obstacle.net == Some(zone.net) && obstacle.object.layers.contains(&layer) && obstacle.pad);
    for (index, pad) in scope {
        let (connection, thermal_gap, spoke_width) = pad.process.resolve(&thermal_options, pad.through_hole);
        if connection == Connection::Solid {
            continue;
        }
        let isolation_gap = if connection == Connection::None { rules.clearance_nm.max(pad.object.local_clearance_nm) } else { 0 };
        let gap = thermal_gap.max(isolation_gap) + CLEARANCE_RESERVE_NM;
        let b = pad.object.contour.bounds();
        let angle_mdeg = pad.process.thermal_spoke_angle_mdeg.unwrap_or_default();
        let extra = if angle_mdeg == 0 { 0 } else { spoke_width };
        let reach = (b[2] - b[0]).max(b[3] - b[1]).ceil() + (gap + spoke_width + extra) as f64;
        if !bounds.is_some_and(|stock| near(stock, b, reach)) {
            continue;
        }
        check_cancel(canceled)?;
        if connection == Connection::Thermal {
            thermals.push(Thermal::new(&pad.object, spoke_width, thermal_gap, angle_mdeg, memo)?);
            thermal_pads.push(index);
        } else {
            cuts.push(Keepout::physical(&pad.object.contour, gap, memo)?);
        }
    }
    let mut thermal_diagnostics = None;
    let cuts = if thermals.is_empty() {
        Cuts::new(cuts.into_iter().map(|cut| cut.region).collect())
    } else {
        let own: Vec<_> = objects.iter().filter(|o| o.net == Some(zone.net) && o.object.layers.contains(&layer)).map(|o| &o.object).collect();
        let rules = dead_ends::Rules { min_width_nm: zone.options.min_width_nm, own: &own };
        let (cuts, joined) = templates::thermal_cuts(&base, cuts, &thermals, &rules, memo, workers, canceled)?;
        // Only a removed island or the minimum-width trim can lower a count, and only they
        // need the prepared pads.
        let thermals = (zone.options.min_island_area_nm2 > 0 || zone.options.min_width_nm > 0).then_some(thermals);
        thermal_diagnostics = Some((thermal_pads, thermals, joined));
        cuts
    };
    let material = cuts.subtract_zone_clearances(base, canceled).map_err(|err| format!("subtract clearances: {err}"))?;
    let mut result = ZoneFill {
        id: zone.id,
        net: zone.net,
        layer,
        islands: Vec::new(),
        dropped: 0,
        removed: Vec::new(),
        clearance_nm: clearance,
        edge_clearance_nm: zone_edges[&zone.net],
    };
    // The minimum-width trim runs on this layer's material, so a multi-layer zone is trimmed on
    // each of its layers independently.
    let (islands, narrow) = open_to_width(&material, zone.options.min_width_nm, canceled).map_err(|err| format!("apply minimum width: {err}"))?;
    result.dropped += narrow.len();
    result.removed.extend(narrow);
    let mut removed_pad_contacts = BTreeSet::new();
    let mut solid = Vec::new();
    for island in islands {
        check_cancel(canceled)?;
        // The solid island that a hatched one was cut from.
        let mut uncut = None;
        let island = match zone.options.hatch {
            Some(setting) => {
                let own: Vec<_> = objects
                    .iter()
                    .filter(|o| {
                        o.net == Some(zone.net) && o.object.layers.contains(&layer) && matches!(o.object.kind, ObjectKind::Pad | ObjectKind::Via)
                    })
                    .map(|o| &o.object.contour)
                    .collect();
                let hatched = hatch::cut(&island, setting, &own, canceled)?;
                uncut = Some(island);
                hatched
            }
            None => island,
        };
        let mut contacts = Vec::new();
        let bounds = island.bounds_nm().ok_or("Retained island has no bounds.")?;
        // Foreign and unknown copper were removed with positive clearance before the
        // thermal step. Every accepted spoke is clipped to that same safe material.
        for (index, object) in objects.iter().enumerate().filter(|(_, o)| {
            o.net == Some(zone.net) && o.object.layers.contains(&layer) && near(bounds, o.object.contour.bounds(), cuts::BOUND_RESERVE_NM)
        }) {
            check_cancel(canceled)?;
            // A pad or via keeps a solid collar, so it touches the hatched copper exactly when it
            // touches the solid island, which is far quicker to test. A track may end in an opening.
            let collared = matches!(object.object.kind, ObjectKind::Pad | ObjectKind::Via);
            let copper = uncut.as_ref().filter(|_| collared).unwrap_or(&island);
            if island_contacts_copper(copper, &object.object)? {
                contacts.push(index);
            }
        }
        let area_nm2 = island.area().map_err(|e| e.to_string())?.value_nm2;
        if area_nm2 < zone.options.min_island_area_nm2 as f64 {
            result.dropped += 1;
            result.removed.push(RemovedIsland { reason: RemovalReason::MinimumArea, area_nm2, bounds_nm: bounds });
            let items: Vec<_> = contacts
                .into_iter()
                .filter_map(|index| {
                    let object = objects.get(index).filter(|o| o.pad)?;
                    if thermal_diagnostics.is_some() {
                        removed_pad_contacts.insert(index);
                    }
                    Some(object.object.name.clone())
                })
                .collect();
            if !items.is_empty() {
                problems.push(Problem {
                    kind: ProblemKind::RemovedIslandPads,
                    zone: zone.id,
                    message: layer_message(view, zone, layer, "Minimum-area island removal disconnected pads.".into()),
                    at: zone.points[0],
                    items,
                    measure: None,
                });
            }
        } else if contacts.is_empty() && (zone.options.remove_unconnected_islands || area_nm2 < zone.options.min_unconnected_island_area_nm2 as f64) {
            // No same-net pad, via or track touches this island, so it cannot carry the net.
            // The area limit removes only such islands; a connected island is always kept here.
            result.dropped += 1;
            result.removed.push(RemovedIsland { reason: RemovalReason::Unconnected, area_nm2, bounds_nm: bounds });
        } else {
            let mesh = if build_mesh { island.display_mesh(5_000).map_err(|e| e.to_string())? } else { DisplayMesh::default() };
            result.islands.push(Island { region: island, mesh, contacts });
            solid.extend(uncut);
        }
    }
    if let Some((pads, thermals, mut joined)) = thermal_diagnostics {
        // The minimum-width trim can narrow or remove any spoke, so recount every pad.
        if zone.options.min_width_nm > 0 {
            removed_pad_contacts.extend(pads.iter().copied());
        }
        if let Some(thermals) = thermals.filter(|_| !removed_pad_contacts.is_empty()) {
            // A hatch never breaks a spoke, so the solid islands give the same counts.
            let regions =
                if solid.is_empty() { result.islands.iter().map(|island| &island.region).collect::<Vec<_>>() } else { solid.iter().collect() };
            let retained: Vec<_> = regions.into_iter().zip(&result.islands).map(|(region, island)| (region, island.contacts.as_slice())).collect();
            templates::recount_retained_spokes(&thermals, &pads, &mut joined, &removed_pad_contacts, &retained, workers, canceled)?;
        }
        starved_thermals(view, (zone, layer), pads.into_iter().map(|index| &objects[index]).zip(joined.counts), &mut problems);
    }
    Ok((result, problems, solid))
}

/// How much smaller each retry of a degenerate opening in [`open_to_width`] makes the radius.
const OPENING_RETRY_STEP_NM: i64 = 1_000;
/// How many smaller radii [`open_to_width`] tries before reporting the kernel's refusal.
const OPENING_RETRIES: i64 = 3;

/// Remove every part of the fill narrower than `width_nm` by a morphological opening of each
/// island: erode by half the width, dilate the remainder back by the same distance, and clip
/// the result to the island so no copper moves toward an obstacle. Necks, slivers and spikes
/// narrower than the width disappear, and convex corners become arcs of half the width; wider
/// copper and concave corners are unchanged. A neck's removal can split an island in two.
/// Where the opening itself would leave a thinner neck, [`necks::cut_apart`] cuts it. Where it
/// bites a few micrometres out of the copper beside an obstacle's corner, [`bites::restore`]
/// first puts the island's own copper back.
/// Islands with no part that wide vanish and are returned as removed, with their area and
/// bounds before the opening. A width of 0 returns the islands unchanged.
///
/// Copper exactly `width_nm` wide, such as a thermal spoke as wide as the setting, is kept; at
/// an odd `width_nm`, copper 1 nm narrower is kept too, so the eroded core is at least 2 nm.
/// Eroding such a feature leaves a core only nanometres wide, which the planar kernel can
/// refuse to build; when it refuses an island's opening, that island is opened again with a
/// radius [`OPENING_RETRY_STEP_NM`] smaller, up to [`OPENING_RETRIES`] times. A retried island
/// therefore also keeps copper up to twice the reduction narrower than the width.
///
/// # Errors
/// Returns cancellation, or the kernel's refusal when every retry of an island also fails; no
/// partially opened material is returned.
fn open_to_width(material: &Regions, width_nm: i64, canceled: Option<&AtomicBool>) -> Result<(Vec<Regions>, Vec<RemovedIsland>), String> {
    if width_nm == 0 {
        return Ok((material.islands().collect(), Vec::new()));
    }
    // The largest whole-nanometre radius that leaves a feature exactly `width_nm` wide a core
    // at least 2 nm wide: the kernel drops a 1 nm core without an error, which would remove an
    // exact-width island at an odd width. At an odd width, copper 1 nm narrower is kept too.
    let radius = ((width_nm - 2) / 2).max(0);
    // Copper this wide can come from a retry at the smallest radius, so it is not a neck.
    let narrowest = 2 * (radius - OPENING_RETRIES * OPENING_RETRY_STEP_NM);
    let mut kept = Vec::new();
    let mut removed = Vec::new();
    for island in material.islands() {
        check_cancel(canceled)?;
        let direct = island.try_open_island(radius, || is_canceled(canceled));
        // A stopped offset must never enter the general geometry fallback.
        check_cancel(canceled)?;
        // Put back the copper bitten out beside corners first, so the neck cut sees the final
        // boundary.
        let finish = |opened: Regions| necks::cut_apart(bites::restore(opened, &island, radius, narrowest), radius, narrowest);
        if let Some(opened) = direct {
            kept.extend(finish(opened).islands());
            continue;
        }
        let opened = match open_in_parts(&island, radius, canceled)? {
            Some(opened) => opened,
            None => with_smaller_radii(radius, |radius| open_island(&island, radius, canceled))?,
        };
        if opened.is_empty() {
            let area_nm2 = island.area().map_err(|e| e.to_string())?.value_nm2;
            let bounds_nm = island.bounds_nm().ok_or("Removed island has no bounds.")?;
            removed.push(RemovedIsland { reason: RemovalReason::MinimumWidth, area_nm2, bounds_nm });
        } else {
            kept.extend(finish(opened).islands());
        }
    }
    Ok((kept, removed))
}

/// How far apart, beyond twice the radius, parts of an island must be to be opened separately.
const PART_RESERVE_NM: i64 = 1_000;

/// Open the outline of an island and each group of nearby holes on their own, and put the
/// results together. A hole changes the opening only within twice the radius, so the result is
/// that of the whole island, while no step has to hold all of its edges. `None` means that the
/// island has no separate parts, or that one of them failed: the caller opens it whole, and a
/// failure then names the problem of the whole island.
///
/// # Errors
/// Returns cancellation only.
fn open_in_parts(island: &Regions, radius: i64, canceled: Option<&AtomicBool>) -> Result<Option<Regions>, String> {
    let Ok((stock, groups)) = island.separate_holes(2 * radius + PART_RESERVE_NM) else { return Ok(None) };
    if groups.is_empty() {
        return Ok(None);
    }
    let mut closed = Vec::with_capacity(groups.len());
    for group in groups {
        match with_smaller_radii(radius, |radius| close_holes(&group, radius, canceled)) {
            Ok(holes) => closed.push(holes),
            Err(_) => return check_cancel(canceled).map(|()| None),
        }
    }
    match with_smaller_radii(radius, |radius| open_island(&stock, radius, canceled)) {
        Ok(opened) if !opened.is_empty() => Ok(opened.subtract_independent_enclosed(&closed).ok().flatten()),
        _ => check_cancel(canceled).map(|()| None),
    }
}

/// Try an opening at `radius`, then at [`OPENING_RETRIES`] radii each
/// [`OPENING_RETRY_STEP_NM`] smaller while the kernel refuses it.
fn with_smaller_radii(radius: i64, open: impl Fn(i64) -> Result<Regions, OpeningError>) -> Result<Regions, String> {
    let mut attempt = 0;
    loop {
        match open(radius - attempt * OPENING_RETRY_STEP_NM) {
            Ok(opened) => return Ok(opened),
            Err(error) if error.retry && attempt < OPENING_RETRIES => attempt += 1,
            Err(error) => return Err(error.message),
        }
    }
}

/// Why [`open_island`] failed: cancellation is never retried, a kernel refusal may be.
struct OpeningError {
    message: String,
    retry: bool,
}

/// Open one island at `radius`: erode, dilate the core back and clip it to the island. An
/// empty result means no part of the island survives.
///
/// # Errors
/// Returns cancellation, or a kernel refusal marked as retryable.
fn open_island(island: &Regions, radius: i64, canceled: Option<&AtomicBool>) -> Result<Regions, OpeningError> {
    let cancel = |message: String| OpeningError { message, retry: false };
    let kernel = |message: String| OpeningError { message, retry: true };
    check_cancel(canceled).map_err(cancel)?;
    let core = island.offset_line_arc(-radius).map_err(|e| kernel(e.to_string()))?;
    if core.is_empty() {
        return Ok(core);
    }
    check_cancel(canceled).map_err(cancel)?;
    let grown = core.offset_line_arc(radius).map_err(|e| kernel(e.to_string()))?;
    if !holds_every_boundary(&grown, &core).map_err(|e| kernel(e.to_string()))? {
        return Err(kernel("The grown copper lost part of its core.".into()));
    }
    clip(&grown, island, Operation::Intersection).map_err(kernel)
}

/// Whether `grown` holds a point of every boundary of the core it was grown from. Where a hole of
/// the core just touches another boundary, the kernel can widen that hole instead of shrinking it.
///
/// # Errors
/// Returns a kernel refusal to read the boundaries or to place a point.
fn holds_every_boundary(grown: &Regions, core: &Regions) -> Result<bool, GeometryError> {
    for boundary in core.boundaries()? {
        for edge in std::iter::once(&boundary.outer).chain(&boundary.holes).filter_map(|edges| edges.first()) {
            let (Edge::Line { start_nm } | Edge::Arc { start_nm, .. }) = edge;
            if grown.contains(start_nm.map(|value| value.round() as i64))? == Some(false) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Fill the copper between these holes that is narrower than twice the radius: grow them, shrink
/// them back, and keep all of the original holes. This is [`open_island`] seen from the holes.
///
/// # Errors
/// Returns cancellation, or a kernel refusal marked as retryable.
fn close_holes(holes: &Regions, radius: i64, canceled: Option<&AtomicBool>) -> Result<Regions, OpeningError> {
    check_cancel(canceled).map_err(|message| OpeningError { message, retry: false })?;
    if holes.is_convex() {
        return Ok(holes.clone());
    }
    let kernel = |message: String| OpeningError { message, retry: true };
    let grown = holes.offset_line_arc(radius).map_err(|e| kernel(e.to_string()))?;
    let closed = grown.offset_line_arc(-radius).map_err(|e| kernel(e.to_string()))?;
    clip(&closed, holes, Operation::Union).map_err(kernel)
}

/// Report each pad that some but too few spokes reach. A pad that no spoke reaches gets no
/// copper from this zone, so the ratsnest, not this check, shows whether it is connected.
/// A multi-layer zone reports per layer, naming `layer` in the message as other fill problems do.
fn starved_thermals<'a>(
    view: BoardView<'_>,
    (zone, layer): (&Zone, Uuid),
    pads: impl IntoIterator<Item = (&'a Obstacle, usize)>,
    problems: &mut Vec<Problem>,
) {
    for (pad, found) in pads {
        if (1..MIN_THERMAL_SPOKES).contains(&found) {
            problems.push(Problem {
                kind: ProblemKind::ThermalSpokes,
                zone: zone.id,
                message: layer_message(
                    view,
                    zone,
                    layer,
                    format!("Pad {} reaches the zone with {found} of {MIN_THERMAL_SPOKES} required thermal spokes.", pad.object.name),
                ),
                at: pad.object.at,
                items: vec![pad.object.name.clone()],
                measure: Some(super::drc::waivers::Measure {
                    value: found as i64,
                    limit: MIN_THERMAL_SPOKES as i64,
                    gap_limit: None,
                    layer: Some(layer),
                    crosses: false,
                }),
            });
        }
    }
}

/// Compute from one immutable snapshot. The scheduled job calls this outside the UI thread;
/// any geometric failure leaves the entire result unavailable and all authored data unchanged.
pub fn compute(view: BoardView<'_>) -> Result<Arc<Fill>, String> {
    compute_cancellable_with_workers(view, super::parallel::default_worker_count(), None, &mut |_| {})
}

/// Whether an authored copper zone joins two routed copper islands that are otherwise physically
/// separate, so omitting zones would change connectivity.
///
/// Uses an already completed fill for this snapshot when one is current; otherwise computes the
/// fill without claiming the cache. Returns `Ok(false)` when the board has no zones. Returns an
/// error when the fill or its contacts cannot be resolved, so an unavailable fill is never
/// mistaken for a pour without connectivity effects.
pub(in crate::board) fn zones_change_connectivity(view: BoardView<'_>) -> Result<bool, String> {
    if view.zones().is_empty() {
        return Ok(false);
    }
    let fill = match view.filled_zones() {
        Some(Ok(fill)) if fill.board == view.target => fill,
        Some(Err(message)) => return Err(message),
        _ => compute(view)?,
    };
    if let Some(problem) = fill.problems.iter().find(|problem| problem.kind == ProblemKind::Unavailable) {
        return Err(problem.message.clone());
    }
    let (geometry, copper, _) = BoardGeometry::try_with_physical_islands(view)?;
    let mut baseline = BTreeMap::new();
    for (logical, nodes) in geometry.members.iter().enumerate() {
        for &node in nodes {
            baseline.insert(geometry.items[node].island, logical);
        }
    }
    let mut seen = BTreeMap::<usize, usize>::new();
    let mut check = |fill_island: usize, raw: usize| -> Result<bool, String> {
        let before = *baseline.get(&raw).ok_or_else(|| "Routed copper island is missing from the fill geometry.".to_owned())?;
        match seen.get(&fill_island) {
            Some(&existing) if existing != before => Ok(true),
            Some(_) => Ok(false),
            None => {
                seen.insert(fill_island, before);
                Ok(false)
            }
        }
    };
    let mut joined = false;
    for (key, &island) in &fill.copper.pads {
        let raw = *copper.pads.get(key).ok_or_else(|| "Fill copper is missing a pad island.".to_owned())?;
        joined |= check(island, raw)?;
    }
    for (key, &island) in &fill.copper.tracks {
        let raw = *copper.tracks.get(key).ok_or_else(|| "Fill copper is missing a track island.".to_owned())?;
        joined |= check(island, raw)?;
    }
    for (key, &island) in &fill.copper.vias {
        let raw = *copper.vias.get(key).ok_or_else(|| "Fill copper is missing a via island.".to_owned())?;
        joined |= check(island, raw)?;
    }
    for (key, &island) in &fill.copper.arcs {
        let raw = *copper.arcs.get(key).ok_or_else(|| "Fill copper is missing an arc island.".to_owned())?;
        joined |= check(island, raw)?;
    }
    Ok(joined)
}

/// Worker calculation samples cancellation before preparation, between zones and between
/// indivisible kernel operations, and calls `report` with the count of zones completed so far.
/// A set flag returns the "Zone fill canceled." error: aborted calculations return no partial
/// physical connectivity or display mesh, and nothing is written to the fill cache.
pub(in crate::board) fn compute_cancellable(
    view: BoardView<'_>,
    canceled: Option<&AtomicBool>,
    report: &mut dyn FnMut(usize),
) -> Result<Arc<Fill>, String> {
    compute_cancellable_with_workers(view, super::parallel::default_worker_count(), canceled, report)
}

/// [`compute_cancellable`] using at most `workers` native threads (`0` requests available
/// cores, capped at 16; WebAssembly always runs single-threaded) for physical island
/// contacts and independent zone fill batches.
fn compute_cancellable_with_workers(
    view: BoardView<'_>,
    workers: usize,
    canceled: Option<&AtomicBool>,
    report: &mut dyn FnMut(usize),
) -> Result<Arc<Fill>, String> {
    check_cancel(canceled)?;
    view.require_pad_group_drc_support()?;
    view.require_no_teardrops()?;
    #[cfg(test)]
    FILL_WORKER_REQUEST.with(|last| last.set(Some(workers)));
    let (geometry, copper, members) = BoardGeometry::try_with_physical_islands_with_workers(view, workers)?;
    let root = |node: usize| geometry.items[node].island;
    let objects = obstacles(view, &geometry)?;
    let mut fill = Fill { board: view.target, zones: Vec::new(), problems: Vec::new(), copper, members, island_components: Vec::new() };
    if view.zones().is_empty() {
        join_contacts(&geometry.members, root, &mut fill, canceled)?;
        return Ok(Arc::new(fill));
    }
    let footprint_keepouts = pour_keepouts(view)?;
    let zone_rules = pour_rules(view)?;
    let pairs = super::class_rules::PairRules::new(view.project());
    let mut solids = Solids::new();
    let outline = view.outline_edges();
    let edge_clearance_nm = view.effective_rules().values.edge_clearance_nm;
    let (board, chord_error_nm) = board_from_outline(&outline, edge_clearance_nm)?;
    let has_open_edges = outline.has_open_edges();
    // A class on a zone's net can ask for more edge clearance than the board rule, so each
    // distinct value gets its own inset board, built when the first zone needs it.
    let zone_edges: BTreeMap<_, _> =
        zone_rules.keys().map(|&net| (net, super::class_rules::zone_edge_clearance_nm(view, net, edge_clearance_nm))).collect();
    let insets: BTreeMap<_, _> = zone_edges.values().map(|&edge_nm| (edge_nm, std::sync::OnceLock::new())).collect();
    let memo = view.project().zone_geometry_memo();
    let mut zones: Vec<_> = view.zones().iter().collect();
    zones.sort_by_key(|z| (std::cmp::Reverse(z.options.priority), z.id));
    let names = crate::nets::NetNames::new(view.project());
    let mut completed = 0;
    #[cfg(test)]
    let caller_thread = std::thread::current().id();
    #[cfg(test)]
    let off_thread_zones = std::sync::atomic::AtomicUsize::new(0);
    #[cfg(test)]
    let mut max_zone_group = 0usize;
    #[cfg(test)]
    let mut max_inner_workers = 0usize;
    // Peers reserve one another's authored outlines. Only higher priorities
    // contribute finished islands. Publish a bounded batch in canonical order
    // before moving on, retaining one progress callback per authored zone.
    for priority in zones.chunk_by(|a, b| a.options.priority == b.options.priority) {
        for group in batch::zone_groups(priority, workers) {
            let outer_workers = batch::active_workers(workers, group.len());
            let inner_workers = if outer_workers > 1 { 1 } else { workers };
            #[cfg(test)]
            {
                max_zone_group = max_zone_group.max(group.len());
                max_inner_workers = max_inner_workers.max(inner_workers);
            }
            // A group sees the hatched outlines of the groups before it, like their fills.
            let sources = ZoneSources {
                objects: &objects,
                footprint_keepouts: &footprint_keepouts,
                pairs: &pairs,
                zone_rules: &zone_rules,
                zone_edges: &zone_edges,
                solids: &solids,
                build_mesh: true,
                workers: inner_workers,
            };
            let results = batch::ordered(group, outer_workers, |&zone| {
                #[cfg(test)]
                if std::thread::current().id() != caller_thread {
                    off_thread_zones.fetch_add(1, Ordering::Relaxed);
                }
                check_cancel(canceled)?;
                if view.project().zone_net_state(zone.net) != "active" {
                    return Ok(None);
                }
                let edge_nm = zone_edges[&zone.net];
                let inset = insets[&edge_nm].get_or_init(|| edge_inset(&board, &outline, edge_nm, chord_error_nm)).as_ref().map_err(Clone::clone)?;
                zone.layers
                    .iter()
                    .map(|&layer| {
                        check_cancel(canceled)?;
                        zone_fill(view, (zone, layer), inset, &sources, &fill.zones, &memo, canceled).map_err(|err| {
                            if zone.layers.len() > 1 {
                                format!("Zone {} on layer {layer}: {err}", zone.id)
                            } else {
                                format!("Zone {}: {err}", zone.id)
                            }
                        })
                    })
                    .collect::<Result<Vec<_>, String>>()
                    .map(Some)
            });
            for (zone, result) in group.iter().zip(results) {
                check_cancel(canceled)?;
                if let Some(layers) = result? {
                    for (layer, problems, solid) in layers {
                        if chord_error_nm != 0 || has_open_edges {
                            for island in &layer.islands {
                                check_cancel(canceled)?;
                                // At zero rule retain 1 nm of the numerical reserve, so rounding
                                // the containment witness cannot move it across the boundary.
                                let required = layer.edge_clearance_nm.max(1);
                                let clear = if chord_error_nm != 0 {
                                    outline.clears_copper(&island.region, required)?
                                } else {
                                    outline.clears_open_edges(&island.region, required)?
                                };
                                if !clear {
                                    let target = if chord_error_nm != 0 { "original curved Board Outline" } else { "open Board Outline path" };
                                    return Err(format!("Zone {} cannot keep its clearance from the {target}.", zone.id));
                                }
                            }
                        }
                        if !solid.is_empty() {
                            solids.insert((zone.id, layer.layer), solid);
                        }
                        fill.zones.push(layer);
                        fill.problems.extend(problems);
                    }
                } else {
                    fill.problems.push(Problem {
                        kind: ProblemKind::NetUnavailable,
                        zone: zone.id,
                        message: format!("Zone net is {}.", names.inactive_detail(zone.net)),
                        at: zone.points[0],
                        items: Vec::new(),
                        measure: None,
                    });
                }
                completed += 1;
                report(completed);
            }
        }
    }
    #[cfg(test)]
    FILL_BATCH_TRACE.with(|last| {
        last.set(Some(FillBatchTrace { max_zone_group, off_thread_zones: off_thread_zones.load(Ordering::Relaxed), max_inner_workers }));
    });
    join_contacts(&geometry.members, root, &mut fill, canceled)?;
    check_cancel(canceled)?;
    connectivity::classify(&mut fill, view, &geometry.lands, false)?;
    check_cancel(canceled)?;
    Ok(Arc::new(fill))
}

/// Incremental, cancellable fill for resumable board planners. Yields before preparation,
/// before each zone and before each island-pair intersection, sampling `canceled` throughout.
pub(in crate::board) async fn compute_incremental(view: BoardView<'_>, canceled: &AtomicBool, build_mesh: bool) -> Result<Arc<Fill>, String> {
    super::work::yield_unit().await;
    check_cancel(Some(canceled))?;
    view.require_pad_group_drc_support()?;
    view.require_no_teardrops()?;
    let (geometry, copper, members) = BoardGeometry::try_with_physical_islands_with_workers(view, 1)?;
    let root = |node: usize| geometry.items[node].island;
    let objects = obstacles(view, &geometry)?;
    let mut fill = Fill { board: view.target, zones: Vec::new(), problems: Vec::new(), copper, members, island_components: Vec::new() };
    if view.zones().is_empty() {
        join_contacts_incremental(&geometry.members, root, &mut fill, canceled).await?;
        return Ok(Arc::new(fill));
    }
    let footprint_keepouts = pour_keepouts(view)?;
    let zone_rules = pour_rules(view)?;
    let pairs = super::class_rules::PairRules::new(view.project());
    let mut solids = Solids::new();
    let outline = view.outline_edges();
    let edge_clearance_nm = view.effective_rules().values.edge_clearance_nm;
    let (board, chord_error_nm) = board_from_outline(&outline, edge_clearance_nm)?;
    let has_open_edges = outline.has_open_edges();
    // As in `compute_cancellable`: a class on a zone's net can ask for more edge clearance than
    // the board rule, so each distinct value gets its own inset board when a zone first needs it.
    let zone_edges: BTreeMap<_, _> =
        zone_rules.keys().map(|&net| (net, super::class_rules::zone_edge_clearance_nm(view, net, edge_clearance_nm))).collect();
    let insets: BTreeMap<_, _> = zone_edges.values().map(|&edge_nm| (edge_nm, std::cell::OnceCell::new())).collect();
    let memo = view.project().zone_geometry_memo();
    let mut zones: Vec<_> = view.zones().iter().collect();
    zones.sort_by_key(|z| (std::cmp::Reverse(z.options.priority), z.id));
    let names = crate::nets::NetNames::new(view.project());
    for zone in zones {
        super::work::yield_unit().await;
        check_cancel(Some(canceled))?;
        if view.project().zone_net_state(zone.net) != "active" {
            fill.problems.push(Problem {
                kind: ProblemKind::NetUnavailable,
                zone: zone.id,
                message: format!("Zone net is {}.", names.inactive_detail(zone.net)),
                at: zone.points[0],
                items: Vec::new(),
                measure: None,
            });
        } else {
            let edge_nm = zone_edges[&zone.net];
            let inset = insets[&edge_nm].get_or_init(|| edge_inset(&board, &outline, edge_nm, chord_error_nm)).as_ref().map_err(Clone::clone)?;
            for &layer in &zone.layers {
                super::work::yield_unit().await;
                check_cancel(Some(canceled))?;
                let sources = ZoneSources {
                    objects: &objects,
                    footprint_keepouts: &footprint_keepouts,
                    pairs: &pairs,
                    zone_rules: &zone_rules,
                    zone_edges: &zone_edges,
                    solids: &solids,
                    build_mesh,
                    workers: 1,
                };
                let (result, problems, solid) =
                    zone_fill(view, (zone, layer), inset, &sources, &fill.zones, &memo, Some(canceled)).map_err(|err| {
                        if zone.layers.len() > 1 { format!("Zone {} on layer {layer}: {err}", zone.id) } else { format!("Zone {}: {err}", zone.id) }
                    })?;
                if chord_error_nm != 0 || has_open_edges {
                    for island in &result.islands {
                        check_cancel(Some(canceled))?;
                        // At zero rule retain 1 nm of the numerical reserve, so rounding
                        // the containment witness cannot move it across the boundary.
                        let required = result.edge_clearance_nm.max(1);
                        let clear = if chord_error_nm != 0 {
                            outline.clears_copper(&island.region, required)?
                        } else {
                            outline.clears_open_edges(&island.region, required)?
                        };
                        if !clear {
                            let target = if chord_error_nm != 0 { "original curved Board Outline" } else { "open Board Outline path" };
                            return Err(format!("Zone {} cannot keep its clearance from the {target}.", zone.id));
                        }
                    }
                }
                if !solid.is_empty() {
                    solids.insert((zone.id, layer), solid);
                }
                fill.zones.push(result);
                fill.problems.extend(problems);
            }
        }
    }
    join_contacts_incremental(&geometry.members, root, &mut fill, canceled).await?;
    super::work::yield_unit().await;
    check_cancel(Some(canceled))?;
    connectivity::classify(&mut fill, view, &geometry.lands, false)?;
    check_cancel(Some(canceled))?;
    Ok(Arc::new(fill))
}

/// Incremental, cancellable island-contact merge matching [`join_contacts`].
async fn join_contacts_incremental(
    members: &[Vec<usize>],
    island_of: impl Fn(usize) -> usize,
    fill: &mut Fill,
    canceled: &AtomicBool,
) -> Result<(), String> {
    let islands: Vec<_> = fill.zones.iter().flat_map(|z| z.islands.iter().map(move |i| (z, i))).collect();
    let base = fill.members.len();
    let mut parent: Vec<_> = (0..base + islands.len()).collect();
    /// Find the disjoint-set root of `i`, compressing visited links in `parent` to the root.
    fn find(parent: &mut [usize], i: usize) -> usize {
        if parent[i] != i {
            parent[i] = find(parent, parent[i]);
        }
        parent[i]
    }
    fn join(parent: &mut [usize], a: usize, b: usize) {
        let (a, b) = (find(parent, a), find(parent, b));
        parent[b] = a;
    }
    for nodes in members {
        if let Some(first) = nodes.first() {
            for other in &nodes[1..] {
                join(&mut parent, island_of(*first), island_of(*other));
            }
        }
    }
    for (index, (_, island)) in islands.iter().enumerate() {
        for object in &island.contacts {
            let root = island_of(*object);
            if root >= base {
                return Err("zone island contact has no physical copper root".into());
            }
            join(&mut parent, base + index, root);
        }
    }
    for i in 0..islands.len() {
        for j in i + 1..islands.len() {
            super::work::yield_unit().await;
            check_cancel(Some(canceled))?;
            if islands[i].0.layer == islands[j].0.layer
                && !clip(&islands[i].1.region, &islands[j].1.region, Operation::Intersection)
                    .map_err(|err| format!("Join zones {} and {}: {err}", islands[i].0.id, islands[j].0.id))?
                    .is_empty()
            {
                join(&mut parent, base + i, base + j);
            }
        }
    }
    let roots: Vec<_> = (0..base).map(|i| find(&mut parent, i)).collect();
    let mut canonical = BTreeMap::new();
    for root in &roots {
        let next = canonical.len();
        canonical.entry(*root).or_insert(next);
    }
    let mut floating = BTreeMap::new();
    let mut next_island = base;
    fill.island_components = fill
        .zones
        .iter()
        .map(|zone| {
            zone.islands
                .iter()
                .map(|_| {
                    let root = find(&mut parent, next_island);
                    next_island += 1;
                    if let Some(&id) = canonical.get(&root) {
                        IslandComponent::Copper(id)
                    } else {
                        let next = floating.len();
                        IslandComponent::Floating(*floating.entry(root).or_insert(next))
                    }
                })
                .collect()
        })
        .collect();
    for value in
        fill.copper.pads.values_mut().chain(fill.copper.tracks.values_mut()).chain(fill.copper.vias.values_mut()).chain(fill.copper.arcs.values_mut())
    {
        *value = canonical[&roots[*value]];
    }
    let mut merged = vec![Vec::new(); canonical.len()];
    for (index, nodes) in std::mem::take(&mut fill.members).into_iter().enumerate() {
        merged[canonical[&roots[index]]].extend(nodes);
    }
    for nodes in &mut merged {
        nodes.sort_unstable();
    }
    fill.members = merged;
    Ok(())
}

/// The board moved in by `edge_nm`, for checking a pour that recorded a smaller board-edge
/// clearance against straight closed edges. Built once for each distinct clearance in `insets`.
fn recheck_inset<'a>(
    view: BoardView<'_>,
    outline: Option<&super::drc::Outline>,
    insets: &'a mut BTreeMap<i64, Regions>,
    edge_nm: i64,
) -> Result<&'a Regions, String> {
    Ok(match insets.entry(edge_nm) {
        std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
        std::collections::btree_map::Entry::Vacant(entry) => {
            let (board, chord_error_nm) = match outline {
                Some(outline) => board_from_outline(outline, view.effective_rules().values.edge_clearance_nm)?,
                None => board_with_error(view)?,
            };
            entry.insert(board.offset(-(edge_nm + chord_error_nm)).map_err(|e| e.to_string())?)
        }
    })
}

/// Whether one poured island is nearer the board edge than `edge_nm`. A board with curved
/// contours (`curved`) is measured against its original curves. Otherwise the island must lie
/// inside `inset` when the pour needs the straight-edge recheck, and keep clear of the open
/// Board Outline paths of `open`.
fn island_violates_edge(
    region: &Regions,
    edge_nm: i64,
    curved: Option<&super::drc::Outline>,
    open: Option<&super::drc::Outline>,
    inset: Option<&Regions>,
) -> Result<bool, String> {
    if let Some(outline) = curved {
        return Ok(!outline.clears_copper(region, edge_nm)?);
    }
    if let Some(inset) = inset
        && !clip(region, inset, Operation::Difference)?.is_empty()
    {
        return Ok(true);
    }
    match open {
        Some(outline) => Ok(!outline.clears_open_edges(region, edge_nm)?),
        None => Ok(false),
    }
}

/// Incremental, cancellable zone diagnostics for a fill under the board's own effective rules.
/// Like [`diagnostics_for_fill`], each zone's copper is held to the board-edge clearance of its
/// own net: the board rule or the net's larger class rule. Yields once per retained island and
/// repeats a kernel cut only for a pour that recorded less edge clearance than its net now needs.
pub(in crate::board) async fn diagnostics_for_fill_incremental(
    view: BoardView<'_>,
    fill: &Fill,
    canceled: &AtomicBool,
) -> Result<Vec<Problem>, String> {
    let mut problems = fill.problems.clone();
    let board_rule_nm = view.effective_rules().values.edge_clearance_nm;
    // Inset boards for the straight-edge recheck, one for each distinct required clearance.
    let mut insets = BTreeMap::new();
    let needs_outline = view.authored_outline().into_iter().chain(view.footprint_outline()).any(|d| !d.arcs.is_empty() || !d.closed);
    let outline = needs_outline.then(|| view.outline_edges());
    let curved = outline.as_ref().is_some_and(super::drc::Outline::has_curved_contours);
    let has_open = outline.as_ref().is_some_and(super::drc::Outline::has_open_edges);
    let (curved_outline, open_outline) = (outline.as_ref().filter(|_| curved), outline.as_ref().filter(|_| has_open));
    let frame = view.placement_origin().map_or(super::origin::Frame::BOARD_ZERO, |origin| origin.frame());
    for zone in &fill.zones {
        let Some(authored) = view.zones().iter().find(|z| z.id == zone.id && z.on_layer(zone.layer)) else {
            return Ok(unavailable(view, "Missing authored fill zone".into()));
        };
        let edge_nm = super::class_rules::zone_edge_clearance_nm(view, zone.net, board_rule_nm);
        // The pour already kept its own edge clearance from straight closed edges.
        let inset = if !curved && edge_nm > zone.edge_clearance_nm {
            match recheck_inset(view, outline.as_ref(), &mut insets, edge_nm) {
                Ok(inset) => Some(inset),
                Err(message) => return Ok(unavailable(view, message)),
            }
        } else {
            None
        };
        for island in &zone.islands {
            super::work::yield_unit().await;
            check_cancel(Some(canceled))?;
            let violates_edge = match island_violates_edge(&island.region, edge_nm, curved_outline, open_outline, inset) {
                Ok(violates) => violates,
                Err(message) => return Ok(unavailable(view, message)),
            };
            if violates_edge {
                problems.push(Problem {
                    kind: ProblemKind::BoardEdge,
                    zone: zone.id,
                    message: layer_message(view, authored, zone.layer, "Filled copper violates the board-edge clearance.".into()),
                    at: authored.points[0],
                    items: Vec::new(),
                    measure: None,
                });
            }
            if let Err(refusal) = super::fabrication::check_pour_island(&island.region, frame) {
                problems.push(Problem {
                    kind: ProblemKind::Fabrication,
                    zone: zone.id,
                    message: layer_message(
                        view,
                        authored,
                        zone.layer,
                        format!(
                            "Filled copper cannot be written to Gerber at {}: {} Fabrication export refuses this zone until the fill here changes.{}",
                            refusal.location(),
                            refusal.reason,
                            super::fabrication::min_width_advice(authored.options.min_width_nm)
                        ),
                    ),
                    at: refusal.at,
                    items: Vec::new(),
                    measure: None,
                });
            }
        }
    }
    Ok(problems)
}

/// Reuse the displayed pour during a drag. Object indices and roots refer to the new pose,
/// so rebuild contacts rather than inheriting any old pad or carried-track connections.
pub(super) fn preview_copper(view: BoardView<'_>, ready: &Fill) -> Result<Copper, String> {
    let (geometry, copper, members) = BoardGeometry::try_with_physical_islands(view)?;
    // Direct pad contacts need no persistent zone-net lookup on a zero-zone fill.
    let membership = if ready.zones.is_empty() { BTreeMap::new() } else { persistent_memberships(view)? };
    let mut fill = Fill { board: view.target, zones: ready.zones.clone(), problems: Vec::new(), copper, members, island_components: Vec::new() };
    for zone in &mut fill.zones {
        for island in &mut zone.islands {
            island.contacts.clear();
            for (node, object) in geometry.items.iter().enumerate() {
                if let [net] = geometry.fill_intended_nets(node)
                    && membership.get(net) == Some(&Some(zone.net))
                    && object.layers.contains(&zone.layer)
                    && island_contacts_copper(&island.region, object)?
                {
                    island.contacts.push(node);
                }
            }
        }
    }
    join_contacts(&geometry.members, |node| geometry.items[node].island, &mut fill, None)?;
    Ok(fill.copper)
}

/// Merge physical roots through actual retained fill regions, including overlaps between
/// zones. Each region is its own node; sharing a zone UUID alone never joins disconnected islands.
fn join_contacts(members: &[Vec<usize>], island_of: impl Fn(usize) -> usize, fill: &mut Fill, canceled: Option<&AtomicBool>) -> Result<(), String> {
    let islands: Vec<_> = fill.zones.iter().flat_map(|z| z.islands.iter().map(move |i| (z, i))).collect();
    let base = fill.members.len();
    let mut parent: Vec<_> = (0..base + islands.len()).collect();
    /// Path compression belongs to this disposable result, never the model or saved copper.
    fn find(parent: &mut [usize], i: usize) -> usize {
        if parent[i] != i {
            parent[i] = find(parent, parent[i]);
        }
        parent[i]
    }
    /// Join only roots supported by represented physical material.
    fn join(parent: &mut [usize], a: usize, b: usize) {
        let (a, b) = (find(parent, a), find(parent, b));
        parent[b] = a;
    }
    // Preserve existing direct-pad physical contacts as well as legacy routed roots. The
    // fill's node membership can then serve the same short checker without a second contact pass.
    for nodes in members {
        if let Some(first) = nodes.first() {
            for other in &nodes[1..] {
                join(&mut parent, island_of(*first), island_of(*other));
            }
        }
    }
    for (index, (_, island)) in islands.iter().enumerate() {
        for object in &island.contacts {
            let root = island_of(*object);
            if root >= base {
                return Err("zone island contact has no physical copper root".into());
            }
            join(&mut parent, base + index, root);
        }
    }
    for i in 0..islands.len() {
        for j in i + 1..islands.len() {
            check_cancel(canceled)?;
            if islands[i].0.layer == islands[j].0.layer
                && !clip(&islands[i].1.region, &islands[j].1.region, Operation::Intersection)
                    .map_err(|err| format!("Join zones {} and {}: {err}", islands[i].0.id, islands[j].0.id))?
                    .is_empty()
            {
                join(&mut parent, base + i, base + j);
            }
        }
    }
    let roots: Vec<_> = (0..base).map(|i| find(&mut parent, i)).collect();
    let mut canonical = BTreeMap::new();
    for root in &roots {
        let next = canonical.len();
        canonical.entry(*root).or_insert(next);
    }
    // Read the partition that already defined canonical copper, without another contact pass.
    // Floating IDs are assigned in retained-island order only for roots absent from that partition.
    let mut floating = BTreeMap::new();
    let mut next_island = base;
    fill.island_components = fill
        .zones
        .iter()
        .map(|zone| {
            zone.islands
                .iter()
                .map(|_| {
                    let root = find(&mut parent, next_island);
                    next_island += 1;
                    if let Some(&id) = canonical.get(&root) {
                        IslandComponent::Copper(id)
                    } else {
                        let next = floating.len();
                        IslandComponent::Floating(*floating.entry(root).or_insert(next))
                    }
                })
                .collect()
        })
        .collect();
    for value in
        fill.copper.pads.values_mut().chain(fill.copper.tracks.values_mut()).chain(fill.copper.vias.values_mut()).chain(fill.copper.arcs.values_mut())
    {
        *value = canonical[&roots[*value]];
    }
    let mut merged = vec![Vec::new(); canonical.len()];
    for (index, nodes) in std::mem::take(&mut fill.members).into_iter().enumerate() {
        merged[canonical[&roots[index]]].extend(nodes);
    }
    for nodes in &mut merged {
        nodes.sort_unstable();
    }
    fill.members = merged;
    Ok(())
}

/// Cancellation is an unavailable result, never a successfully empty pour.
fn check_cancel(canceled: Option<&AtomicBool>) -> Result<(), String> {
    if is_canceled(canceled) { Err("Zone fill canceled.".into()) } else { Ok(()) }
}

/// A worker's cancellation flag stays set for the rest of the job.
fn is_canceled(canceled: Option<&AtomicBool>) -> bool {
    canceled.is_some_and(|flag| flag.load(Ordering::Acquire))
}

#[cfg(test)]
mod class_edge_tests;
#[cfg(test)]
mod class_thermal_tests;
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FillBatchTrace {
    max_zone_group: usize,
    off_thread_zones: usize,
    max_inner_workers: usize,
}

#[cfg(test)]
thread_local! {
    static FILL_WORKER_REQUEST: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    static FILL_BATCH_TRACE: std::cell::Cell<Option<FillBatchTrace>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(super) mod tests;

/// Check the current analytic fill against diagnostic thresholds and source contours. A
/// stricter check never regenerates the material with different geometry or effective rules.
pub(super) fn diagnostics(view: BoardView<'_>, geometry: &BoardGeometry, rules: super::rules::Values) -> Vec<Problem> {
    if view.zones().is_empty() {
        return Vec::new();
    }
    diagnostics_with_fill_with_workers(view, geometry, rules, 1).1
}

/// Either dilation direction establishes the same pair clearance. Fall back
/// to offsetting the other member when a concave clipped loop cannot be offset.
fn tighter_zone_violation(a: &Regions, b: &Regions, clearance_nm: i64) -> Result<bool, String> {
    if let (Some(x), Some(y)) = (a.bounds_nm(), b.bounds_nm())
        && !near(x, y, clearance_nm as f64 + cuts::BOUND_RESERVE_NM)
    {
        return Ok(false);
    }
    let intersects = |within: &Regions, offsetting: &Regions| {
        let grown = offsetting.offset(clearance_nm).map_err(|e| format!("Could not expand a plane for clearance checking: {e}"))?;
        clip(within, &grown, Operation::Intersection)
            .map(|overlap| !overlap.is_empty())
            .map_err(|e| format!("Could not compare the expanded planes: {e}"))
    };
    intersects(b, a).or_else(|first| intersects(a, b).map_err(|second| format!("{first} / {second}")))
}

/// Keep analytic findings and the corresponding physical connectivity in one captured result.
/// A failed fill yields an unavailable-zone finding and no conductive fallback material. Each
/// retained island also goes through fabrication's Gerber contour conversion in the placement
/// origin's frame; an island export would refuse becomes a [`ProblemKind::Fabrication`]
/// finding at the offending feature or the centre of the island's bounds.
pub(super) fn diagnostics_with_fill(view: BoardView<'_>, geometry: &BoardGeometry, rules: super::rules::Values) -> (Option<Arc<Fill>>, Vec<Problem>) {
    diagnostics_with_fill_with_workers(view, geometry, rules, super::parallel::default_worker_count())
}

/// [`diagnostics_with_fill`] using at most `workers` native threads on a fill cache miss.
pub(super) fn diagnostics_with_fill_with_workers(
    view: BoardView<'_>,
    geometry: &BoardGeometry,
    rules: super::rules::Values,
    workers: usize,
) -> (Option<Arc<Fill>>, Vec<Problem>) {
    if view.zones().is_empty() {
        return (view.filled_zones().and_then(Result::ok), Vec::new());
    }
    match view.fill_for_check_with_workers(workers) {
        Ok(fill) => {
            let problems = diagnostics_for_fill(view, geometry, rules, &fill);
            (Some(fill), problems)
        }
        Err(message) => (None, unavailable(view, message)),
    }
}

/// Check the fill already captured by the caller. This never reads, claims or populates a
/// live fill slot, and it keeps a diagnostic failure distinct from absent conductive copper.
/// Each zone's copper is held to the board-edge clearance of its own net: the requested rule or
/// the net's larger class rule. Copper nearer the board edge than that is a board-edge finding;
/// an older pour that already keeps the distance is accepted.
pub(super) fn diagnostics_for_fill(view: BoardView<'_>, geometry: &BoardGeometry, rules: super::rules::Values, fill: &Fill) -> Vec<Problem> {
    let inspect = || -> Result<Vec<Problem>, String> {
        let mut problems = fill.problems.clone();
        // A successful, source-matched pour has already applied the authoring clearance
        // and edge inset, including the numerical reserve. Recheck curved edges even at
        // the authored rule, independently of the polygon used to construct the pour.
        let authored_rules = view.effective_rules().values;
        let objects = if rules.clearance_nm > authored_rules.clearance_nm { obstacles(view, geometry)? } else { Vec::new() };
        let needs_outline = view.authored_outline().into_iter().chain(view.footprint_outline()).any(|d| !d.arcs.is_empty() || !d.closed);
        let outline = needs_outline.then(|| view.outline_edges());
        let curved = outline.as_ref().is_some_and(super::drc::Outline::has_curved_contours);
        let has_open = outline.as_ref().is_some_and(super::drc::Outline::has_open_edges);
        let (curved_outline, open_outline) = (outline.as_ref().filter(|_| curved), outline.as_ref().filter(|_| has_open));
        // Inset boards for the straight-edge recheck, one for each distinct required clearance.
        let mut insets = BTreeMap::new();
        // Fabrication writes pours in the placement origin's frame unless an output setup names
        // another origin; rounding to the file's 1 nm grid differs between frames only at
        // half-nanometre ties.
        let frame = view.placement_origin().map_or(super::origin::Frame::BOARD_ZERO, |origin| origin.frame());
        for (index, zone) in fill.zones.iter().enumerate() {
            let authored = view.zones().iter().find(|z| z.id == zone.id && z.on_layer(zone.layer)).ok_or("Missing authored fill zone")?;
            let edge_nm = super::class_rules::zone_edge_clearance_nm(view, zone.net, rules.edge_clearance_nm);
            // The pour already kept its own edge clearance from straight closed edges.
            let inset =
                if !curved && edge_nm > zone.edge_clearance_nm { Some(recheck_inset(view, outline.as_ref(), &mut insets, edge_nm)?) } else { None };
            for island in &zone.islands {
                let violates_edge = island_violates_edge(&island.region, edge_nm, curved_outline, open_outline, inset)?;
                if violates_edge {
                    problems.push(Problem {
                        kind: ProblemKind::BoardEdge,
                        zone: zone.id,
                        message: layer_message(view, authored, zone.layer, "Filled copper violates the board-edge clearance.".into()),
                        at: authored.points[0],
                        items: Vec::new(),
                        measure: None,
                    });
                }
                // Check in the same deterministic priority order used to build the cuts.
                // Expanding the earlier plane also avoids offsetting a more complex low-priority
                // island that was already carved around that plane.
                for other in fill.zones.iter().skip(index + 1).filter(|other| other.net != zone.net && other.layer == zone.layer) {
                    let guaranteed = zone.clearance_nm.max(other.clearance_nm);
                    if rules.clearance_nm <= guaranteed - CLEARANCE_RESERVE_NM {
                        continue;
                    }
                    for foreign in &other.islands {
                        if tighter_zone_violation(&island.region, &foreign.region, rules.clearance_nm)? {
                            problems.push(Problem {
                                kind: ProblemKind::Clearance,
                                zone: zone.id,
                                message: layer_message(view, authored, zone.layer, "Filled copper violates another zone's clearance.".into()),
                                at: authored.points[0],
                                items: vec![other.id.to_string()],
                                measure: None,
                            });
                        }
                    }
                }
                // Check the same island conversion export uses in this frame.
                if let Err(refusal) = super::fabrication::check_pour_island(&island.region, frame) {
                    problems.push(Problem {
                        kind: ProblemKind::Fabrication,
                        zone: zone.id,
                        message: layer_message(
                            view,
                            authored,
                            zone.layer,
                            format!(
                                "Filled copper cannot be written to Gerber at {}: {} Fabrication export refuses this zone until the fill here changes.{}",
                                refusal.location(),
                                refusal.reason,
                                super::fabrication::min_width_advice(authored.options.min_width_nm)
                            ),
                        ),
                        at: refusal.at,
                        items: Vec::new(), measure: None
                    });
                }
                let bounds = island.region.bounds_nm().ok_or("Retained island has no bounds.")?;
                for other in objects.iter().filter(|o| o.net != Some(zone.net) && o.object.layers.contains(&zone.layer)) {
                    let guaranteed = other.clearance_nm.max(zone.clearance_nm - CLEARANCE_RESERVE_NM);
                    if rules.clearance_nm > guaranteed
                        && near(bounds, other.object.contour.bounds(), rules.clearance_nm as f64 + cuts::BOUND_RESERVE_NM)
                        && intersects_copper(&island.region, &other.object.contour, rules.clearance_nm)
                            .map_err(|e| format!("Could not check clearance to {}: {e}", other.object.name))?
                    {
                        problems.push(Problem {
                            kind: ProblemKind::Clearance,
                            zone: zone.id,
                            message: layer_message(view, authored, zone.layer, "Filled copper violates another net's clearance.".into()),
                            at: other.object.at,
                            items: vec![other.object.name.clone()],
                            measure: None,
                        });
                    }
                }
            }
        }
        Ok(problems)
    };
    inspect().unwrap_or_else(|message| unavailable(view, message))
}

/// Associate a valid-source calculation failure with authored zone intent, without inventing copper.
/// A failure that one zone caused, such as a hatch grid too fine for it, starts with that zone's
/// `Zone <id>` prefix and is reported on that zone, so the finding leads to the zone to fix; any
/// other failure is reported on the first zone.
pub(super) fn unavailable(view: BoardView<'_>, message: String) -> Vec<Problem> {
    let named = message.strip_prefix("Zone ").and_then(|rest| rest.get(..36)).and_then(|id| Uuid::parse_str(id).ok());
    let zones = view.zones();
    named
        .and_then(|id| zones.iter().find(|zone| zone.id == id))
        .or_else(|| zones.first())
        .map(|zone| vec![Problem { kind: ProblemKind::Unavailable, zone: zone.id, message, at: zone.points[0], items: Vec::new(), measure: None }])
        .unwrap_or_default()
}
