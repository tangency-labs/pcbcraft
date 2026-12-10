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
use pcbcraft_geometry::planar::{DisplayMesh, Operation, Regions};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

mod arcs;
mod cache;
pub(in crate::board) mod coverage;
mod cuts;
pub(crate) mod inspect;
pub(crate) mod reference;
mod templates;
pub mod worker;
pub(super) use cache::CheckerFill;
pub use cache::FillJob;
pub(crate) use cache::{Cache, CapturedZoneFill, Observation as FillObservation, SlotStamp};
use cuts::{Cuts, near};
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
    /// A pad, via or track the editor connects through a zone island that the zone's minimum
    /// width trim separates from the island's other contacts in the fabricated copper; located
    /// at the contact, which the problem's items name.
    FabricationTrimDisconnects,
}

/// An explicit zone problem; unavailable copper is never an empty successful fill.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Problem {
    pub kind: ProblemKind,
    pub zone: Uuid,
    pub message: String,
    pub at: Point,
    pub items: Vec<String>,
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
    /// Touches no pad, via or track of the zone's net.
    Unconnected,
    /// No part of the island is as wide as the zone's minimum width. Only fabrication output
    /// trims to that width, so a stored fill never reports this reason.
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

/// One complete derived result for one immutable board input. Snapshot authority lives in
/// the job/cache owner, so the result cannot keep a project/cache reference cycle alive.
#[derive(Clone, Debug)]
pub struct Fill {
    pub board: BoardTarget,
    pub zones: Vec<ZoneFill>,
    pub problems: Vec<Problem>,
    pub copper: Copper,
    pub(crate) members: Vec<Vec<usize>>,
    island_components: Vec<Vec<IslandComponent>>,
}

impl Fill {
    /// Return the completed graph component at these positions in `zones` and `ZoneFill::islands`.
    /// Missing positions and browser v1 results, which do not carry this partition, return `None`.
    pub fn island_component(&self, zone: usize, island: usize) -> Option<IslandComponent> {
        self.island_components.get(zone)?.get(island).copied()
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
    clearance_nm: i64,
}

/// Convert the existing physical core plus radius, without approximating pad shapes a second
/// time or rounding odd copper widths. All generation and contact checks call this adapter.
fn region(contour: &Contour, margin: i64) -> Result<Regions, String> {
    if let Some(material) = contour.resolved_regions() {
        if material.is_empty() {
            return Err("Compound material could not be placed in the board coordinate range.".into());
        }
        return if margin == 0 { Ok(material.clone()) } else { material.offset_line_arc(margin).map_err(|e| e.to_string()) };
    }
    contour.planar_region(|p| [p.x_nm, p.y_nm], margin).map_err(|e| e.to_string())
}

/// Test the actual copper boundary, including a circular track's authored end cap.
pub(super) fn intersects_copper(island: &Regions, contour: &Contour, margin: i64) -> Result<bool, String> {
    if let Some(arc) = contour.arc_geometry() {
        return arcs::intersects(island, arc, margin);
    }
    Ok(!clip(island, &region(contour, margin)?, Operation::Intersection)?.is_empty())
}

/// Use an anchor or compact contour where available. Resolved profiles require a material intersection and propagate geometry errors.
fn island_contacts_copper(island: &Regions, object: &Object) -> Result<bool, String> {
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

/// Clip without translating a kernel refusal into empty material.
fn clip(a: &Regions, b: &Regions, operation: Operation) -> Result<Regions, String> {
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
            Obstacle { object, net, pad, process, through_hole, clearance_nm }
        })
        .collect())
}

/// Resolve the same closed components and nested cutouts used by DRC and fabrication.
fn board_region(view: BoardView<'_>) -> Result<Regions, String> {
    let (stock, _) = view.outline_edges().closed_material()?;
    if stock.is_empty() {
        return Err("Zone fill needs a closed Board Outline.".into());
    }
    Ok(stock)
}

/// Keep the simple-polygon fast path for zones with no internal cutouts.
pub(super) fn zone_material(zone: &Zone) -> Result<Regions, String> {
    if zone.holes.is_empty() {
        return Regions::polygon(&zone.points.iter().map(|point| [point.x_nm, point.y_nm]).collect::<Vec<_>>()).map_err(|e| e.to_string());
    }
    super::zones::material(&zone.points, &zone.holes)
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

struct ZoneSources<'a> {
    objects: &'a [Obstacle],
    footprint_keepouts: &'a [PourKeepout],
}

/// Generate one zone on one of its copper layers, `(zone, layer)`, against an immutable board
/// and already completed higher-priority fills. Only copper, keepouts and zones on `layer` take
/// part. Equal-priority foreign outlines receive mutual clearance, avoiding a UUID-order winner.
fn zone_fill(
    view: BoardView<'_>,
    (zone, layer): (&Zone, Uuid),
    inset: &Regions,
    sources: &ZoneSources<'_>,
    fill: &mut Fill,
    memo: &Memo,
    canceled: Option<&AtomicBool>,
) -> Result<ZoneFill, String> {
    let ZoneSources { objects, footprint_keepouts } = *sources;
    let rules = view.effective_rules().values;
    let clearance = zone.options.clearance_nm.unwrap_or(rules.clearance_nm).max(rules.clearance_nm) + CLEARANCE_RESERVE_NM;
    let outline = zone_material(zone)?;
    let base = clip(&outline, inset, Operation::Intersection).map_err(|err| format!("clip zone to board: {err}"))?;
    let bounds = base.bounds_nm();
    let mut cuts = Vec::new();
    for keepout in view.pour_keepouts().iter().chain(footprint_keepouts).filter(|area| area.layers.contains(&layer)) {
        check_cancel(canceled)?;
        let region = super::zones::material(&keepout.points, &keepout.holes).map_err(|e| format!("{}: {e}", keepout.name))?;
        if bounds.zip(region.bounds_nm()).is_some_and(|(stock, exclusion)| near(stock, exclusion, cuts::BOUND_RESERVE_NM)) {
            cuts.push(Keepout::plane(region));
        }
    }
    for other in objects.iter().filter(|o| o.object.layers.contains(&layer) && o.net != Some(zone.net)) {
        check_cancel(canceled)?;
        let margin = clearance.max(other.clearance_nm + CLEARANCE_RESERVE_NM);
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
    for other in fill.zones.iter().filter(|other| other.layer == layer && other.net != zone.net && !peer_ids.contains(&other.id)) {
        for island in &other.islands {
            check_cancel(canceled)?;
            let margin = clearance.max(other.clearance_nm);
            if let (Some(base), Some(foreign)) = (bounds, island.region.bounds_nm())
                && !near(base, foreign, margin as f64 + cuts::BOUND_RESERVE_NM)
            {
                continue;
            }
            let expanded = island.region.offset(margin).map_err(|e| format!("expanding zone {} for clearance: {e}", other.id))?;
            cuts::add_plane(&mut cuts, expanded, canceled)?;
        }
    }
    for other in peers {
        check_cancel(canceled)?;
        let polygon = zone_material(other)?;
        let pair_clearance = clearance.max(other.options.clearance_nm.unwrap_or(rules.clearance_nm) + CLEARANCE_RESERVE_NM);
        cuts.push(Keepout::plane(polygon.offset(pair_clearance).map_err(|e| e.to_string())?));
    }
    check_cancel(canceled)?;
    let mut thermals = Vec::new();
    let mut thermal_pads = Vec::new();
    let scope =
        objects.iter().enumerate().filter(|(_, obstacle)| obstacle.net == Some(zone.net) && obstacle.object.layers.contains(&layer) && obstacle.pad);
    for (index, pad) in scope {
        let (connection, thermal_gap, spoke_width) = pad.process.resolve(&zone.options, pad.through_hole);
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
        let (cuts, spokes) = templates::thermal_cuts(&base, cuts, &thermals, memo, canceled)?;
        // Only a removed island can lower a count, and only removal needs the prepared pads.
        let thermals = (zone.options.min_island_area_nm2 > 0).then_some(thermals);
        thermal_diagnostics = Some((thermal_pads, thermals, spokes));
        cuts
    };
    let material = cuts.subtract_zone_clearances(base, canceled).map_err(|err| format!("subtract clearances: {err}"))?;
    let mut result = ZoneFill { id: zone.id, net: zone.net, layer, islands: Vec::new(), dropped: 0, removed: Vec::new(), clearance_nm: clearance };
    // The zone's minimum width is not applied here: interactive refill keeps the fill as
    // computed, and fabrication output and its design-check preflight trim each island with
    // [`open_to_width`] on the geometry they write or check.
    let mut removed_pad_contacts = BTreeSet::new();
    for island in material.islands() {
        check_cancel(canceled)?;
        let mut contacts = Vec::new();
        let bounds = island.bounds_nm().ok_or("Retained island has no bounds.")?;
        // Foreign and unknown copper were removed with positive clearance before the
        // thermal step. Every accepted spoke is clipped to that same safe material.
        for (index, object) in objects.iter().enumerate().filter(|(_, o)| {
            o.net == Some(zone.net) && o.object.layers.contains(&layer) && near(bounds, o.object.contour.bounds(), cuts::BOUND_RESERVE_NM)
        }) {
            check_cancel(canceled)?;
            if island_contacts_copper(&island, &object.object)? {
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
                fill.problems.push(Problem {
                    kind: ProblemKind::RemovedIslandPads,
                    zone: zone.id,
                    message: layer_message(view, zone, layer, "Minimum-area island removal disconnected pads.".into()),
                    at: zone.points[0],
                    items,
                });
            }
        } else if zone.options.remove_unconnected_islands && contacts.is_empty() {
            // No same-net pad, via or track touches this island, so it cannot carry the net.
            result.dropped += 1;
            result.removed.push(RemovedIsland { reason: RemovalReason::Unconnected, area_nm2, bounds_nm: bounds });
        } else {
            let mesh = island.display_mesh(5_000).map_err(|e| e.to_string())?;
            result.islands.push(Island { region: island, mesh, contacts });
        }
    }
    if let Some((pads, thermals, mut spokes)) = thermal_diagnostics {
        if let Some(thermals) = thermals.filter(|_| !removed_pad_contacts.is_empty()) {
            templates::recount_retained_spokes(&thermals, &pads, &mut spokes, &removed_pad_contacts, &result.islands, canceled)?;
        }
        starved_thermals(view, (zone, layer), pads.into_iter().map(|index| &objects[index]).zip(spokes), fill);
    }
    Ok(result)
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
/// The stored fill is never opened: fabrication export and the design check's export preflight
/// call this on each retained island, so both see the same trimmed copper.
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
    let mut kept = Vec::new();
    let mut removed = Vec::new();
    for island in material.islands() {
        let mut attempt = 0;
        let opened = loop {
            match open_island(&island, radius - attempt * OPENING_RETRY_STEP_NM, canceled) {
                Ok(opened) => break opened,
                Err(error) if error.retry && attempt < OPENING_RETRIES => attempt += 1,
                Err(error) => return Err(error.message),
            }
        };
        if opened.is_empty() {
            let area_nm2 = island.area().map_err(|e| e.to_string())?.value_nm2;
            let bounds_nm = island.bounds_nm().ok_or("Removed island has no bounds.")?;
            removed.push(RemovedIsland { reason: RemovalReason::MinimumWidth, area_nm2, bounds_nm });
        } else {
            kept.extend(opened.islands());
        }
    }
    Ok((kept, removed))
}

/// The copper fabrication output writes for one retained island of a zone whose minimum width
/// is `width_nm`: the island itself, borrowed, when the width is 0; otherwise the pieces of its
/// opening by [`open_to_width`], which may be several (a cut neck) or none (an island with no
/// part that wide). Export and the design check's export preflight both call this, so they
/// check and write the same copper; the stored fill and the editor keep the untrimmed island.
///
/// # Errors
/// Returns the offset kernel's refusal; no partially trimmed copper is returned.
pub(crate) fn fabrication_copper(island: &Regions, width_nm: i64) -> Result<std::borrow::Cow<'_, [Regions]>, String> {
    if width_nm == 0 {
        return Ok(std::borrow::Cow::Borrowed(std::slice::from_ref(island)));
    }
    let (pieces, _) = open_to_width(island, width_nm, None).map_err(|error| format!("Could not trim zone copper to its minimum width: {error}"))?;
    Ok(std::borrow::Cow::Owned(pieces))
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
    clip(&grown, island, Operation::Intersection).map_err(kernel)
}

/// Report each pad that some but too few spokes reach. A pad that no spoke reaches gets no
/// copper from this zone, so the ratsnest, not this check, shows whether it is connected.
/// A multi-layer zone reports per layer, naming `layer` in the message as other fill problems do.
fn starved_thermals<'a>(view: BoardView<'_>, (zone, layer): (&Zone, Uuid), pads: impl IntoIterator<Item = (&'a Obstacle, usize)>, fill: &mut Fill) {
    for (pad, found) in pads {
        if (1..MIN_THERMAL_SPOKES).contains(&found) {
            fill.problems.push(Problem {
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
            });
        }
    }
}

/// Compute from one immutable snapshot. The scheduled job calls this outside the UI thread;
/// any geometric failure leaves the entire result unavailable and all authored data unchanged.
pub fn compute(view: BoardView<'_>) -> Result<Arc<Fill>, String> {
    compute_cancellable(view, None, &mut |_| {})
}

/// Worker calculation samples cancellation before preparation and between indivisible kernel
/// operations. Aborted calculations return no partial physical connectivity or display mesh.
fn compute_cancellable(view: BoardView<'_>, canceled: Option<&AtomicBool>, report: &mut dyn FnMut(usize)) -> Result<Arc<Fill>, String> {
    check_cancel(canceled)?;
    view.require_pad_group_drc_support()?;
    view.require_no_teardrops()?;
    let (geometry, copper, members) = BoardGeometry::try_with_physical_islands(view)?;
    let root = |node: usize| geometry.items[node].island;
    let objects = obstacles(view, &geometry)?;
    let mut fill = Fill { board: view.target, zones: Vec::new(), problems: Vec::new(), copper, members, island_components: Vec::new() };
    if view.zones().is_empty() {
        join_contacts(&geometry.members, root, &mut fill, canceled)?;
        return Ok(Arc::new(fill));
    }
    use super::footprint_rule_area::Restriction;
    let footprint_keepouts: Vec<_> =
        super::footprint_rule_area::placed(view, |area| area.disallow.contains(&Restriction::Pours))?.into_iter().map(|placed| placed.area).collect();
    let sources = ZoneSources { objects: &objects, footprint_keepouts: &footprint_keepouts };
    let board = board_region(view)?;
    let inset = std::cell::OnceCell::new();
    let memo = view.project().zone_geometry_memo();
    let mut zones: Vec<_> = view.zones().iter().collect();
    zones.sort_by_key(|z| (std::cmp::Reverse(z.options.priority), z.id));
    let names = crate::nets::NetNames::new(view.project());
    for (index, zone) in zones.into_iter().enumerate() {
        check_cancel(canceled)?;
        if view.project().zone_net_state(zone.net) != "active" {
            fill.problems.push(Problem {
                kind: ProblemKind::NetUnavailable,
                zone: zone.id,
                message: format!("Zone net is {}.", names.inactive_detail(zone.net)),
                at: zone.points[0],
                items: Vec::new(),
            });
        } else {
            let inset = inset
                .get_or_init(|| {
                    let edge = view.effective_rules().values.edge_clearance_nm + CLEARANCE_RESERVE_NM;
                    board.offset(-edge).map_err(|e| e.to_string())
                })
                .as_ref()
                .map_err(Clone::clone)?;
            // Each layer is an independent fill of the shared outline; a later layer sees the
            // earlier layers only through `fill.zones`, which `zone_fill` filters by layer.
            for &layer in &zone.layers {
                let result = zone_fill(view, (zone, layer), inset, &sources, &mut fill, &memo, canceled).map_err(|err| {
                    if zone.layers.len() > 1 { format!("Zone {} on layer {layer}: {err}", zone.id) } else { format!("Zone {}: {err}", zone.id) }
                })?;
                fill.zones.push(result);
            }
        }
        report(index + 1);
    }
    join_contacts(&geometry.members, root, &mut fill, canceled)?;
    Ok(Arc::new(fill))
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
    if canceled.is_some_and(|flag| flag.load(Ordering::Acquire)) { Err("Zone fill canceled.".into()) } else { Ok(()) }
}

#[cfg(test)]
pub(super) mod tests;

/// Check the current analytic fill against diagnostic thresholds and source contours. A
/// stricter check never regenerates the material with different geometry or effective rules.
pub(super) fn diagnostics(view: BoardView<'_>, geometry: &BoardGeometry, rules: super::rules::Values) -> Vec<Problem> {
    if view.zones().is_empty() {
        return Vec::new();
    }
    diagnostics_with_fill(view, geometry, rules).1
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
/// retained island, trimmed to its zone's minimum width as export trims it, also goes through
/// fabrication's Gerber contour conversion in the placement origin's frame; copper export would
/// refuse becomes a [`ProblemKind::Fabrication`] finding at the offending feature or the centre
/// of the piece's bounds.
pub(super) fn diagnostics_with_fill(view: BoardView<'_>, geometry: &BoardGeometry, rules: super::rules::Values) -> (Option<Arc<Fill>>, Vec<Problem>) {
    if view.zones().is_empty() {
        return (view.filled_zones().and_then(Result::ok), Vec::new());
    }
    match view.fill_for_check() {
        Ok(fill) => {
            let problems = diagnostics_for_fill(view, geometry, rules, &fill);
            (Some(fill), problems)
        }
        Err(message) => (None, unavailable(view, message)),
    }
}

/// Check the fill already captured by the caller. This never reads, claims or populates a
/// live fill slot, and it keeps a diagnostic failure distinct from absent conductive copper.
/// Runs [`FillCheck`] to completion in one call.
pub(super) fn diagnostics_for_fill(view: BoardView<'_>, geometry: &BoardGeometry, rules: super::rules::Values, fill: &Arc<Fill>) -> Vec<Problem> {
    let mut check = FillCheck::new(view, geometry, rules, fill.clone());
    while !check.step(view, geometry, usize::MAX) {}
    check.finish(view)
}

/// Zone diagnostics of one captured fill, resumable between islands so a design check can
/// yield, and be dropped, between the minimum-width trims of fabrication's export check.
///
/// [`FillCheck::new`] runs the geometric checks at once; each [`FillCheck::step`] then runs
/// the export check on islands in zone order, and a final unit checks that the trimmed copper
/// keeps every contact connected ([`trim_disconnects`]). The check owns its fill, trimmed
/// pieces and findings only: dropping it before [`FillCheck::finish`] discards them and
/// changes nothing else. The first error ends the check, and `finish` then reports the zones
/// unavailable instead of a partial set of findings, as the complete check always did.
pub(super) struct FillCheck {
    fill: Arc<Fill>,
    problems: Vec<Problem>,
    failure: Option<String>,
    /// Zone and island index of every retained island, in check order.
    units: Vec<(usize, usize)>,
    /// The pieces export writes for each island of each zone; `None` when written as stored.
    trimmed: Vec<Vec<Option<Vec<Regions>>>>,
    next: usize,
    frame: super::origin::Frame,
}

impl FillCheck {
    /// Run the geometric zone checks of `fill` against `rules` and queue its islands for the
    /// export check. A kernel refusal is kept and reported by [`FillCheck::finish`].
    pub(super) fn new(view: BoardView<'_>, geometry: &BoardGeometry, rules: super::rules::Values, fill: Arc<Fill>) -> Self {
        let units = fill.zones.iter().enumerate().flat_map(|(zone, fill)| (0..fill.islands.len()).map(move |island| (zone, island))).collect();
        let trimmed = fill.zones.iter().map(|zone| vec![None; zone.islands.len()]).collect();
        // Fabrication writes pours in the placement origin's frame unless an output setup names
        // another origin; rounding to the file's 1 nm grid differs between frames only at
        // half-nanometre ties.
        let frame = view.placement_origin().map_or(super::origin::Frame::BOARD_ZERO, |origin| origin.frame());
        let (problems, failure) = match geometric_problems(view, geometry, rules, &fill) {
            Ok(problems) => (problems, None),
            Err(message) => (Vec::new(), Some(message)),
        };
        Self { fill, problems, failure, units, trimmed, next: 0, frame }
    }

    /// The number of units the export check visits: every island, then the connection check.
    pub(super) fn units(&self) -> usize {
        self.units.len() + 1
    }

    /// The number of units already checked.
    pub(super) fn completed(&self) -> usize {
        self.next
    }

    /// The captured fill these diagnostics describe.
    pub(super) fn fill(&self) -> &Arc<Fill> {
        &self.fill
    }

    /// Export-check up to `budget` units, stopping early after an island whose zone has a
    /// minimum width, because that trim is the expensive, indivisible unit, and before the
    /// final connection check. Returns true once every unit is done or one failed; a zero
    /// budget does no work.
    pub(super) fn step(&mut self, view: BoardView<'_>, geometry: &BoardGeometry, budget: usize) -> bool {
        let mut checked = 0;
        // A trimmed island ends the call, so the connection check, the next unit, also starts a
        // call of its own after the final island.
        let mut yielded = false;
        while self.failure.is_none() && self.next < self.units.len() && checked < budget {
            let (zone, island) = self.units[self.next];
            self.next += 1;
            checked += 1;
            match fabrication_island(view, &self.fill, zone, island, self.frame) {
                Ok((problems, pieces)) => {
                    self.problems.extend(problems);
                    let trimmed = pieces.is_some();
                    self.trimmed[zone][island] = pieces;
                    if trimmed {
                        yielded = true;
                        break;
                    }
                }
                Err(message) => self.failure = Some(message),
            }
        }
        if !yielded && self.failure.is_none() && self.next == self.units.len() && checked < budget {
            self.next += 1;
            match disconnect_problems(view, geometry, &self.fill, &self.trimmed) {
                Ok(problems) => self.problems.extend(problems),
                Err(message) => self.failure = Some(message),
            }
        }
        self.failure.is_some() || self.next > self.units.len()
    }

    /// The findings, or a single unavailable-zone finding if any check failed.
    pub(super) fn finish(self, view: BoardView<'_>) -> Vec<Problem> {
        match self.failure {
            Some(message) => unavailable(view, message),
            None => self.problems,
        }
    }
}

/// The fill's own problems plus the board-edge and clearance checks that a stricter request
/// needs beyond what the pour's cuts guaranteed.
///
/// # Errors
/// Returns a kernel refusal or a fill zone with no authored zone.
fn geometric_problems(view: BoardView<'_>, geometry: &BoardGeometry, rules: super::rules::Values, fill: &Fill) -> Result<Vec<Problem>, String> {
    let mut problems = fill.problems.clone();
    // A successful, source-matched pour has already applied the authoring clearance
    // and edge inset, including the numerical reserve. Repeat the geometric checks only
    // where a request asks for more than the corresponding cuts guaranteed.
    let authored_rules = view.effective_rules().values;
    let objects = if rules.clearance_nm > authored_rules.clearance_nm { obstacles(view, geometry)? } else { Vec::new() };
    let inset = (rules.edge_clearance_nm > authored_rules.edge_clearance_nm)
        .then(|| board_region(view)?.offset(-rules.edge_clearance_nm).map_err(|e| e.to_string()))
        .transpose()?;
    for (index, zone) in fill.zones.iter().enumerate() {
        let authored = view.zones().iter().find(|z| z.id == zone.id && z.on_layer(zone.layer)).ok_or("Missing authored fill zone")?;
        for island in &zone.islands {
            if let Some(inset) = &inset
                && !clip(&island.region, inset, Operation::Difference)?.is_empty()
            {
                problems.push(Problem {
                    kind: ProblemKind::BoardEdge,
                    zone: zone.id,
                    message: layer_message(view, authored, zone.layer, "Filled copper violates the board-edge clearance.".into()),
                    at: authored.points[0],
                    items: Vec::new(),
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
                        });
                    }
                }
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
                    });
                }
            }
        }
    }
    Ok(problems)
}

/// Fabrication's export check of one island: the copper export writes for it, trimmed to the
/// zone's minimum width, must pass the Gerber island conversion in `frame`. Returns the
/// findings and, when the zone has a minimum width, the trimmed pieces.
///
/// # Errors
/// Returns a kernel refusal, an island index outside `fill`, or a zone with no authored zone.
fn fabrication_island(
    view: BoardView<'_>,
    fill: &Fill,
    zone_index: usize,
    island_index: usize,
    frame: super::origin::Frame,
) -> Result<(Vec<Problem>, Option<Vec<Regions>>), String> {
    let zone = fill.zones.get(zone_index).ok_or("Missing fill zone")?;
    let island = zone.islands.get(island_index).ok_or("Missing fill island")?;
    let authored = view.zones().iter().find(|z| z.id == zone.id && z.on_layer(zone.layer)).ok_or("Missing authored fill zone")?;
    // Check the same copper and conversion export uses in this frame: the island trimmed to
    // the zone's minimum width, if it has one.
    let written = fabrication_copper(&island.region, authored.options.min_width_nm)?;
    let problems = written
        .iter()
        .filter_map(|piece| super::fabrication::check_pour_island(piece, frame).err())
        .map(|refusal| Problem {
            kind: ProblemKind::Fabrication,
            zone: zone.id,
            message: layer_message(
                view,
                authored,
                zone.layer,
                format!(
                    "Filled copper cannot be written to Gerber at {}: {} Fabrication export refuses this zone until the copper nearby changes.",
                    refusal.location(),
                    refusal.reason
                ),
            ),
            at: refusal.at,
            items: Vec::new(),
        })
        .collect();
    let pieces = match written {
        std::borrow::Cow::Owned(pieces) => Some(pieces),
        std::borrow::Cow::Borrowed(_) => None,
    };
    Ok((problems, pieces))
}

/// One [`ProblemKind::FabricationTrimDisconnects`] finding for each contact
/// [`trim_disconnects`] reports and each zone it blames, naming that zone's layer and minimum
/// width. When several zones are blamed for one contact, each of their findings also names the
/// other zones by UUID.
///
/// # Errors
/// Returns the errors of [`trim_disconnects`], or a blamed zone index outside `fill`.
fn disconnect_problems(
    view: BoardView<'_>,
    geometry: &BoardGeometry,
    fill: &Fill,
    trimmed: &[Vec<Option<Vec<Regions>>>],
) -> Result<Vec<Problem>, String> {
    let lost = trim_disconnects(fill, trimmed, geometry)?;
    if lost.is_empty() {
        return Ok(Vec::new());
    }
    let layers = view.layers();
    let mut problems = Vec::new();
    for contact in lost {
        for &index in &contact.zones {
            let zone = fill.zones.get(index).ok_or("Missing fill zone")?;
            let width_nm = view.zones().iter().find(|z| z.id == zone.id).map_or(0, |z| z.options.min_width_nm);
            let layer = layers.iter().find(|layer| layer.id == zone.layer).map_or_else(|| zone.layer.to_string(), |layer| layer.name.clone());
            let width = super::fabrication::mm(width_nm, 4);
            let others = other_trimmed_zones(fill, &contact.zones, index)?;
            let cut = if others.is_empty() {
                format!("Trimming the zone on {layer} to its minimum width of {width} mm cuts")
            } else {
                format!("Trimming the zone on {layer} to its minimum width of {width} mm, together with the trims of zones {others}, cuts")
            };
            problems.push(Problem {
                kind: ProblemKind::FabricationTrimDisconnects,
                zone: zone.id,
                message: format!(
                    "{cut} the copper joining {} {} at {} to the rest of its net's pours, so the fabricated copper leaves it unconnected. Fabrication export refuses this zone until the width or the copper changes.",
                    contact.kind,
                    contact.name,
                    super::fabrication::board_location(contact.at),
                ),
                at: contact.at,
                items: vec![contact.name.clone()],
            });
        }
    }
    Ok(problems)
}

/// The UUIDs of the zones in `zones` (indices into `fill`) other than `except`, joined with
/// `, `; empty when `except` is the only one.
///
/// # Errors
/// Returns an error for an index outside `fill`.
pub(super) fn other_trimmed_zones(fill: &Fill, zones: &[usize], except: usize) -> Result<String, String> {
    let ids = zones
        .iter()
        .filter(|&&index| index != except)
        .map(|&index| fill.zones.get(index).map(|zone| zone.id.to_string()).ok_or("Missing fill zone"))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ids.join(", "))
}

/// A contact of a zone net's pours that the fabrication trim separates from contacts it was
/// connected to: copper the editor counts as connected through the pours but the files do not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TrimDisconnect {
    /// Indices in the fill's zones of the zones to blame, ascending and never empty. See
    /// [`trim_disconnects`] for how they are chosen.
    pub(super) zones: Vec<usize>,
    /// The contact's copper address, as design-check findings name it: a pad's
    /// `footprint:number`, or a via's or track's UUID.
    pub(super) name: String,
    /// `pad`, `via`, `track` or `copper object`.
    pub(super) kind: &'static str,
    /// The contact's reference point in board nanometres.
    pub(super) at: Point,
}

/// The connected copper a contact belongs to without any pour: its logical island in
/// `geometry.members`, which joins routed copper and direct pad contact but not approved
/// cross-net ties, or the contact alone when no member group lists it.
type ContactRoot = (bool, usize);

/// The pieces export writes for island `island` of zone `zone`, or `None` when it writes the
/// island as stored (or the indices are outside `trimmed`).
fn written_pieces(trimmed: &[Vec<Option<Vec<Regions>>>], zone: usize, island: usize) -> Option<&[Regions]> {
    trimmed.get(zone).and_then(|islands| islands.get(island)).and_then(Option::as_deref)
}

/// The contacts the fabrication trim disconnects, decided per net over the pours of every
/// zone of that net on every layer together. `trimmed[zone][island]` holds the pieces export
/// writes for that island, or `None` when it writes the island as stored.
///
/// For each net with a trimmed island, the contacts' logical islands from `geometry` (so
/// tracks, vias, through-hole pads and direct pad contact keep their joins, across layers)
/// are grouped with the pours twice: once with the stored islands, once with the written
/// pieces. Each pour joins every contact of its island that touches it, and pours of
/// different zones on one layer join where they overlap, as the fill's connectivity does. A
/// contact is reported when it leaves the largest part (the first contact's, on a tie) of the
/// group it was in before the trim, so a split already in the stored fill is not reported.
///
/// The zones blamed for a lost contact are chosen among the trimmed zones with a pour in its
/// group before the trim. With one such zone, it is blamed. Otherwise the groups are rebuilt
/// with one zone's trim at a time: the zones whose trim alone separates the contact from the
/// largest part are blamed. When none does, the cut needs several trims together, and the
/// zones whose untrimmed copper alone would rejoin the contact are blamed; when no single zone
/// does that either, every trimmed zone of the group is. Results are in order of the first
/// blamed zone, then island and contact order.
///
/// # Errors
/// Returns a kernel refusal from a contact or overlap test, or a contact missing from
/// `geometry`.
pub(super) fn trim_disconnects(fill: &Fill, trimmed: &[Vec<Option<Vec<Regions>>>], geometry: &BoardGeometry) -> Result<Vec<TrimDisconnect>, String> {
    let item = |node: usize| geometry.items.get(node).ok_or_else(|| format!("Zone contact {node} is not in the checked copper."));
    let mut logical = vec![None; geometry.items.len()];
    for (group, nodes) in geometry.members.iter().enumerate() {
        for &node in nodes {
            if let Some(slot) = logical.get_mut(node) {
                *slot = Some(group);
            }
        }
    }
    let root = |node: usize| -> Result<ContactRoot, String> {
        item(node)?;
        Ok(logical[node].map_or((false, node), |group| (true, group)))
    };
    let is_trimmed = |zone: usize, island: usize| written_pieces(trimmed, zone, island).is_some();
    let nets: BTreeSet<Uuid> =
        fill.zones.iter().enumerate().filter(|(z, zone)| (0..zone.islands.len()).any(|i| is_trimmed(*z, i))).map(|(_, zone)| zone.net).collect();
    let mut lost = Vec::new();
    for net in nets {
        let zones: Vec<usize> = (0..fill.zones.len()).filter(|&z| fill.zones[z].net == net).collect();
        // Each contact once, with the first trimmed island's zone that touches it, else the
        // first island's zone.
        let mut contacts = BTreeMap::<usize, usize>::new();
        let mut order = Vec::new();
        for pass_trimmed in [true, false] {
            for &z in &zones {
                for (i, island) in fill.zones[z].islands.iter().enumerate() {
                    if is_trimmed(z, i) != pass_trimmed {
                        continue;
                    }
                    for &node in &island.contacts {
                        if let std::collections::btree_map::Entry::Vacant(entry) = contacts.entry(node) {
                            entry.insert(z);
                            order.push(node);
                        }
                    }
                }
            }
        }
        let (before, before_pours) = net_groups(fill, &zones, geometry, &root, |_, _| None)?;
        // The contact groups with the islands of the zones `keep` accepts written trimmed.
        let trimming = |keep: &dyn Fn(usize) -> bool| -> Result<BTreeMap<ContactRoot, usize>, String> {
            Ok(net_groups(fill, &zones, geometry, &root, |z, i| if keep(z) { written_pieces(trimmed, z, i) } else { None })?.0)
        };
        let after = trimming(&|_: usize| true)?;
        let mut by_before = BTreeMap::<usize, Vec<(usize, usize)>>::new();
        for &node in &order {
            let key = root(node)?;
            by_before.entry(before[&key]).or_default().push((node, after[&key]));
        }
        // Groups with only one zone trimmed (`true`) or every zone but one (`false`).
        let mut cached = BTreeMap::<(usize, bool), BTreeMap<ContactRoot, usize>>::new();
        for (group, members) in &by_before {
            let mut sizes = BTreeMap::<usize, usize>::new();
            for (_, after_group) in members {
                *sizes.entry(*after_group).or_default() += 1;
            }
            let largest = sizes.values().copied().max().unwrap_or_default();
            let Some(&(kept_node, kept)) = members.iter().find(|(_, after_group)| sizes[after_group] == largest) else {
                continue;
            };
            let suspects: Vec<usize> = before_pours
                .iter()
                .filter(|&&(z, i, g)| g == *group && is_trimmed(z, i))
                .map(|&(z, _, _)| z)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let kept_root = root(kept_node)?;
            for &(node, _) in members.iter().filter(|(_, after_group)| *after_group != kept) {
                let object = item(node)?;
                let lost_root = root(node)?;
                // Whether the contact is apart from the largest part with only zone `z`
                // trimmed (`alone`), or with every zone but `z` trimmed.
                let mut split = |z: usize, alone: bool| -> Result<bool, String> {
                    let groups = match cached.entry((z, alone)) {
                        std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                        std::collections::btree_map::Entry::Vacant(entry) => entry.insert(trimming(&|zone: usize| (zone == z) == alone)?),
                    };
                    Ok(groups[&lost_root] != groups[&kept_root])
                };
                let mut blamed = Vec::new();
                if suspects.len() > 1 {
                    for &z in &suspects {
                        if split(z, true)? {
                            blamed.push(z);
                        }
                    }
                    if blamed.is_empty() {
                        for &z in &suspects {
                            if !split(z, false)? {
                                blamed.push(z);
                            }
                        }
                    }
                }
                if blamed.is_empty() {
                    blamed.clone_from(&suspects);
                }
                if blamed.is_empty() {
                    blamed.push(contacts[&node]);
                }
                lost.push(TrimDisconnect {
                    zones: blamed,
                    name: object.name.clone(),
                    kind: match object.kind {
                        ObjectKind::Pad => "pad",
                        ObjectKind::Via => "via",
                        ObjectKind::Track => "track",
                        ObjectKind::Other => "copper object",
                    },
                    at: object.at,
                });
            }
        }
    }
    lost.sort_by_key(|contact| contact.zones.first().copied());
    Ok(lost)
}

/// What [`net_groups`] returns: each contact root's group, and each pour's zone index, island
/// index and group.
type NetGroups = (BTreeMap<ContactRoot, usize>, Vec<(usize, usize, usize)>);

/// Group the contacts of `zones` (one net), keyed by `root`, through their pours: each
/// island, or its pieces when `pieces` returns some, joins the contacts of that island it
/// touches, and pours of different zones on one layer join where they overlap. Returns each
/// contact root's group, and each pour's zone, island and group.
///
/// # Errors
/// Returns a kernel refusal, or the error of `root` for a contact missing from `geometry`.
fn net_groups<'a>(
    fill: &'a Fill,
    zones: &[usize],
    geometry: &BoardGeometry,
    root: &impl Fn(usize) -> Result<ContactRoot, String>,
    pieces: impl Fn(usize, usize) -> Option<&'a [Regions]>,
) -> Result<NetGroups, String> {
    /// Union-find with path compression; disposable per call.
    fn find(parent: &mut [usize], i: usize) -> usize {
        if parent[i] != i {
            parent[i] = find(parent, parent[i]);
        }
        parent[i]
    }
    let mut roots = BTreeMap::<ContactRoot, usize>::new();
    // Pour pieces: zone, island index, island, region and whether it is the stored island.
    let mut pours = Vec::<(usize, usize, &Island, &Regions, bool)>::new();
    for &z in zones {
        for (i, island) in fill.zones[z].islands.iter().enumerate() {
            for &node in &island.contacts {
                let next = roots.len();
                roots.entry(root(node)?).or_insert(next);
            }
            match pieces(z, i) {
                Some(written) => pours.extend(written.iter().map(|piece| (z, i, island, piece, false))),
                None => pours.push((z, i, island, &island.region, true)),
            }
        }
    }
    let base = roots.len();
    let mut parent: Vec<usize> = (0..base + pours.len()).collect();
    /// Merge the groups of `a` and `b`.
    fn join(parent: &mut [usize], a: usize, b: usize) {
        let (a, b) = (find(parent, a), find(parent, b));
        parent[b] = a;
    }
    for (index, (_, _, island, region, stored)) in pours.iter().enumerate() {
        for &node in &island.contacts {
            // A stored island touches all of its contacts by construction.
            if *stored || island_contacts_copper(region, &geometry.items[node])? {
                join(&mut parent, base + index, roots[&root(node)?]);
            }
        }
    }
    for i in 0..pours.len() {
        for j in i + 1..pours.len() {
            let ((zi, _, _, a, _), (zj, _, _, b, _)) = (&pours[i], &pours[j]);
            if zi == zj || fill.zones[*zi].layer != fill.zones[*zj].layer {
                continue;
            }
            let (Some(p), Some(q)) = (a.bounds_nm(), b.bounds_nm()) else { continue };
            if p[0] > q[2] || q[0] > p[2] || p[1] > q[3] || q[1] > p[3] {
                continue;
            }
            if !clip(a, b, Operation::Intersection)?.is_empty() {
                join(&mut parent, base + i, base + j);
            }
        }
    }
    let groups = roots.iter().map(|(&root, &index)| (root, find(&mut parent, index))).collect();
    let pour_groups = (0..pours.len()).map(|index| (pours[index].0, pours[index].1, find(&mut parent, base + index))).collect();
    Ok((groups, pour_groups))
}

/// Associate a valid-source calculation failure with authored zone intent, without inventing copper.
pub(super) fn unavailable(view: BoardView<'_>, message: String) -> Vec<Problem> {
    view.zones()
        .first()
        .map(|zone| vec![Problem { kind: ProblemKind::Unavailable, zone: zone.id, message, at: zone.points[0], items: Vec::new() }])
        .unwrap_or_default()
}
