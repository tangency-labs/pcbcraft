//! Fan surface pads out to inner-layer planes: one short stub and one checked through via per pad.
//!
//! Planning reads one immutable board snapshot and its prepared clearance query. Every stub and
//! via is checked against existing copper, earlier fan-outs from the same request, footprint
//! rule areas and the Board Outline before it is accepted. The result is a candidate board plus a
//! per-pad report; the copper-edit job then runs the shared contact and class-rule validation
//! and publishes it as one undo step.
use super::*;
use crate::board::{
    clearance::{ClearanceQuery, ObjectKind, ObstacleId, Overlay},
    drc::Outline,
    footprint_rule_area::Restriction,
    geometry::Contour,
    setup::LayerPurpose,
    view::BoardTarget,
    work::yield_unit,
};
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, atomic::AtomicBool},
    task::{Context, Poll, Waker},
};

mod escape;
pub(super) use escape::Drills;
pub use escape::ESCAPE_PADS;

#[cfg(test)]
mod tests;

/// Test-only observer of the fan-out's own zone fill.
#[cfg(test)]
type FillZoneHook = Option<Box<dyn FnMut(usize)>>;

#[cfg(test)]
thread_local! {
    /// Test-only observer of the fan-out's own zone fill, called on the planning thread with the
    /// count of zones filled so far.
    static FILL_ZONE_HOOK: std::cell::RefCell<FillZoneHook> = const { std::cell::RefCell::new(None) };
}

/// Zone-fill progress of [`Planner::reaches_plane`]; only tests observe it.
fn fill_progress(zones: usize) {
    #[cfg(test)]
    FILL_ZONE_HOOK.with_borrow_mut(|hook| {
        if let Some(hook) = hook {
            hook(zones);
        }
    });
    #[cfg(not(test))]
    let _ = zones;
}

/// Add a stub and a through via from each addressed pad to its net's inner-layer plane.
pub const FANOUT_PADS: &str = "pcb.fanout_pads";
/// Most pads one request may address.
pub const MAX_PADS: usize = 1024;
/// Most net names one footprint filter may list.
pub const MAX_NET_FILTER: usize = 64;
/// Distance between successive candidate via positions along one direction.
const STEP_NM: i64 = 50_000;
/// Default farthest via edge from the pad edge, beyond the minimum clearance gap.
pub const DEFAULT_REACH_NM: i64 = 1_000_000;
/// Largest accepted reach, 5 mm: at most 101 candidates per direction, so one request's
/// planning work stays bounded by the pad count.
pub const MAX_REACH_NM: i64 = 5_000_000;
/// Candidate via centers are rounded to this grid so reports and saved files stay tidy.
const GRID_NM: i64 = 1_000;

/// Which way a via may leave its pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Direction {
    /// Away from the footprint origin first, then sideways, then the outward diagonals.
    Auto,
    /// Only away from the footprint origin, along the larger axis of the pad's offset.
    Outward,
    /// Only toward -X.
    Left,
    /// Only toward +X.
    Right,
    /// Only toward -Y.
    Up,
    /// Only toward +Y.
    Down,
}

impl Direction {
    /// Accepted spellings, in catalog order.
    const NAMES: [&str; 6] = ["auto", "outward", "left", "right", "up", "down"];

    /// Parse a catalog spelling; `None` for anything else.
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "auto" => Self::Auto,
            "outward" => Self::Outward,
            "left" => Self::Left,
            "right" => Self::Right,
            "up" => Self::Up,
            "down" => Self::Down,
            _ => return None,
        })
    }
}

/// Describe the pad list for command clients.
pub(crate) fn pads_schema() -> Value {
    json!({"type":"array","minItems":1,"maxItems":MAX_PADS,"items":pad_address_schema()})
}

/// Escape picks are ordered and must name distinct pads.
pub(crate) fn escape_pads_schema() -> Value {
    let mut schema = pads_schema();
    schema["uniqueItems"] = json!(true);
    schema
}

/// Reject duplicate escape addresses before preparing the clearance query.
pub(crate) fn validate_escape_pads(value: &Value) -> Result<(), &'static str> {
    validate_pads(value)?;
    let mut seen = BTreeSet::new();
    for pad in value.as_array().into_iter().flatten() {
        if !seen.insert((pad["footprint"].as_str(), pad["pad"].as_str())) {
            return Err("name each pad once");
        }
    }
    Ok(())
}

/// Describe the direction choice for command clients.
pub(crate) fn direction_schema() -> Value {
    json!({"type":"string","enum":Direction::NAMES})
}

/// Describe a list of up to `most` net names for command clients.
pub(crate) fn nets_schema(most: usize) -> Value {
    json!({"type":"array","minItems":1,"maxItems":most,"uniqueItems":true,"items":{"type":"string","minLength":1,"maxLength":256}})
}

/// Describe the reach limit for command clients.
pub(crate) fn reach_schema() -> Value {
    json!({"type":"integer","minimum":0,"maximum":MAX_REACH_NM,"default":DEFAULT_REACH_NM})
}

/// Accept a whole number of nanometres from 0 to [`MAX_REACH_NM`].
pub(crate) fn validate_reach(value: &Value) -> Result<(), &'static str> {
    if value.as_i64().is_some_and(|reach| (0..=MAX_REACH_NM).contains(&reach)) { Ok(()) } else { Err("must be a length from 0 to 5000000 nm") }
}

/// Accept 1 to [`MAX_PADS`] strict pad addresses.
pub(crate) fn validate_pads(value: &Value) -> Result<(), &'static str> {
    match value.as_array() {
        Some(pads) if (1..=MAX_PADS).contains(&pads.len()) && pads.iter().all(|pad| pad_address(pad).is_some()) => Ok(()),
        _ => Err("must list 1 to 1024 pads, each a footprint ID and a pad number"),
    }
}

/// Accept one of [`Direction::NAMES`].
pub(crate) fn validate_direction(value: &Value) -> Result<(), &'static str> {
    value.as_str().and_then(Direction::parse).map(drop).ok_or("must be auto, outward, left, right, up or down")
}

/// Accept 1 to [`MAX_NET_FILTER`] distinct net names.
pub(crate) fn validate_nets(value: &Value) -> Result<(), &'static str> {
    if distinct_nets(value, MAX_NET_FILTER) { Ok(()) } else { Err("must list 1 to 64 distinct net names") }
}

/// Whether `value` lists 1 to `most` distinct net names of 1 to 256 characters (not bytes), as the
/// published schema counts them.
pub(crate) fn distinct_nets(value: &Value, most: usize) -> bool {
    let names: Option<Vec<&str>> = value.as_array().and_then(|names| names.iter().map(Value::as_str).collect());
    names.is_some_and(|names| {
        (1..=most).contains(&names.len())
            && names.iter().all(|name| (1..=256).contains(&name.chars().count()))
            && names.iter().collect::<BTreeSet<_>>().len() == names.len()
    })
}

/// The planned edit: a candidate board (absent for a preview, an all-or-nothing refusal or no
/// accepted pad), the identities it adds, and the reply envelope.
pub(super) struct Prepared {
    pub(super) candidate: Option<Project>,
    pub(super) added: BTreeSet<Uuid>,
    pub(super) report: Value,
}

/// Keep only the placement facts needed by explicit picks, not artwork or pad geometry.
struct PickSource {
    position: Point,
    assigned: BTreeMap<String, bool>,
}

/// Parsed request after catalog validation.
struct Request {
    sources: BTreeMap<String, PickSource>,
    pads: Vec<(String, String)>,
    direction: Direction,
    reach_nm: i64,
    width_nm: Option<i64>,
    diameter_nm: Option<i64>,
    drill_nm: Option<i64>,
    all_or_nothing: bool,
    dry_run: bool,
}

/// Resolve the addressed pads in request order. `pads` names them directly; `footprint` takes
/// every pad of that footprint in its pad order, keeping only nets named by `nets` when given
/// and, without `nets`, only pads on a net with an inner-layer zone. Exactly one of `pads` and
/// `footprint` is required, and `nets` needs `footprint`.
async fn request(view: BoardView<'_>, params: &Value, plane_pad: impl Fn(&str, &str) -> bool) -> Result<Request, CommandError> {
    let mut sources = BTreeMap::new();
    let invalid = |message: &str| CommandError::InvalidParams(message.into());
    let pads = match (params.get("pads"), params.get("footprint")) {
        (Some(pads), None) => {
            if params.get("nets").is_some() {
                return Err(invalid("`nets` filters the pads of `footprint`; list the pads instead, or give `footprint`"));
            }
            let mut seen = BTreeSet::new();
            let mut out = Vec::new();
            for pad in pads.as_array().into_iter().flatten() {
                let (footprint, number) = (pad["footprint"].as_str().unwrap_or_default(), pad["pad"].as_str().unwrap_or_default());
                yield_unit().await;
                let source = match sources.entry(footprint.to_owned()) {
                    std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        let placed = view.footprint(footprint).ok_or_else(|| CommandError::NotFound(format!("unknown footprint {footprint}")))?;
                        let assigned = placed.pads.into_iter().map(|pad| (pad.number, pad.net_membership.is_some())).collect();
                        entry.insert(PickSource { position: placed.position, assigned })
                    }
                };
                if !source.assigned.contains_key(number) {
                    return Err(CommandError::NotFound(format!("{footprint} has no pad {number}")));
                }
                if !seen.insert((footprint.to_owned(), number.to_owned())) {
                    return Err(invalid("name each pad once"));
                }
                out.push((footprint.to_owned(), number.to_owned()));
            }
            out
        }
        (None, Some(footprint)) => {
            let footprint = footprint.as_str().unwrap_or_default();
            let placed = view.footprint(footprint).ok_or_else(|| CommandError::NotFound(format!("unknown footprint {footprint}")))?;
            let nets: Option<BTreeSet<&str>> =
                params.get("nets").and_then(Value::as_array).map(|names| names.iter().filter_map(Value::as_str).collect());
            placed
                .pads
                .iter()
                .filter(|pad| match &nets {
                    Some(nets) => pad.net.as_deref().is_some_and(|net| nets.contains(net)),
                    None => plane_pad(footprint, &pad.number),
                })
                .map(|pad| (footprint.to_owned(), pad.number.clone()))
                .collect()
        }
        _ => return Err(invalid("give either `pads` or `footprint`")),
    };
    let optional = |name| params.get(name).map(|_| param::<i64>(params, name)).transpose();
    Ok(Request {
        sources,
        pads,
        direction: params
            .get("direction")
            .and_then(Value::as_str)
            .map_or(Some(Direction::Auto), Direction::parse)
            .ok_or_else(|| invalid("unknown direction"))?,
        reach_nm: optional("max_reach_nm")?.unwrap_or(DEFAULT_REACH_NM),
        width_nm: optional("width_nm")?,
        diameter_nm: optional("via_diameter_nm")?,
        drill_nm: optional("via_drill_nm")?,
        all_or_nothing: params["all_or_nothing"].as_bool() == Some(true),
        dry_run: params["dry_run"].as_bool() == Some(true),
    })
}

/// One reason a candidate spot was rejected, measured where the check found it.
#[derive(Clone, Debug)]
struct Block {
    rule: &'static str,
    other: String,
    required_nm: Option<i64>,
    actual_nm: Option<f64>,
    at: Point,
}

impl Block {
    /// The report form; measurements are omitted where the rule has none.
    fn report(&self) -> Value {
        let mut out = json!({"rule":self.rule,"other_object":self.other,"at":self.at});
        if let Some(required) = self.required_nm {
            out["required_nm"] = json!(required);
        }
        if let Some(actual) = self.actual_nm {
            out["actual_nm"] = json!(actual.round() as i64);
        }
        out
    }
}

/// One accepted fan-out, kept until the candidate is built.
struct Fanned {
    pad: (String, String),
    net: Option<String>,
    net_id: Uuid,
    direction: [i64; 2],
    via: Via,
    stub: Track,
}

/// Everything one planning pass reads from the snapshot, resolved once.
struct Planner<'q> {
    query: &'q ClearanceQuery,
    overlay: Overlay<'q>,
    /// Stable pad and obstacle descriptions for signal escapes only.
    escape_obstacles: BTreeMap<Uuid, String>,
    drills: Option<escape::Drills>,
    outline: Outline,
    copper: Vec<Uuid>,
    /// Inner-layer zones as (net, zone index into the board's zones).
    planes: Vec<(Uuid, usize)>,
    memberships: BTreeMap<usize, Option<Uuid>>,
    /// Pad clearance objects by `footprint-N:pad` name, in query order.
    pads: BTreeMap<String, Vec<usize>>,
    /// Layer transitions (vias and pads spanning several copper layers) by island, as query
    /// object indices, from before this request. Fan-outs planned by the request are not added,
    /// so a pad sharing an island with an earlier pad of the same request is still fanned out
    /// rather than refused.
    transitions: BTreeMap<usize, Vec<usize>>,
    values: super::super::rules::Values,
    /// The zone fill of the snapshot, or why it failed. Supplied by the host's worker, or
    /// resolved on first use by [`Planner::reaches_plane`].
    fill: Option<ZoneFill>,
    /// The copper-edit job's cancellation, sampled inside the fill computed for this request.
    canceled: &'q AtomicBool,
}

/// A calculated zone fill, or why the zones could not be filled.
type ZoneFill = Result<Arc<super::super::fill::Fill>, String>;

/// Whether the board has a zone on an inner copper layer, which a fan-out may have to fill.
pub(super) fn has_plane(view: BoardView<'_>) -> bool {
    let inner: BTreeSet<_> =
        view.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Copper && layer.side.is_none()).map(|layer| layer.id).collect();
    view.zones().iter().any(|zone| zone.layers.iter().any(|layer| inner.contains(layer)))
}

impl<'q> Planner<'q> {
    /// Capture the outline, layers, planes and pad objects of the query's own board snapshot.
    /// `canceled` is the job's cancellation, sampled while computing a missing zone fill.
    fn new(query: &'q ClearanceQuery, view: BoardView<'_>, canceled: &'q AtomicBool) -> Result<Self, CommandError> {
        let copper: Vec<_> = view.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Copper).map(|layer| layer.id).collect();
        let inner: BTreeSet<_> =
            view.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Copper && layer.side.is_none()).map(|layer| layer.id).collect();
        let planes = view
            .zones()
            .iter()
            .enumerate()
            .filter(|(_, zone)| zone.layers.iter().any(|layer| inner.contains(layer)))
            .map(|(index, zone)| (zone.net, index))
            .collect();
        let memberships = super::super::fill::persistent_memberships(view).map_err(CommandError::Unavailable)?;
        let mut pads: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        let mut transitions: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (index, object) in query.objects().iter().enumerate() {
            match object.kind {
                ObjectKind::Pad => {
                    pads.entry(object.name.clone()).or_default().push(index);
                    if object.layers.len() > 1 {
                        transitions.entry(object.island).or_default().push(index);
                    }
                }
                ObjectKind::Via => {
                    transitions.entry(object.island).or_default().push(index);
                }
                _ => {}
            }
        }
        Ok(Self {
            query,
            overlay: query.overlay(),
            escape_obstacles: BTreeMap::new(),
            drills: None,
            outline: view.outline_edges(),
            copper,
            planes,
            memberships,
            pads,
            transitions,
            values: view.effective_rules().values,
            fill: None,
            canceled,
        })
    }

    /// Whether `island` already holds a via or multi-layer pad that reaches the layer of one of
    /// the `planes` zones (by index into the board's zones), lies inside its outline and touches
    /// its poured copper. A transition elsewhere on the net, or one in a gap of the fill such as a
    /// keepout cutout, is not evidence of a plane connection. The fill is the current cached
    /// result when it matches the snapshot and is otherwise computed once per request, sampling
    /// the job's cancellation between zones and kernel operations. A fill that cannot be computed,
    /// or one cancelled part-way, fails the request as unavailable with no partial fill kept.
    fn reaches_plane(&mut self, view: BoardView<'_>, island: usize, planes: &[usize]) -> Result<bool, CommandError> {
        // A zone on several layers fills each separately, so only its inner layers that the
        // transition reaches can show a plane connection.
        let inner: BTreeSet<Uuid> =
            view.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Copper && layer.side.is_none()).map(|layer| layer.id).collect();
        let candidates: Vec<(usize, Uuid, Vec<Uuid>)> = self
            .transitions
            .get(&island)
            .into_iter()
            .flatten()
            .flat_map(|&object| planes.iter().map(move |&zone| (object, zone)))
            .filter_map(|(object, zone)| {
                let (at, layers) = (&self.query.objects()[object].at, &self.query.objects()[object].layers);
                let zone = &view.zones()[zone];
                let reached: Vec<Uuid> = zone.layers.iter().copied().filter(|layer| inner.contains(layer) && layers.contains(layer)).collect();
                (!reached.is_empty() && zone.contains(*at)).then_some((object, zone.id, reached))
            })
            .collect();
        if candidates.is_empty() {
            return Ok(false);
        }
        let fill = match &self.fill {
            Some(Ok(fill)) => fill.clone(),
            // The board's own fill can have become ready since the worker's attempt failed.
            // It is kept, so that later pads are planned on the same one.
            Some(Err(error)) => match view.filled_zones() {
                Some(Ok(fill)) => {
                    self.fill = Some(Ok(fill.clone()));
                    fill
                }
                _ => return Err(CommandError::Unavailable(error.clone())),
            },
            None => {
                let fill = match view.filled_zones() {
                    Some(Ok(fill)) => fill,
                    _ => super::super::fill::compute_cancellable(view, Some(self.canceled), &mut fill_progress).map_err(CommandError::Unavailable)?,
                };
                self.fill = Some(Ok(fill.clone()));
                fill
            }
        };
        for (object, zone, layers) in candidates {
            if super::super::fill::zone_contacts(&fill, zone, &layers, &self.query.objects()[object]).map_err(CommandError::Unavailable)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The persistent net of a pad object with exactly one intended net.
    fn pad_net(&self, index: usize) -> Option<Uuid> {
        match self.query.objects()[index].intended_nets.as_slice() {
            [net] => self.memberships.get(net).copied().flatten(),
            _ => None,
        }
    }

    /// Whether the named pad sits on a net that has a zone on an inner copper layer.
    fn is_plane_pad(&self, footprint: &str, pad: &str) -> bool {
        self.pads
            .get(&format!("{footprint}:{pad}"))
            .and_then(|objects| objects.first())
            .and_then(|&index| self.pad_net(index))
            .is_some_and(|net| self.planes.iter().any(|(plane, _)| *plane == net))
    }

    /// The pad's net display name and persistent net ID for a report row, each `None` when the
    /// pad has no copper land in the query or no single persistent net.
    fn net_identity(&self, footprint: &str, pad: &str) -> (Option<String>, Option<Uuid>) {
        match self.pads.get(&format!("{footprint}:{pad}")).and_then(|objects| objects.first()) {
            Some(&index) => (self.query.objects()[index].net.clone(), self.pad_net(index)),
            None => (None, None),
        }
    }

    /// Plan one pad: refuse it with a reason, or stage its stub and via for later pads to see.
    /// Yields one work unit per candidate spot, so a cancelled job stops between candidates.
    /// A pad is `already_connected` only when its island already holds a via or through-hole pad
    /// touching the poured copper of one of its net's inner-layer zones; other existing
    /// transitions keep it eligible.
    /// When candidates were tried but no candidate centre lies inside any inner-layer zone of the
    /// pad's net, the refusal is `plane_out_of_reach`; otherwise a fully blocked pad is
    /// `no_free_spot` with the first candidate's blocker.
    async fn plan(&mut self, view: BoardView<'_>, request: &Request, footprint: &str, number: &str) -> Result<Result<Fanned, Value>, CommandError> {
        let refuse = |reason: &str, message: String| Ok(Err(json!({"reason":reason,"message":message})));
        let name = format!("{footprint}:{number}");
        let Some(objects) = self.pads.get(&name).cloned() else {
            return refuse("no_copper", format!("{name} has no copper land"));
        };
        let index = objects[0];
        let pad = &self.query.objects()[index];
        if objects.len() > 1 || pad.layers.len() != 1 {
            return refuse("through_hole", format!("{name} already spans several copper layers"));
        }
        let layer = pad.layers[0];
        let Some(net) = self.pad_net(index) else {
            return refuse("no_net", format!("{name} has no single persistent net"));
        };
        let planes: Vec<usize> = self.planes.iter().filter(|(plane, _)| *plane == net).map(|(_, zone)| *zone).collect();
        if planes.is_empty() {
            return refuse("no_plane", format!("{name} is on a net with no zone on an inner copper layer"));
        }
        if self.reaches_plane(view, pad.island, &planes)? {
            return refuse("already_connected", format!("{name} already reaches its plane through a via or a through-hole pad"));
        }
        let (center, bounds, pad_contour, pad_layers) = (pad.at, pad.contour.bounds(), pad.contour.clone(), pad.layers.clone());
        let pad_net_name = pad.net.clone();
        let policy =
            self.overlay.probe(&pad_contour, &pad_layers, Some(ObstacleId::Source(index)))?.probe_rules.filter(|rules| rules.has_dimensions());
        let sizes = match &policy {
            Some(policy) => {
                policy.track_width(request.width_nm).and_then(|width| Ok((width, policy.via_sizes(request.diameter_nm, request.drill_nm)?)))
            }
            None => Ok((
                request.width_nm.unwrap_or(self.values.preferred_track_width_nm),
                (
                    request.diameter_nm.unwrap_or(self.values.preferred_via_diameter_nm),
                    request.drill_nm.unwrap_or(self.values.preferred_via_drill_nm),
                ),
            )),
        };
        let (width_nm, (diameter_nm, drill_nm)) = match sizes {
            Ok(sizes) => sizes,
            Err(error) => return refuse("net_class", error.to_string()),
        };
        if drill_nm >= diameter_nm {
            return Err(CommandError::InvalidParams("the via drill must be smaller than its diameter".into()));
        }
        let hard = policy.as_ref().map_or(self.values, |rules| rules.hard_values(self.values));
        let gap = hard.clearance_nm.max(self.values.clearance_nm);
        let footprint_at = view.placement(footprint).map_or(center, |placed| Point { x_nm: placed.x_nm, y_nm: placed.y_nm });
        let mut first_block = None;
        // Whether any candidate was tried, and whether any centre lay inside a plane of the
        // net, whatever else blocked it.
        let (mut tried, mut plane_in_reach) = (false, false);
        for direction in directions(request.direction, center, footprint_at) {
            let unit = unit(direction);
            let extent = [[bounds[0], bounds[1]], [bounds[2], bounds[1]], [bounds[2], bounds[3]], [bounds[0], bounds[3]]]
                .iter()
                .map(|corner| (corner[0] - center.x_nm as f64) * unit[0] + (corner[1] - center.y_nm as f64) * unit[1])
                .fold(0., f64::max);
            let start = extent + gap as f64 + diameter_nm as f64 / 2.;
            let mut offset = 0;
            while offset <= request.reach_nm {
                let distance = start + offset as f64;
                let at = Point { x_nm: grid(center.x_nm as f64 + unit[0] * distance), y_nm: grid(center.y_nm as f64 + unit[1] * distance) };
                offset += STEP_NM;
                tried = true;
                yield_unit().await;
                plane_in_reach |= planes.iter().any(|&zone| view.zones()[zone].contains(at));
                let via_contour = Contour::capsule(at, at, diameter_nm as f64 / 2.);
                let stub_contour = Contour::segment(center, at, width_nm)?;
                let block = self.check(view, Some(&planes), index, layer, at, Some(&via_contour), &stub_contour, hard.edge_clearance_nm, true)?;
                if let Some(block) = block {
                    first_block.get_or_insert(block);
                    continue;
                }
                let drill = Contour::capsule(at, at, drill_nm as f64 / 2.);
                if let Some(drills) = &self.drills
                    && let Some(block) = drills.check_drill(self, index, &drill, at)?
                {
                    first_block.get_or_insert(block);
                    continue;
                }
                if let Some(drills) = &mut self.drills {
                    drills.stage(index, drill, &name);
                }
                let via = through_via(at, diameter_nm, drill_nm)?;
                let stub = Track { id: crate::fresh_id()?, locked: false, layer, width_nm, start: center, end: at };
                // Registered like a signal escape's copper, so the drills of later pads keep
                // their spacing from it.
                self.add_escape_obstacle(index, "planned via", via_contour, self.copper.clone())?;
                self.add_escape_obstacle(index, "planned track", stub_contour, vec![layer])?;
                return Ok(Ok(Fanned { pad: (footprint.to_owned(), number.to_owned()), net: pad_net_name, net_id: net, direction, via, stub }));
            }
        }
        if tried && !plane_in_reach {
            return refuse(
                "plane_out_of_reach",
                format!("{name} is on a net whose inner-layer zones do not cover any via spot within reach of the pad"),
            );
        }
        let mut refusal = json!({"reason":"no_free_spot","message":format!("no via spot within reach of {name} clears copper, rule areas, the board edge and stays on its plane")});
        if let Some(block) = first_block {
            refusal["blocked"] = block.report();
        }
        Ok(Err(refusal))
    }

    /// Check one candidate spot. Only plane fan-out supplies `planes`; a signal exit can
    /// also be a single track (no via) or start at the new via rather than the pad.
    /// Return the first rule it breaks, in a fixed order: the stub
    /// must touch the pad's own copper, the via and then the stub must stay inside the Board
    /// Outline with edge clearance, the via centre must be on a plane of the net, then rule
    /// areas, then copper for the via and stub.
    #[allow(clippy::too_many_arguments)]
    fn check(
        &self,
        view: BoardView<'_>,
        planes: Option<&[usize]>,
        pad: usize,
        layer: Uuid,
        at: Point,
        via: Option<&Contour>,
        stub: &Contour,
        edge_clearance_nm: i64,
        from_pad: bool,
    ) -> Result<Option<Block>, CommandError> {
        let block = |rule, other: String, required_nm, actual_nm| Ok(Some(Block { rule, other, required_nm, actual_nm, at }));
        let source = &self.query.objects()[pad];
        if from_pad && !stub.touches(&source.contour) {
            return block("stub_misses_pad", source.name.clone(), None, None);
        }
        for copper in via.into_iter().chain([stub]) {
            let outside = !self.outline.contains(copper);
            if let Some((drawing, actual, crosses)) = self.outline.blocking_edge(copper, outside)
                && (outside || crosses || actual < edge_clearance_nm as f64)
            {
                let rule = if outside {
                    "outside_board_outline"
                } else if crosses {
                    "board_edge_crossing"
                } else {
                    "board_edge_clearance"
                };
                return block(rule, drawing.to_string(), Some(edge_clearance_nm), Some(actual));
            }
        }
        if let Some(planes) = planes
            && let Some(&zone) = planes.first()
            && !planes.iter().any(|&zone| view.zones()[zone].contains(at))
        {
            return block("outside_plane", view.zones()[zone].id.to_string(), None, None);
        }
        let authority = self.query.authority();
        if let Some(via) = via
            && let Some(area) = authority.restricted_area(via, &self.copper, Restriction::Vias, &source.intended_nets)?
        {
            return block("rule_area", area, None, None);
        }
        if let Some(area) = authority.restricted_area(stub, &[layer], Restriction::Tracks, &source.intended_nets)? {
            return block("rule_area", area, None, None);
        }
        for (contour, layers) in via.map(|v| (v, &self.copper[..])).into_iter().chain([(stub, std::slice::from_ref(&layer))]) {
            if let Some(drills) = &self.drills
                && let Some(block) = drills.check_copper(self.query, pad, contour, layers, at)
            {
                return Ok(Some(block));
            }
            let probe = self.overlay.probe(contour, layers, Some(ObstacleId::Source(pad)))?;
            let mut spacing = None;
            for decision in &probe.decisions {
                let other = if let ObstacleId::Added(id) = decision.obstacle
                    && let Some(label) = self.escape_obstacles.get(&id)
                {
                    label.clone()
                } else {
                    self.overlay.object(decision.obstacle).map_or_else(String::new, |object| object.name.clone())
                };
                if decision.touches && decision.conflicting_nets {
                    return block("conflicting_contact", other, Some(decision.clearance_nm), Some(decision.gap_nm));
                }
                // Signal escapes must leave their own free endpoint, not land on existing copper.
                if planes.is_none() && decision.touches && !self.overlay.object(decision.obstacle).is_some_and(|object| object.mechanical) {
                    return block("occupied", other, Some(0), Some(decision.gap_nm));
                }
                if decision.clearance_violation && spacing.is_none() {
                    spacing = Some((other, decision.clearance_nm, decision.gap_nm));
                }
            }
            if let Some((other, required, actual)) = spacing {
                return block("copper_clearance", other, Some(required), Some(actual));
            }
        }
        Ok(None)
    }
}

/// Make a through via that inherits its net from the touching stub.
fn through_via(at: Point, diameter_nm: i64, drill_nm: i64) -> Result<Via, CommandError> {
    Ok(Via {
        id: crate::fresh_id()?,
        net_assignment: None,
        locked: false,
        protection: None,
        span: None,
        at,
        diameter_nm,
        drill_nm,
        test_points: Default::default(),
        stitch_group: None,
    })
}

/// Candidate directions as integer unit vectors (diagonals are normalized later), in the fixed
/// try order. `Auto` tries outward, its two sideways directions, then the two outward
/// diagonals; a pad at its footprint origin has no outward side and tries all eight compass
/// directions starting with +X. Explicit directions try only that one.
fn directions(choice: Direction, pad: Point, origin: Point) -> Vec<[i64; 2]> {
    let (dx, dy) = (pad.x_nm - origin.x_nm, pad.y_nm - origin.y_nm);
    let outward = if dx == 0 && dy == 0 {
        None
    } else if dx.abs() >= dy.abs() {
        Some([dx.signum(), 0])
    } else {
        Some([0, dy.signum()])
    };
    match choice {
        Direction::Left => vec![[-1, 0]],
        Direction::Right => vec![[1, 0]],
        Direction::Up => vec![[0, -1]],
        Direction::Down => vec![[0, 1]],
        Direction::Outward => outward.into_iter().collect(),
        Direction::Auto => match outward {
            Some([ox, oy]) => {
                let (side_a, side_b) = ([-oy, ox], [oy, -ox]);
                vec![[ox, oy], side_a, side_b, [ox + side_a[0], oy + side_a[1]], [ox + side_b[0], oy + side_b[1]]]
            }
            None => vec![[1, 0], [0, 1], [-1, 0], [0, -1], [1, 1], [-1, 1], [-1, -1], [1, -1]],
        },
    }
}

/// Normalize an integer compass direction.
fn unit(direction: [i64; 2]) -> [f64; 2] {
    let length = (direction[0] as f64).hypot(direction[1] as f64);
    [direction[0] as f64 / length, direction[1] as f64 / length]
}

/// Round a coordinate to the nearest [`GRID_NM`].
fn grid(value: f64) -> i64 {
    (value / GRID_NM as f64).round() as i64 * GRID_NM
}

/// Name a compass direction for the report.
fn direction_name(direction: [i64; 2]) -> &'static str {
    match direction {
        [1, 0] => "right",
        [-1, 0] => "left",
        [0, -1] => "up",
        [0, 1] => "down",
        [1, 1] => "down_right",
        [-1, 1] => "down_left",
        [-1, -1] => "up_left",
        _ => "up_right",
    }
}

/// Plan every addressed pad against the prepared query, in request order, and build the
/// candidate board. Earlier accepted stubs and vias are obstacles for later pads. A preview,
/// an all-or-nothing request with a refused pad, or a request with no accepted pad returns no
/// candidate. The report names each fanned pad's via and stub, and each refused pad's reason;
/// created IDs are reported only when the edit is applied. Each candidate spot is one yielded
/// work unit; a zone fill computed for the plane check runs inside one unit and stops early when
/// `canceled` is set. A supplied `fill` of the same snapshot is used instead of computing one.
async fn prepare(
    project: &Project,
    target: BoardTarget,
    query: &ClearanceQuery,
    params: &Value,
    canceled: &AtomicBool,
    fill: Option<ZoneFill>,
) -> Result<Prepared, CommandError> {
    let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let mut planner = Planner::new(query, view, canceled)?;
    planner.fill = fill;
    // Hole spacing rules hold for the new vias as DRC checks them.
    planner.drills = escape::Drills::new(view, query);
    if planner.outline.polygons.is_empty() {
        return Err(CommandError::Unavailable("Fan-out needs a closed Board Outline.".into()));
    }
    if planner.copper.len() < 3 {
        return Err(CommandError::Unavailable("Fan-out needs a board with an inner copper layer.".into()));
    }
    let request = request(view, params, |footprint, pad| planner.is_plane_pad(footprint, pad)).await?;
    let mut fanned = Vec::new();
    let mut refused = Vec::new();
    for (footprint, number) in &request.pads {
        match planner.plan(view, &request, footprint, number).await? {
            Ok(done) => fanned.push(done),
            Err(mut refusal) => {
                let (net, net_id) = planner.net_identity(footprint, number);
                refusal["pad"] = json!({"footprint":footprint,"pad":number});
                refusal["net"] = json!(net);
                refusal["net_id"] = json!(net_id);
                refused.push(refusal);
            }
        }
    }
    let apply = !request.dry_run && !fanned.is_empty() && !(request.all_or_nothing && !refused.is_empty());
    let mut rows: Vec<_> = fanned
        .iter()
        .map(|done| {
            json!({
                "pad":{"footprint":done.pad.0,"pad":done.pad.1},
                "net":done.net,
                "net_id":done.net_id,
                "direction":direction_name(done.direction),
                "via":{"at":done.via.at,"diameter_nm":done.via.diameter_nm,"drill_nm":done.via.drill_nm},
                "stub":{"layer":done.stub.layer,"start":done.stub.start,"end":done.stub.end,"width_nm":done.stub.width_nm},
            })
        })
        .collect();
    // Bind review to the ordered placements and refusals, not to fresh IDs or the dry-run flag.
    use sha2::{Digest, Sha256};
    // A blocked candidate can name a freshly generated obstacle in the planning overlay.
    let refusals: Vec<_> = refused.iter().map(|row| (&row["pad"], &row["net_id"], &row["reason"])).collect();
    let proposal =
        serde_json::to_vec(&(target.board, request.all_or_nothing, &rows, refusals)).map_err(|error| CommandError::Unavailable(error.to_string()))?;
    let proposal_hash = format!("{:x}", Sha256::digest(proposal));
    if apply {
        for (row, done) in rows.iter_mut().zip(&fanned) {
            row["via_id"] = json!(done.via.id);
            row["track_ids"] = json!([done.stub.id]);
        }
    }
    let report = json!({
        "proposal_hash":proposal_hash,
        "board":target.board,
        "dry_run":request.dry_run,
        "all_or_nothing":request.all_or_nothing,
        "applied":apply,
        "fanned":rows,
        "refused":refused,
    });
    let mut envelope = serde_json::Map::with_capacity(2);
    envelope.insert("revision".into(), json!(query.authority().revision()));
    envelope.insert("fanout".into(), report);
    let report = Value::Object(envelope);
    if !apply {
        return Ok(Prepared { candidate: None, added: BTreeSet::new(), report });
    }
    let (mut tracks, mut vias) = (project.board.tracks.clone(), project.board.vias.clone());
    let mut added = BTreeSet::new();
    for done in fanned {
        added.extend([done.via.id, done.stub.id]);
        vias.push(done.via);
        tracks.push(done.stub);
    }
    validate(project, &mut tracks, &mut vias).map_err(CommandError::InvalidParams)?;
    let mut next = project.clone();
    let board = std::sync::Arc::make_mut(&mut next.board);
    board.tracks = tracks;
    board.vias = vias;
    Ok(Prepared { candidate: Some(next), added, report })
}

/// Own the snapshot and prepared query while the copper-edit job advances fan-out planning in
/// bounded units. Dropping it cancels the remaining planning without producing a candidate.
pub(super) struct Planning {
    work: Pin<Box<dyn Future<Output = Result<Prepared, CommandError>> + Send>>,
    completed: usize,
}

impl Planning {
    /// Capture only owned inputs; the first planning unit runs when polled. `canceled` is the
    /// owning job's cancellation: a set flag stops a zone fill computed inside a planning unit,
    /// which then returns an unavailable error for the job to discard. `fill` is the snapshot's
    /// zone fill when the host already had a worker calculate it.
    pub(super) fn new(
        snapshot: Arc<Project>,
        target: BoardTarget,
        query: Arc<ClearanceQuery>,
        params: Arc<Value>,
        canceled: Arc<AtomicBool>,
        command: &str,
        fill: Option<ZoneFill>,
    ) -> Self {
        if command == ESCAPE_PADS {
            return Self { work: Box::pin(async move { escape::prepare(&snapshot, target, &query, &params, &canceled).await }), completed: 0 };
        }
        Self { work: Box::pin(async move { prepare(&snapshot, target, &query, &params, &canceled, fill).await }), completed: 0 }
    }

    /// Consume at most `budget` yields across address resolution, picks and candidate checks.
    /// Returns the result once planning finishes.
    pub(super) fn step(&mut self, budget: usize) -> Option<Result<Prepared, CommandError>> {
        let mut context = Context::from_waker(Waker::noop());
        for _ in 0..budget {
            match self.work.as_mut().poll(&mut context) {
                Poll::Ready(result) => return Some(result),
                Poll::Pending => self.completed = self.completed.saturating_add(1),
            }
        }
        None
    }

    /// Planning units yielded so far, including picks refused before any candidate check.
    pub(super) fn completed(&self) -> usize {
        self.completed
    }
}

impl Session {
    /// Plan, validate and publish a pad edit through the shared copper-edit job, as the live
    /// editor does. Returns the per-pad report with the new revision.
    pub(crate) fn plan_pads(&mut self, command: &str, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_copper_edit(command, params)?;
        while !job.step(1024) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Pad planning returned no result.".into()))?;
        self.commit_copper_edit_with_report(prepared)?.1.ok_or_else(|| CommandError::Unavailable("Pad planning returned no report.".into()))
    }
}
