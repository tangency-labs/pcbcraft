//! Deterministic track displacement over disposable copper, with optional through-via motion.
//! The shared compound transaction checks every proposed change before publication.
use super::*;
use crate::board::{
    clearance::{Object, ObjectKind},
    geometry::Contour,
    track::{
        MAX_TRACKS,
        chains::{self, Anchor, Chains},
        replacements::{Replacement, keeps_local_contact},
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

mod corridor;
mod joints;
mod local;
mod sweep;
use crate::board::clearance::{RouteFragments, RouteObstacles};
pub(super) use joints::drag;

/// A coordinated retry reopens the directly hit runs with shared spacing.
#[derive(Clone, Copy)]
enum Cascade {
    Local,
    Walk { reverse: bool, flipped: bool, posture: Posture, keep_bends: bool },
    Shared { positive: bool, advance: i64 },
}

/// Track routing policy; walkaround preserves the pre-shove default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Walkaround,
    /// Show collisions on the preferred path and refuse an obstructed edit.
    Highlight,
    Shove,
    /// Allow an incoming route to displace through vias and their attached endpoints.
    ShoveVias,
}

impl Mode {
    /// Whether the policy may move copper outside the active gesture.
    pub fn shoves(self) -> bool {
        matches!(self, Self::Shove | Self::ShoveVias)
    }

    /// A shove can affect many independent runs. Give its cooperatively stepped
    /// search the full allowed budget, with the smaller default for walkaround.
    pub fn default_probe_budget(self) -> usize {
        match self {
            Self::Walkaround | Self::Highlight => DEFAULT_BUDGET,
            Self::Shove | Self::ShoveVias => MAX_BUDGET,
        }
    }
}

/// Copper already fixed by the current gesture, never a live model edit. The final route
/// transaction validates these pieces too; they only guide speculative displacement here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FixedCopper {
    Segment { start: Point, end: Point, layer: Uuid, width_nm: i64 },
    Via { at: Point, diameter_nm: i64 },
}
impl FixedCopper {
    /// Recover the gesture pickup from its first fixed segment for command clients.
    pub(super) fn origin(&self) -> Option<(Point, Uuid)> {
        match self {
            Self::Segment { start, layer, .. } => Some((*start, *layer)),
            Self::Via { .. } => None,
        }
    }
    /// Resolve supported exact copper and explicit layers without mutating a board. `nets` are
    /// the gesture's nets at its pickup, which a footprint rule area can let through.
    fn geometry(&self, query: &ClearanceQuery, nets: &[usize]) -> Result<(Contour, Vec<Uuid>), CommandError> {
        use crate::board::footprint_rule_area::Restriction;
        let (shape, layers, restriction): (_, Vec<_>, _) = match *self {
            Self::Segment { start, end, layer, width_nm } => {
                if start == end {
                    return Err(CommandError::InvalidParams("Fixed route segments need distinct ends.".into()));
                }
                (Contour::segment(start, end, width_nm)?, vec![layer], Restriction::Tracks)
            }
            Self::Via { at, diameter_nm } => {
                if !(crate::board::track::MIN_VIA_DRILL_NM + 1..=crate::board::track::MAX_VIA_DIAMETER_NM).contains(&diameter_nm) {
                    return Err(CommandError::InvalidParams("Fixed route via diameter is out of range.".into()));
                }
                let view = query.authority().view().ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
                let layers = view.layers().into_iter().filter(|l| l.purpose == crate::board::setup::LayerPurpose::Copper).map(|l| l.id).collect();
                (Contour::segment(at, at, diameter_nm)?, layers, Restriction::Vias)
            }
        };
        if let Some(area) = query.authority().restricted_area(&shape, &layers, restriction, nets)? {
            return Err(CommandError::InvalidParams(format!("Fixed route copper violates {area}.")));
        }
        Ok((shape, layers))
    }
}

/// Work retained for diagnostics. Geometry bytes count contour/point payload, excluding
/// allocator overhead and the source query/index; process-resource measurements remain separate.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ShoveStats {
    /// Incoming-route and displacement attempts charged to the shared gesture budget.
    pub attempts: usize,
    pub displaced_tracks: usize,
    pub queued_tracks: usize,
    pub candidate_hits: usize,
    pub maximum_queue: usize,
    pub overlay_objects: usize,
    pub fixed_anchor_objects: usize,
    pub overlay_geometry_bytes: usize,
    /// The incoming path detoured around fixed obstacles before track propagation.
    pub used_walkaround: bool,
}

impl ShoveStats {
    /// Combine bounded attempts: collision/queue work adds, while retained geometry payload
    /// reports the larger attempt. Displaced tracks describe the final attempt's candidate.
    fn include_previous(&mut self, previous: &Self) {
        self.attempts += previous.attempts;
        self.queued_tracks += previous.queued_tracks;
        self.candidate_hits += previous.candidate_hits;
        self.maximum_queue = self.maximum_queue.max(previous.maximum_queue);
        self.overlay_objects = self.overlay_objects.max(previous.overlay_objects);
        self.fixed_anchor_objects = self.fixed_anchor_objects.max(previous.fixed_anchor_objects);
        self.overlay_geometry_bytes = self.overlay_geometry_bytes.max(previous.overlay_geometry_bytes);
        self.used_walkaround |= previous.used_walkaround;
    }
}

/// Reserve most probe work for reaching a full cascade before optimizing bends.
const REFINEMENT_BUDGET_DIVISOR: usize = 8;

/// Validate fixed geometry before starting a continuation; bounded count and explicit layers
/// prevent callers from growing work outside ordinary gesture/model limits.
pub(super) fn validate_fixed(query: &ClearanceQuery, request: &Request) -> Result<(), CommandError> {
    let fixed = &request.fixed;
    if fixed.len() > super::super::track::MAX_PATH_POINTS * 2 {
        return Err(CommandError::InvalidParams("Too much fixed route geometry.".into()));
    }
    if fixed.is_empty() {
        return Ok(());
    }
    let nets = pickup(query, request)?.nets;
    for piece in fixed {
        let (_, layers) = piece.geometry(query, &nets)?;
        query.validate_layers(&layers)?;
    }
    Ok(())
}

/// Yield and charge an exact collision query under the same global budget as walkaround.
async fn charge(progress: &AtomicUsize, budget: usize) -> bool {
    super::search::yield_unit().await;
    if progress.load(Ordering::Relaxed) >= budget {
        return false;
    }
    progress.fetch_add(1, Ordering::Relaxed);
    true
}

/// Source-qualified membership and physical contacts at the immutable gesture pickup.
#[derive(Clone)]
struct Pickup {
    source: Option<usize>,
    nets: Vec<usize>,
    islands: BTreeSet<usize>,
}

/// The fixed segment at the original pickup supplies its width when the active leg differs.
pub(super) fn pickup_geometry(request: &Request) -> (Point, Uuid, i64) {
    let (point, layer) = request.origin.unwrap_or((request.head, request.layer));
    let width = request
        .fixed
        .iter()
        .find_map(|piece| match piece {
            FixedCopper::Segment { start, layer: fixed_layer, width_nm, .. } if *start == point && *fixed_layer == layer => Some(*width_nm),
            _ => None,
        })
        .unwrap_or(request.width_nm);
    (point, layer, width)
}

/// Resolve source intent only at the gesture's original pickup, before any speculative contact.
fn pickup(query: &ClearanceQuery, request: &Request) -> Result<Pickup, CommandError> {
    let (point, layer, width) = pickup_geometry(request);
    let contour = Contour::segment(point, point, width)?;
    let contacts: Vec<_> = query.candidates(&contour, &[layer])?.into_iter().filter(|i| query.objects()[*i].contour.touches(&contour)).collect();
    let nets = contacts.iter().flat_map(|i| query.objects()[*i].intended_nets.iter().copied()).collect::<BTreeSet<_>>().into_iter().collect();
    let islands = contacts.iter().map(|i| query.objects()[*i].island).collect();
    Ok(Pickup { source: contacts.first().copied(), nets, islands })
}

/// Retain the first colliding route piece's direction throughout its displacement cascade.
#[derive(Clone, Copy)]
struct Push {
    from: Point,
    toward: Point,
    piece: usize,
    hit: usize,
    collision: [Point; 2],
    lateral: Option<(usize, [Point; 2])>,
}

/// Source queue with the originating route-piece direction retained through a cascade.
struct Propagation<'a> {
    chains: &'a Chains,
    owner: &'a [usize],
    movable: &'a BTreeSet<usize>,
    replaced: &'a BTreeSet<usize>,
    queue: &'a mut BTreeSet<usize>,
    pushes: &'a mut BTreeMap<usize, Push>,
    incoming: Option<Push>,
    contact_exemptions: Option<&'a BTreeSet<String>>,
    original_anchors: Option<&'a [Anchor]>,
    drag_directions: Option<&'a [(Point, Point)]>,
    blocker: &'a mut Option<String>,
    stats: &'a mut ShoveStats,
    progress: &'a AtomicUsize,
    budget: usize,
}
impl Propagation<'_> {
    /// Inspect one proposed path against originals still present, coalescing its
    /// movable neighbors and reporting the first fixed copper obstruction.
    async fn enqueue(
        &mut self,
        query: &ClearanceQuery,
        pieces: &[(Contour, Vec<Uuid>)],
        nets: &[usize],
        islands: &BTreeSet<usize>,
    ) -> Result<bool, CommandError> {
        for (piece, (contour, layers)) in pieces.iter().enumerate() {
            if !charge(self.progress, self.budget).await {
                return Ok(false);
            }
            let result = query.probe_membership_excluding(contour, layers, nets, |i| self.replaced.contains(&self.owner[i]))?;
            self.stats.candidate_hits += result.decisions.len();
            for hit in result.decisions {
                if query.is_tie_bridge(hit.second) {
                    if hit.clearance_violation || hit.conflicting_nets {
                        *self.blocker = Some(query.objects()[hit.second].name.clone());
                        return Ok(false);
                    }
                    continue;
                }
                let owner = self.owner[hit.second];
                let object = &query.objects()[hit.second];
                if object.mechanical && hit.clearance_violation {
                    *self.blocker = Some(object.name.clone());
                    return Ok(false);
                }
                // Propagation can cross a track it is about to move. Judge ordinary
                // copper pairs by their inherited intent, not by all nets touched
                // by this tentative contour.
                let conflicting = hit.touches
                    && nets
                        .first()
                        .or_else(|| object.intended_nets.first())
                        .is_some_and(|first| nets.iter().chain(&object.intended_nets).any(|net| net != first));
                let exempt = self.contact_exemptions.map_or_else(
                    || islands.contains(&object.island) || (nets.len() == 1 && object.intended_nets == nets),
                    |contacts| contacts.contains(&object.name),
                );
                if exempt && !conflicting {
                    continue;
                }
                let clearance = query.obstacle_clearance(nets, object);
                let gap = if clearance == hit.clearance_nm {
                    hit.gap_nm
                } else {
                    contour.clearance_gap(&object.contour, contour.gap(&object.contour), clearance as f64)
                };
                if gap >= clearance as f64 && !conflicting {
                    continue;
                }
                if !object.mechanical
                    && !hit.touches
                    && islands.contains(&object.island)
                    && let Some(original) = self.original_anchors
                    && retains_gap(&Contour::capsule(original[piece].point, original[piece + 1].point, contour.radius), contour, &object.contour)
                {
                    continue;
                }
                if !self.movable.contains(&hit.second) {
                    *self.blocker = Some(object.name.clone());
                    return Ok(false);
                }
                let collision = [contour.core[0], contour.core[1]];
                let direction = self.drag_directions.and_then(|directions| directions.get(piece).or_else(|| directions.last())).copied();
                let (from, toward) = self.incoming.map(|push| (push.from, push.toward)).or(direction).unwrap_or((collision[0], collision[1]));
                let order = self.incoming.map_or(piece, |push| push.piece);
                if self.queue.insert(owner) {
                    self.pushes.entry(owner).or_insert(Push { from, toward, piece: order, hit: hit.second, collision, lateral: None });
                    self.stats.queued_tracks += self.chains.units[&owner].members.len();
                }
                if (self.drag_directions.is_some() || self.original_anchors.is_some())
                    && let Some(push) = self.pushes.get_mut(&owner)
                    && push.lateral.is_none()
                    && let Some(offsets) = local::parallel_offsets(contour, &object.contour, clearance, from, toward)
                {
                    push.lateral = Some((hit.second, offsets));
                }
            }
            self.stats.maximum_queue = self.stats.maximum_queue.max(self.queue.iter().map(|i| self.chains.units[i].members.len()).sum());
        }
        Ok(true)
    }
}

/// Keep the previously separated copper at least as far away after translating a leg.
pub(super) fn retains_gap(original: &Contour, candidate: &Contour, obstacle: &Contour) -> bool {
    let gap = original.gap(obstacle);
    gap > f64::MIN_POSITIVE && candidate.gap(obstacle) >= gap
}

/// Append one speculative path in bounded work units, preserving original membership.
async fn add_path(
    overlay: &mut RouteFragments,
    base: &ClearanceQuery,
    pieces: &[(Contour, Vec<Uuid>)],
    source: Option<usize>,
    stats: &mut ShoveStats,
) -> Result<(), CommandError> {
    for (contour, layers) in pieces {
        super::search::yield_unit().await;
        overlay.push(base, contour.clone(), layers.clone(), source)?;
        stats.overlay_objects += 1;
        stats.overlay_geometry_bytes += std::mem::size_of::<Contour>() + layers.len() * std::mem::size_of::<Uuid>();
    }
    Ok(())
}

/// Visit obstacles in the order the incoming direction meets their source lines, so near
/// tracks push later neighbors ahead rather than crossing an already-displaced farther track.
fn push_order(object: &Object, push: Push) -> f64 {
    let (Some(start), Some(end)) = (object.contour.core.first(), object.contour.core.get(1)) else { return 0. };
    let (dx, dy) = ((end.x_nm - start.x_nm) as f64, (end.y_nm - start.y_nm) as f64);
    let (mx, my) = ((push.toward.x_nm - push.from.x_nm) as f64, (push.toward.y_nm - push.from.y_nm) as f64);
    let denominator = dx * my - dy * mx;
    if denominator != 0. {
        (dx * (start.y_nm - push.from.y_nm) as f64 - dy * (start.x_nm - push.from.x_nm) as f64) / denominator
    } else {
        let length = mx * mx + my * my;
        if length == 0. { 0. } else { ((object.at.x_nm - push.from.x_nm) as f64 * mx + (object.at.y_nm - push.from.y_nm) as f64 * my) / length }
    }
}

/// Give individual walks and shared lanes the same collision order.
fn compare_pushes(query: &ClearanceQuery, pushes: &BTreeMap<usize, Push>, a: &usize, b: &usize) -> std::cmp::Ordering {
    let (first, second) = (pushes[a], pushes[b]);
    first
        .piece
        .cmp(&second.piece)
        .then_with(|| push_order(&query.objects()[first.hit], first).total_cmp(&push_order(&query.objects()[second.hit], second)))
        .then(a.cmp(b))
}

/// One final leg of a displaced run: its source member, its bounds and its contour.
type PlacedLeg = (usize, [f64; 4], Contour);

/// Earlier displaced legs compared between two yields of the planning job.
const PLACED_BATCH: usize = 64;

/// Whether two contour bounds are separated along one axis by at least `clearance`. The
/// contours are then at least that far apart, so the exact gap need not be computed.
fn apart(a: &[f64; 4], b: &[f64; 4], clearance: f64) -> bool {
    b[0] - a[2] >= clearance || a[0] - b[2] >= clearance || b[1] - a[3] >= clearance || a[1] - b[3] >= clearance
}

/// Every leg of one displaced run as it will be placed, with its source member: a replaced
/// track's new legs and an unchanged member's own segment.
fn final_legs(chains: &Chains, chain: &chains::Chain, parts: &[Replacement]) -> Vec<PlacedLeg> {
    let mut legs = Vec::new();
    for &(member, _) in &chain.members {
        let track = &chains.tracks[&member];
        let ends = [track.start, track.end];
        let points = parts.iter().find(|part| part.track == track.id).map_or(ends.as_slice(), |part| part.points.as_slice());
        legs.extend(points.windows(2).map(|leg| Contour::capsule(leg[0], leg[1], track.width_nm as f64 / 2.)).map(|leg| (member, leg.bounds(), leg)));
    }
    legs
}

/// Partition a certified chain into source-owned paths. Subdividing existing
/// lattice legs retains every original UUID without changing copper or posture.
/// Insufficient whole-nanometre length refuses the candidate rather than losing IDs.
fn split_chain(chains: &Chains, source: usize, path: &[Point]) -> Option<Vec<Replacement>> {
    let chain = chains.units.get(&source)?;
    let mut boundaries = vec![(0, 0)];
    let mut cursor = 0;
    for (position, (member, reverse)) in chain.members.iter().enumerate().take(chain.members.len() - 1) {
        let track = &chains.tracks[member];
        let point = if *reverse { track.start } else { track.end };
        if let Some(offset) = path[cursor + 1..].iter().position(|p| *p == point) {
            cursor += offset + 1;
            boundaries.push((position + 1, cursor));
        }
    }
    boundaries.push((chain.members.len(), path.len() - 1));
    let mut result = Vec::new();
    for pair in boundaries.windows(2) {
        let (first, last) = (pair[0].0, pair[1].0);
        let count = last - first;
        let mut points = path[pair[0].1..=pair[1].1].to_vec();
        while points.len() <= count {
            let (index, steps) = points.windows(2).enumerate().map(|(i, p)| (i, super::posture::lattice(p[0], p[1]).0)).max_by_key(|p| p.1)?;
            if steps < 2 || points.len() >= chains::MAX_POINTS {
                return None;
            }
            points.insert(index + 1, super::posture::along(points[index], points[index + 1], steps / 2, steps));
        }
        let mut start = 0;
        for (position, (member, reverse)) in chain.members[first..last].iter().enumerate() {
            let end = (position + 1) * (points.len() - 1) / count;
            let mut part = super::walkaround::simplify(&points[start..=end]);
            if *reverse {
                part.reverse();
            }
            let track = &chains.tracks[member];
            if part != [track.start, track.end] {
                result.push(Replacement { track: track.id, points: part });
            }
            start = end;
        }
    }
    Some(result)
}

/// Borrowed projection metadata mapping projected object indices back to base `chains`.
#[derive(Clone, Copy)]
pub(super) struct PriorView<'a> {
    pub(super) base_objects: Option<&'a [crate::board::clearance::Object]>,
    pub(super) owner: &'a [usize],
    pub(super) source: Option<&'a [usize]>,
    pub(super) frozen: &'a BTreeSet<usize>,
    pub(super) replaced_owners: &'a BTreeSet<usize>,
    pub(super) replacements: Option<&'a BTreeMap<usize, Vec<Replacement>>>,
}

impl<'a> PriorView<'a> {
    pub(super) fn plain(chains: &'a Chains, frozen: &'a BTreeSet<usize>, empty: &'a BTreeSet<usize>) -> Self {
        Self { base_objects: None, owner: &chains.owner, source: None, frozen, replaced_owners: empty, replacements: None }
    }
}

/// Projected board state incorporating already-adopted track replacements and via moves.
struct ProjectedPrior {
    query: ClearanceQuery,
    owner: Vec<usize>,
    source: Vec<usize>,
    frozen: BTreeSet<usize>,
    replaced_owners: BTreeSet<usize>,
    by_owner: BTreeMap<usize, Vec<Replacement>>,
}

impl ProjectedPrior {
    fn as_view<'a>(&'a self, base_objects: &'a [crate::board::clearance::Object]) -> PriorView<'a> {
        PriorView {
            base_objects: Some(base_objects),
            owner: &self.owner,
            source: Some(&self.source),
            frozen: &self.frozen,
            replaced_owners: &self.replaced_owners,
            replacements: Some(&self.by_owner),
        }
    }
}

/// Validate the original pickup contact before removing movable bodies.
async fn check_pickup(query: &ClearanceQuery, request: &Request, budget: usize, progress: Arc<AtomicUsize>) -> Result<Option<Plan>, CommandError> {
    let (point, layer, width) = pickup_geometry(request);
    let start = Request {
        head: point,
        target: point,
        layer,
        width_nm: width,
        origin: None,
        previous: Vec::new(),
        fixed: Vec::new(),
        replacements: Vec::new(),
        via_moves: Vec::new(),
        mode: Mode::Walkaround,
        ..request.clone()
    };
    let mut picker = super::walkaround::Walker::new(query, &start, budget, progress.clone())?;
    let rejected = match picker.displacement_pickup(point).await {
        Ok((true, _)) => None,
        Ok((false, blocker)) => Some((Outcome::Blocked { last_legal: request.head }, true, blocker)),
        Err(super::walkaround::Stop::Exhausted) => Some((Outcome::Incomplete, false, None)),
        Err(super::walkaround::Stop::Failed(error)) => return Err(error),
    };
    Ok(rejected.map(|(outcome, start_blocked, start_blocker)| Plan {
        adjusted_target: None,
        start_blocked,
        start_blocker,
        via_moves: Vec::new(),
        replacements: Vec::new(),
        shove: Some(ShoveStats::default()),
        points: vec![request.head],
        narrowed: None,
        outcome,
        blocker: None,
        collisions: Default::default(),
        probes: progress.load(Ordering::Relaxed),
    }))
}

fn incomplete_shove(head: Point, progress: &AtomicUsize) -> Plan {
    Plan {
        adjusted_target: None,
        start_blocked: false,
        start_blocker: None,
        via_moves: Vec::new(),
        replacements: Vec::new(),
        shove: Some(ShoveStats::default()),
        points: vec![head],
        narrowed: None,
        outcome: Outcome::Incomplete,
        blocker: None,
        collisions: Default::default(),
        probes: progress.load(Ordering::Relaxed),
    }
}

/// Validate the original pickup before making any speculative copper movable. All
/// candidates share the same captured source and probe budget; cancellation drops the search.
pub(super) async fn run(query: &ClearanceQuery, request: &Request, budget: usize, progress: Arc<AtomicUsize>) -> Result<Plan, CommandError> {
    if request.replacements.is_empty() && request.via_moves.is_empty() {
        // A free pickup inside existing clearance is invalid even when that copper
        // could later move. Validate the original contact before removing any bodies.
        if let Some(plan) = check_pickup(query, request, budget, progress.clone()).await? {
            return Ok(plan);
        }
        let chains = match chains::capture(query).await {
            Ok(chains) => chains,
            Err(CommandError::CapExceeded(_)) => return Ok(incomplete_shove(request.head, &progress)),
            Err(error) => return Err(error),
        };
        // Refuse a gesture via against copper this mode cannot move: unlocked tracks, and in
        // Shove through vias unlocked vias, stay for the solver to displace.
        let view = query.authority().view().ok_or_else(|| CommandError::Unavailable("Missing board.".into()))?;
        let may_move = |index: usize| {
            chains.tracks.get(&index).is_some_and(|track| !track.locked)
                || (request.mode == Mode::ShoveVias
                    && query.objects().get(index).is_some_and(|object| {
                        object.kind == ObjectKind::Via
                            && Uuid::parse_str(&object.name)
                                .ok()
                                .and_then(|id| view.vias().binary_search_by_key(&id, |via| via.id).ok())
                                .is_some_and(|via| !view.vias()[via].locked)
                    }))
        };
        if let Some(plan) = super::search::fixed_via_gate(query.into(), request, budget, progress.clone(), &may_move).await? {
            return Ok(plan);
        }
        let pickup = pickup(query, request)?;
        let empty = BTreeSet::new();
        let prior = PriorView::plain(&chains, &empty, &empty);
        if request.mode == Mode::ShoveVias
            && let Some(plan) = joints::Motion::route(query, &chains, request, &pickup, budget, progress.clone(), prior).await?
        {
            return Ok(plan);
        }
        return Search::prepare(query, &chains, request, budget, progress, pickup, prior).await?.solve(request).await;
    }
    let chains = match chains::capture(query).await {
        Ok(chains) => chains,
        Err(CommandError::CapExceeded(_)) => return Ok(incomplete_shove(request.head, &progress)),
        Err(error) => return Err(error),
    };
    let prior = project_prior(query, &chains, &request.replacements, &request.via_moves)?;
    if let Some(plan) = check_pickup(&prior.query, request, budget, progress.clone()).await? {
        return Ok(plan);
    }
    let board_view = query.authority().view().ok_or_else(|| CommandError::Unavailable("Missing board.".into()))?;
    let may_move = |index: usize| {
        let source = prior.source.get(index).copied().unwrap_or(index);
        let owner = prior.owner.get(index).copied().unwrap_or(source);
        !prior.frozen.contains(&owner)
            && (chains.tracks.get(&source).is_some_and(|track| !track.locked)
                || (request.mode == Mode::ShoveVias
                    && prior.query.objects().get(index).is_some_and(|object| {
                        object.kind == ObjectKind::Via
                            && Uuid::parse_str(&object.name)
                                .ok()
                                .and_then(|id| board_view.vias().binary_search_by_key(&id, |via| via.id).ok())
                                .is_some_and(|via| !board_view.vias()[via].locked)
                    })))
    };
    if let Some(plan) = super::search::fixed_via_gate((&prior.query).into(), request, budget, progress.clone(), &may_move).await? {
        return Ok(plan);
    }
    let pickup = pickup(&prior.query, request)?;
    let view = prior.as_view(query.objects());
    let mut plan = if request.mode == Mode::ShoveVias
        && let Some(plan) = joints::Motion::route(&prior.query, &chains, request, &pickup, budget, progress.clone(), view).await?
    {
        plan
    } else {
        Search::prepare(&prior.query, &chains, request, budget, progress, pickup, view).await?.solve(request).await?
    };
    if !request.via_moves.is_empty() && (plan.outcome == Outcome::Reached || plan.adjusted_target.is_some()) {
        merge_prior_vias(&mut plan, &request.via_moves);
    }
    Ok(plan)
}

/// Project all already-adopted track replacements and through-via moves into one obstacle query
/// while retaining chain-owner and base-object mappings. Prior moved vias and their attached track
/// chains stay frozen; ordinary prior displaced rails stay movable so a later leg can avoid or
/// reshove them at their actual displaced positions.
fn project_prior(
    query: &ClearanceQuery,
    chains: &Chains,
    replacements: &[Replacement],
    via_moves: &[ViaMove],
) -> Result<ProjectedPrior, CommandError> {
    let view = query.authority().view().ok_or_else(|| CommandError::Unavailable("Missing board.".into()))?;
    let via_map: BTreeMap<Uuid, Point> = via_moves.iter().map(|m| (m.via, m.at)).collect();
    let moved_centers: BTreeSet<(i64, i64)> = view.vias().iter().filter(|v| via_map.contains_key(&v.id)).map(|v| (v.at.x_nm, v.at.y_nm)).collect();
    let tracks_by_id: BTreeMap<Uuid, _> = view.tracks().iter().map(|t| (t.id, t)).collect();
    let repl_by_id: BTreeMap<Uuid, &Replacement> = replacements.iter().map(|r| (r.track, r)).collect();

    let base_len = query.objects().len();
    let mut items = query.objects().to_vec();
    let mut unchanged = vec![true; base_len];
    let mut displaced_islands = BTreeSet::new();
    let mut displaced_logical = BTreeSet::new();
    let mut owner = chains.owner.clone();
    let mut source: Vec<usize> = (0..base_len).collect();
    let mut frozen = BTreeSet::new();
    let mut replaced_owners = BTreeSet::new();
    let mut by_owner: BTreeMap<usize, Vec<Replacement>> = BTreeMap::new();

    for i in 0..base_len {
        match items[i].kind {
            ObjectKind::Via => {
                if let Ok(id) = Uuid::parse_str(&items[i].name)
                    && let Some(&at) = via_map.get(&id)
                {
                    items[i].at = at;
                    items[i].contour = Contour::capsule(at, at, items[i].contour.radius);
                    unchanged[i] = false;
                    displaced_islands.insert(items[i].island);
                    displaced_logical.extend(query.tie_logical_island(i));
                    frozen.insert(chains.owner[i]);
                }
            }
            ObjectKind::Track => {
                if let Ok(id) = Uuid::parse_str(&items[i].name)
                    && let Some(&replacement) = repl_by_id.get(&id)
                {
                    let chain_owner = chains.owner[i];
                    replaced_owners.insert(chain_owner);
                    by_owner.entry(chain_owner).or_default().push(replacement.clone());
                    if let Some(track) = tracks_by_id.get(&id)
                        && (moved_centers.contains(&(track.start.x_nm, track.start.y_nm))
                            || moved_centers.contains(&(track.end.x_nm, track.end.y_nm)))
                    {
                        frozen.insert(chain_owner);
                    }
                    let radius = items[i].contour.radius;
                    let first = &replacement.points[..2];
                    items[i].at = Point { x_nm: first[0].x_nm.midpoint(first[1].x_nm), y_nm: first[0].y_nm.midpoint(first[1].y_nm) };
                    items[i].contour = Contour::capsule(first[0], first[1], radius);
                    unchanged[i] = false;
                    displaced_islands.insert(items[i].island);
                    displaced_logical.extend(query.tie_logical_island(i));
                    for leg in replacement.points.windows(2).skip(1) {
                        let mut extra = items[i].clone();
                        extra.at = Point { x_nm: leg[0].x_nm.midpoint(leg[1].x_nm), y_nm: leg[0].y_nm.midpoint(leg[1].y_nm) };
                        extra.contour = Contour::capsule(leg[0], leg[1], radius);
                        items.push(extra);
                        unchanged.push(false);
                        owner.push(chain_owner);
                        source.push(i);
                    }
                }
            }
            _ => {}
        }
    }
    if !displaced_islands.is_empty() || !displaced_logical.is_empty() {
        for i in 0..base_len {
            if matches!(items[i].kind, ObjectKind::Track | ObjectKind::Via)
                && (displaced_islands.contains(&items[i].island)
                    || query.tie_logical_island(i).is_some_and(|logical| displaced_logical.contains(&logical)))
            {
                unchanged[i] = false;
            }
        }
    }
    Ok(ProjectedPrior { query: query.with_projected_objects(items, unchanged)?, owner, source, frozen, replaced_owners, by_owner })
}

/// Keep earlier moved vias ahead of any newly displaced vias.
fn merge_prior_vias(plan: &mut Plan, prior_vias: &[ViaMove]) {
    let mut vias = prior_vias.to_vec();
    for step in std::mem::take(&mut plan.via_moves) {
        if let Some(existing) = vias.iter_mut().find(|v| v.via == step.via) {
            *existing = step;
        } else {
            vias.push(step);
        }
    }
    plan.via_moves = vias;
}

/// A previously certified guide is one candidate for the new cursor. The whole
/// continuation must be certified again and never becomes part of the fixed gesture.
enum Approach {
    Walk(bool),
    BoardEdge,
    Continue(Vec<Point>),
    /// D-drag supplies exact existing segment endpoints, including non-posture angles.
    Drag(Vec<Point>),
}

/// Preserve earlier turns when possible, trying both ways to connect the last corner
/// to the cursor. Try joining before or after the last leg and keep the path bound.
fn continuations(request: &Request) -> Vec<Approach> {
    let previous = &request.previous;
    if previous.len() < 2 || previous.first() != Some(&request.head) || previous.last() == Some(&request.target) {
        return Vec::new();
    }
    let mut options = Vec::new();
    for length in [previous.len() - 1, previous.len()] {
        let shared = &previous[..length];
        for flipped in [request.flipped, !request.flipped] {
            let tail = super::posture::elbow(shared[length - 1], request.target, request.posture, flipped);
            let mut path = shared.to_vec();
            path.extend(tail.into_iter().skip(1));
            let path = super::walkaround::simplify(&path);
            if path.len() <= super::super::track::MAX_PATH_POINTS {
                options.push(Approach::Continue(path));
            }
        }
    }
    options
}

/// Use the same frozen pickup, protected contacts and fixed copper for every incoming
/// candidate. A failed cascade drops its own overlay before the next candidate is tried.
struct Search<'a> {
    query: &'a ClearanceQuery,
    base_objects: &'a [crate::board::clearance::Object],
    chains: &'a Chains,
    owner: &'a [usize],
    source: Option<&'a [usize]>,
    prior_replacements: Option<&'a BTreeMap<usize, Vec<Replacement>>>,
    geometry: ClearanceQuery,
    incoming: RouteFragments,
    pickup: Pickup,
    drag_directions: Option<Vec<(Point, Point)>>,
    fixed: Vec<(Contour, Vec<Uuid>)>,
    movable: BTreeSet<usize>,
    stats: ShoveStats,
    budget: usize,
    progress: Arc<AtomicUsize>,
}

impl<'a> Search<'a> {
    /// Resolve any projected object index back to its original index in the base query.
    fn source_of(&self, index: usize) -> usize {
        self.source.map_or(index, |source| source[index])
    }

    /// Capture immovable geometry once for the route search and all its cascades.
    async fn prepare(
        query: &'a ClearanceQuery,
        chains: &'a Chains,
        request: &Request,
        budget: usize,
        progress: Arc<AtomicUsize>,
        pickup: Pickup,
        prior: PriorView<'a>,
    ) -> Result<Self, CommandError> {
        let fixed: Vec<_> = request.fixed.iter().map(|p| p.geometry(query, &pickup.nets)).collect::<Result<_, _>>()?;
        let relevant_layers: BTreeSet<_> =
            std::iter::once(request.layer).chain(fixed.iter().flat_map(|(_, layers)| layers.iter().copied())).collect();
        let movable_tracks: BTreeSet<_> = chains
            .tracks
            .iter()
            .filter(|(i, t)| {
                !t.locked
                    && !prior.frozen.contains(&chains.owner[**i])
                    && relevant_layers.contains(&t.layer)
                    && !pickup.islands.contains(&query.objects()[**i].island)
                    && chains.units.contains_key(&chains.owner[**i])
            })
            .map(|(i, _)| *i)
            .collect();
        let movable: BTreeSet<_> = if let Some(source) = prior.source {
            (0..query.objects().len()).filter(|&i| movable_tracks.contains(&source[i])).collect()
        } else {
            movable_tracks
        };
        let units: BTreeSet<_> = movable.iter().map(|i| prior.owner[*i]).collect();
        let mut stats = ShoveStats::default();
        // Free ends and protected contacts are fixed graph anchors. Ordinary degree-two
        // bends remain soft hints, so an earlier displacement may move them later.
        let mut items = query.objects().to_vec();
        let mut first_anchor = BTreeMap::new();
        for root in &units {
            super::search::yield_unit().await;
            let chain = &chains.units[root];
            let protected: Vec<_> = chain.anchors.iter().filter(|a| a.protected).collect();
            let Some(first) = protected.first() else { continue };
            first_anchor.insert(*root, first.point);
            for (member, _) in &chain.members {
                items[*member].contour = Contour::capsule(first.point, first.point, query.objects()[*member].contour.radius);
            }
            for point in protected.iter().skip(1) {
                let mut anchor = query.objects()[*root].clone();
                anchor.contour = Contour::capsule(point.point, point.point, anchor.contour.radius);
                items.push(anchor);
            }
            let caps = chain.members.len() + protected.len() - 1;
            stats.fixed_anchor_objects += caps;
            stats.overlay_geometry_bytes += caps * (std::mem::size_of::<Contour>() + std::mem::size_of::<Uuid>());
        }
        for i in chains.owner.len()..query.objects().len() {
            if let Some(&point) = first_anchor.get(&prior.owner[i]) {
                items[i].contour = Contour::capsule(point, point, query.objects()[i].contour.radius);
            }
        }
        let geometry = query.with_objects(items)?;
        let mut incoming = RouteFragments::default();
        add_path(&mut incoming, &geometry, &fixed, pickup.source, &mut ShoveStats::default()).await?;
        incoming.finish_gesture();
        Ok(Self {
            query,
            base_objects: prior.base_objects.unwrap_or_else(|| query.objects()),
            chains,
            owner: prior.owner,
            source: prior.source,
            prior_replacements: prior.replacements,
            geometry,
            incoming,
            pickup,
            drag_directions: None,
            fixed,
            movable,
            stats,
            budget,
            progress,
        })
    }

    /// Try both elbow directions before carrying turns forward from an earlier cursor target.
    /// All approaches use the same exact clearance and contact rules.
    async fn solve(&self, request: &Request) -> Result<Plan, CommandError> {
        let guides = [Approach::Walk(request.flipped), Approach::Walk(!request.flipped)]
            .into_iter()
            .chain([Approach::BoardEdge, Approach::BoardEdge])
            .chain(std::iter::once_with(|| continuations(request)).flatten());
        self.solve_guides(request, guides).await
    }

    /// Certify each guide and propagate its collisions under the same gesture budget.
    async fn solve_guides(&self, request: &Request, guides: impl Iterator<Item = Approach>) -> Result<Plan, CommandError> {
        let nets = &self.pickup.nets;
        let clearance_nm = self.query.membership_clearance(nets, nets);
        let reuse_previous = request.previous.last() != Some(&request.target) || legal_incoming(request, &request.previous, clearance_nm).await;
        let incoming = RouteObstacles::new(&self.geometry, &self.incoming);
        let fixed_segments = request.fixed.iter().filter(|piece| matches!(piece, FixedCopper::Segment { .. })).count();
        let mut tested = Vec::new();
        let mut edge_approaches = Vec::new();
        let mut stats = self.stats.clone();
        let mut blocker = None;
        let mut incomplete = false;
        for guide in guides {
            if self.progress.load(Ordering::Relaxed) >= self.budget {
                incomplete = true;
                break;
            }
            let mut route = request.clone();
            if !reuse_previous {
                route.previous.clear();
            }
            let mut proposed = match guide {
                Approach::Walk(flipped) => {
                    route.flipped = flipped;
                    let plan = super::search::walk(incoming, &route, self.budget, self.progress.clone()).await?;
                    if let Some(edge) = plan.adjusted_target {
                        // Try the prefix nearest the cursor first, so an elbow that
                        // hits the edge early cannot stop the preview along it.
                        let dx = i128::from(edge.x_nm) - i128::from(request.target.x_nm);
                        let dy = i128::from(edge.y_nm) - i128::from(request.target.y_nm);
                        edge_approaches.push((dx * dx + dy * dy, flipped, plan));
                        continue;
                    }
                    plan
                }
                Approach::BoardEdge => {
                    let Some((index, _)) = edge_approaches.iter().enumerate().min_by_key(|(_, (distance, _, _))| *distance) else {
                        continue;
                    };
                    let (_, flipped, plan) = edge_approaches.swap_remove(index);
                    route.flipped = flipped;
                    plan
                }
                Approach::Drag(points) => Plan {
                    points,
                    narrowed: None,
                    outcome: Outcome::Reached,
                    adjusted_target: None,
                    start_blocked: false,
                    start_blocker: None,
                    replacements: Vec::new(),
                    via_moves: Vec::new(),
                    shove: None,
                    blocker: None,
                    collisions: Default::default(),
                    probes: self.progress.load(Ordering::Relaxed),
                },
                Approach::Continue(points) => {
                    if tested.contains(&points) {
                        continue;
                    }
                    let mut walker = super::walkaround::Walker::new(incoming, &route, self.budget, self.progress.clone())?;
                    match walker.certify_candidate(&points).await {
                        Ok(Some(plan)) => plan,
                        Ok(None) => {
                            tested.push(points);
                            continue;
                        }
                        Err(super::walkaround::Stop::Exhausted) => {
                            incomplete = true;
                            continue;
                        }
                        Err(super::walkaround::Stop::Failed(error)) => return Err(error),
                    }
                }
            };
            let adjusted_target = proposed.adjusted_target.take();
            if let Some(target) = adjusted_target {
                route.target = target;
                proposed.outcome = Outcome::Reached;
            }
            if proposed.outcome != Outcome::Reached {
                if proposed.start_blocked {
                    let mut refused = proposed;
                    refused.shove = Some(stats);
                    return Ok(refused);
                }
                incomplete |= proposed.outcome == Outcome::Incomplete;
                blocker = self.prefer_stationary(proposed.blocker, blocker);
                continue;
            }
            if tested.contains(&proposed.points) {
                continue;
            }
            tested.push(proposed.points.clone());
            // Dragged pieces can branch. Only an incoming route is one contiguous stroke.
            if self.drag_directions.is_none() {
                if fixed_segments + proposed.points.len() > crate::board::track::MAX_PATH_POINTS {
                    incomplete = true;
                    continue;
                }
                if !legal_incoming(&route, &proposed.points, clearance_nm).await {
                    continue;
                }
            }
            let orders = [(false, route.flipped), (true, route.flipped), (false, !route.flipped), (true, !route.flipped)];
            let walk = orders.map(|(reverse, flipped)| Cascade::Walk { reverse, flipped, posture: route.posture, keep_bends: true });
            // A square return is also a legal diagonal-route candidate. Try it
            // when a short chamfer would break the full run's return spacing.
            let square = (route.posture == Posture::Diagonal)
                .then(|| orders.map(|(reverse, flipped)| Cascade::Walk { reverse, flipped, posture: Posture::Orthogonal, keep_bends: true }))
                .into_iter()
                .flatten();
            // A short move can still need a deeper shove when a distant leg
            // blocks the group's return. Sample room ahead in clearance-sized
            // steps that grow with the approach and share its probe budget.
            let first = route.width_nm + self.query.authority().clearance_nm() + 2;
            let extent = (route.target.x_nm - route.head.x_nm).abs().max((route.target.y_nm - route.head.y_nm).abs());
            let advances =
                std::iter::once(0).chain(std::iter::successors(Some(first), |step| step.checked_mul(2)).take_while(|step| *step <= extent));
            let shared = advances.flat_map(|advance| [true, false].map(move |positive| Cascade::Shared { positive, advance }));
            // A bend may clear on its own but trap the return between it and a
            // neighboring attachment. Retry with only the protected anchors fixed.
            let reopen = orders.map(|(reverse, flipped)| Cascade::Walk { reverse, flipped, posture: route.posture, keep_bends: false });
            let local = self.drag_directions.as_ref().map(|_| Cascade::Local);
            for strategy in local.into_iter().chain(walk).chain(shared).chain(square).chain(reopen) {
                let mut attempt = self.propagate(&route, proposed.clone(), strategy).await?;
                let mut attempt_stats = attempt.shove.take().unwrap_or_default();
                let could_retry = attempt_stats.queued_tracks > 0 && self.progress.load(Ordering::Relaxed) < self.budget;
                attempt_stats.include_previous(&stats);
                stats = attempt_stats;
                if attempt.outcome == Outcome::Reached {
                    if let Some(last_legal) = adjusted_target {
                        attempt.outcome = Outcome::Blocked { last_legal };
                        attempt.adjusted_target = Some(last_legal);
                    }
                    attempt.shove = Some(stats);
                    return Ok(attempt);
                }
                incomplete |= attempt.outcome == Outcome::Incomplete;
                blocker = self.prefer_stationary(attempt.blocker, blocker);
                if !could_retry {
                    break;
                }
            }
        }
        let probes = self.progress.load(Ordering::Relaxed);
        let incomplete = incomplete || probes >= self.budget;
        Ok(Plan {
            adjusted_target: None,
            start_blocked: false,
            start_blocker: None,
            via_moves: Vec::new(),
            replacements: Vec::new(),
            shove: Some(stats),
            points: vec![request.head],
            narrowed: None,
            outcome: if incomplete { Outcome::Incomplete } else { Outcome::Blocked { last_legal: request.head } },
            blocker: if incomplete { None } else { blocker },
            collisions: Default::default(),
            probes,
        })
    }

    /// Whether `index` addresses a captured board object this search never moves: a via,
    /// pad, arc, zone, locked or out-of-scope track. Anchor caps appended to the search
    /// geometry carry a movable track's identity and do not count.
    fn stationary(&self, index: usize) -> bool {
        index < self.query.objects().len() && !self.movable.contains(&index)
    }

    /// Whether `name` identifies a stationary board object (see [`Self::stationary`]).
    fn names_stationary(&self, name: &str) -> bool {
        self.query.objects().iter().enumerate().any(|(index, object)| object.name == name && self.stationary(index))
    }

    /// Combine the blocker of a newer failed attempt with the one kept so far. The newer
    /// name wins unless only the kept one is stationary: an obstacle the user must move is
    /// more useful than a track the shove could not displace, whichever attempt found it.
    fn prefer_stationary(&self, newer: Option<String>, kept: Option<String>) -> Option<String> {
        match (newer, kept) {
            (Some(newer), Some(kept)) if newer != kept && !self.names_stationary(&newer) && self.names_stationary(&kept) => Some(kept),
            (newer, kept) => newer.or(kept),
        }
    }

    /// Attribute a blocked displacement walk to what stopped it. A stationary blocker the
    /// walk already named is kept; otherwise the first stationary object any of its probes
    /// met replaces a movable or missing name. With none (only the outline, a keepout or
    /// planner copper stood in the way) the walk's own blocker is left for the caller,
    /// which then names the pushed track.
    fn attribute_displacement(&self, walker: &super::walkaround::Walker<'_>, plan: &mut Plan) {
        if !matches!(plan.outcome, Outcome::Blocked { .. }) || plan.blocker.as_deref().is_some_and(|name| self.names_stationary(name)) {
            return;
        }
        if let Some(name) = walker.first_met(|index| self.stationary(index)) {
            plan.blocker = Some(name);
        }
    }

    /// Run a nested walk with inherited source intent; its probes charge the global gesture
    /// budget. A blocked result names the stationary obstacle that stopped the displacement
    /// when one was met (see [`Self::attribute_displacement`]).
    async fn displace(
        &self,
        query: RouteObstacles<'_>,
        request: &Request,
        object: &Object,
        contacts: Option<BTreeSet<String>>,
        incoming: Push,
        refinement_remaining: &mut usize,
    ) -> Result<Plan, CommandError> {
        let budget = self.budget;
        let mut walker = super::walkaround::Walker::new(query, request, budget, self.progress.clone())?;
        walker.inherit(object, contacts);
        walker.push_forward(request.head, request.target, incoming.from, incoming.toward);
        let first = match walker.run(request).await {
            Ok(plan) if plan.outcome == Outcome::Reached => {
                return walker.polish_displacement(plan, request, refinement_remaining, true).await;
            }
            Ok(mut plan) if plan.start_blocked => {
                self.attribute_displacement(&walker, &mut plan);
                return Ok(plan);
            }
            Err(super::walkaround::Stop::Failed(error)) => return Err(error),
            first => first,
        };
        if walker.probes() < budget {
            match walker.parallel_alternatives(request).await {
                Ok(Some(plan)) => return walker.polish_displacement(plan, request, refinement_remaining, false).await,
                Err(super::walkaround::Stop::Failed(error)) => return Err(error),
                Err(super::walkaround::Stop::Exhausted) => {
                    return Ok(Plan {
                        adjusted_target: None,
                        start_blocked: false,
                        start_blocker: None,
                        via_moves: Vec::new(),
                        replacements: Vec::new(),
                        shove: None,
                        points: vec![request.head],
                        narrowed: None,
                        outcome: Outcome::Incomplete,
                        blocker: None,
                        collisions: Default::default(),
                        probes: walker.probes(),
                    });
                }
                Ok(None) => {}
            }
        }
        match first {
            Ok(mut plan) => {
                plan.probes = walker.probes();
                self.attribute_displacement(&walker, &mut plan);
                Ok(plan)
            }
            Err(super::walkaround::Stop::Exhausted) => Ok(Plan {
                adjusted_target: None,
                start_blocked: false,
                start_blocker: None,
                via_moves: Vec::new(),
                replacements: Vec::new(),
                shove: None,
                points: vec![request.head],
                narrowed: None,
                outcome: Outcome::Incomplete,
                blocker: None,
                collisions: Default::default(),
                probes: walker.probes(),
            }),
            Err(super::walkaround::Stop::Failed(error)) => Err(error),
        }
    }

    /// Hold each displaced leg of one run to placement's local-contact rule before the run
    /// joins the plan. With same-net merging off, a run's contact list exempts copper by name
    /// along its whole new path, while placement accepts that copper within clearance only
    /// near the contact its own source track already had. A leg is checked against stationary
    /// copper and against `placed`, the final legs of runs displaced earlier in this plan.
    /// Each leg probe charges the gesture budget. Earlier legs whose bounds lie a full clearance
    /// away are skipped without an exact gap, and the job yields after every `PLACED_BATCH` of
    /// them, so a wide cascade stays responsive. Returns `false` with `blocker` naming the
    /// copper a leg would newly meet, or with `blocker` unchanged when the budget ran out.
    async fn keeps_local_contacts(
        &self,
        chain: &chains::Chain,
        parts: &[Replacement],
        replaced: &BTreeSet<usize>,
        placed: &[PlacedLeg],
        blocker: &mut Option<String>,
    ) -> Result<bool, CommandError> {
        let (query, chains) = (self.query, self.chains);
        for &(member, _) in &chain.members {
            let track = &chains.tracks[&member];
            let Some(part) = parts.iter().find(|part| part.track == track.id) else { continue };
            let nets = &query.objects()[member].intended_nets;
            for leg in part.points.windows(2) {
                if !charge(&self.progress, self.budget).await {
                    return Ok(false);
                }
                let contour = Contour::capsule(leg[0], leg[1], track.width_nm as f64 / 2.);
                let result = query.probe_membership_excluding(&contour, &[track.layer], nets, |i| replaced.contains(&self.owner[i]))?;
                for hit in result.decisions {
                    let other = &query.objects()[hit.second];
                    let other_source = self.source.map_or(hit.second, |source| source[hit.second]);
                    // Bridges, mechanical copper and copper off the contact list keep their own checks.
                    if hit.gap_nm < hit.clearance_nm as f64
                        && !other.mechanical
                        && !query.is_tie_bridge(hit.second)
                        && chain.contacts.contains(&other.name)
                        && !keeps_local_contact(chains, self.base_objects, member, other_source, &contour, &other.contour, hit.clearance_nm as f64)
                    {
                        *blocker = Some(other.name.clone());
                        return Ok(false);
                    }
                }
                let reach = contour.bounds();
                for (earlier, (moved, bounds, shape)) in placed.iter().enumerate() {
                    if earlier % PLACED_BATCH == PLACED_BATCH - 1 {
                        super::search::yield_unit().await;
                    }
                    let other = &self.base_objects[*moved];
                    if !other.layers.contains(&track.layer) {
                        continue;
                    }
                    let clearance = query.membership_clearance(nets, &other.intended_nets) as f64;
                    if !apart(&reach, bounds, clearance)
                        && contour.gap(shape) < clearance
                        && !keeps_local_contact(chains, self.base_objects, member, *moved, &contour, shape, clearance)
                    {
                        *blocker = Some(other.name.clone());
                        return Ok(false);
                    }
                }
            }
        }
        Ok(true)
    }

    /// Displace a finite queue around one certified incoming path. Each strategy
    /// starts with a fresh overlay, and failure discards every speculative displacement.
    async fn propagate(&self, request: &Request, mut plan: Plan, strategy: Cascade) -> Result<Plan, CommandError> {
        let (query, chains, budget, progress) = (self.query, self.chains, self.budget, &self.progress);
        let Pickup { source: origin, nets, islands } = &self.pickup;
        let origin = *origin;
        let movable = &self.movable;
        let mut stats = self.stats.clone();
        stats.attempts = 1;
        stats.used_walkaround = plan.points != super::posture::elbow(request.head, request.target, request.posture, request.flipped);
        let fixed = &self.fixed;
        let mut overlay = RouteFragments::default();
        add_path(&mut overlay, &self.geometry, fixed, origin, &mut stats).await?;
        let mut incomplete = false;
        let pieces: Vec<_> =
            plan.points.windows(2).map(|p| (Contour::capsule(p[0], p[1], request.width_nm as f64 / 2.), vec![request.layer])).collect();
        add_path(&mut overlay, &self.geometry, &pieces, origin, &mut stats).await?;
        overlay.finish_gesture();
        let fixed_count = fixed.len();
        let mut route = fixed.clone();
        route.extend(pieces);
        let mut queue = BTreeSet::new();
        let mut pushes = BTreeMap::new();
        let mut replaced = BTreeSet::new();
        let fixed_segments = request.fixed.iter().filter(|piece| matches!(piece, FixedCopper::Segment { .. })).count();
        let prior_extra: usize =
            self.prior_replacements.into_iter().flat_map(|map| map.values()).flatten().map(|r| r.points.len().saturating_sub(2)).sum();
        let mut segment_count = self.chains.tracks.len() + prior_extra + fixed_segments + plan.points.len().saturating_sub(1);
        let mut refinement_remaining = self.budget / REFINEMENT_BUDGET_DIVISOR;
        let mut replacements = Vec::new();
        // Final legs of every run displaced so far, by source member.
        let mut placed: Vec<PlacedLeg> = Vec::new();
        let mut legal = segment_count <= MAX_TRACKS
            && Propagation {
                chains,
                owner: self.owner,
                movable,
                replaced: &replaced,
                queue: &mut queue,
                pushes: &mut pushes,
                incoming: None,
                contact_exemptions: None,
                original_anchors: None,
                drag_directions: self.drag_directions.as_deref(),
                blocker: &mut plan.blocker,
                stats: &mut stats,
                progress,
                budget,
            }
            .enqueue(query, &route, nets, islands)
            .await?;
        incomplete |= segment_count > MAX_TRACKS;
        let (mut corridor, reverse_displacements, displacement_flipped, displacement_posture, keep_bends) = match strategy {
            Cascade::Local => (None, false, request.flipped, request.posture, false),
            Cascade::Walk { reverse, flipped, posture, keep_bends } => (None, reverse, flipped, posture, keep_bends),
            Cascade::Shared { .. } => {
                let corridor = corridor::Corridor::new(self, request, &plan, &route, &queue, &pushes, strategy);
                legal &= corridor.is_some();
                (corridor, false, request.flipped, request.posture, true)
            }
        };
        while legal && !queue.is_empty() {
            super::search::yield_unit().await;
            let Some(source) = queue.iter().copied().min_by(|a, b| compare_pushes(query, &pushes, a, b)) else {
                break;
            };
            queue.remove(&source);
            let incoming = pushes[&source];
            if !replaced.insert(source) {
                incomplete = true;
                legal = false;
                break;
            }
            let object = &query.objects()[source];
            let chain = &chains.units[&source];
            let track = &chains.tracks[&source];
            let contacts = (!request.merge_same_net).then(|| chain.contacts.clone());
            let obstacles = RouteObstacles::new(&self.geometry, &overlay);
            let path = if matches!(strategy, Cascade::Local) {
                match local::path(self, obstacles, request, source, incoming).await {
                    Ok(Some(path)) => path,
                    Ok(None) => {
                        plan.blocker = Some(query.objects()[incoming.hit].name.clone());
                        legal = false;
                        break;
                    }
                    Err(super::walkaround::Stop::Exhausted) => {
                        incomplete = true;
                        legal = false;
                        break;
                    }
                    Err(super::walkaround::Stop::Failed(error)) => return Err(error),
                }
            } else if let Some(shared) = corridor.as_mut().filter(|_| track.layer == request.layer) {
                match shared.path(self, obstacles, request, source, incoming).await {
                    Ok(Some(path)) => path,
                    Ok(None) => {
                        plan.blocker = Some(object.name.clone());
                        legal = false;
                        break;
                    }
                    Err(super::walkaround::Stop::Exhausted) => {
                        incomplete = true;
                        legal = false;
                        break;
                    }
                    Err(super::walkaround::Stop::Failed(error)) => return Err(error),
                }
            } else {
                let mut retained = Vec::new();
                for (position, anchor) in chain.anchors.iter().enumerate() {
                    if anchor.protected {
                        retained.push(position);
                        continue;
                    }
                    if !keep_bends {
                        continue;
                    }
                    let probe = Request {
                        head: anchor.point,
                        target: anchor.point,
                        layer: track.layer,
                        width_nm: track.width_nm,
                        previous: Vec::new(),
                        origin: None,
                        fixed: Vec::new(),
                        replacements: Vec::new(),
                        via_moves: Vec::new(),
                        mode: Mode::Walkaround,
                        merge_same_net: request.merge_same_net,
                        posture: displacement_posture,
                        flipped: request.flipped,
                    };
                    let mut walker = super::walkaround::Walker::new(obstacles, &probe, budget, progress.clone())?;
                    walker.inherit(object, contacts.clone());
                    match walker.displacement_anchor(anchor.point).await {
                        Ok(true) => retained.push(position),
                        Ok(false) => {}
                        Err(super::walkaround::Stop::Failed(error)) => return Err(error),
                        Err(super::walkaround::Stop::Exhausted) => {
                            incomplete = true;
                            legal = false;
                            break;
                        }
                    }
                }
                if !legal {
                    break;
                }
                let Some(first) = retained.first() else {
                    incomplete = true;
                    legal = false;
                    break;
                };
                let mut path = vec![chain.anchors[*first].point];
                for interval in retained.windows(2) {
                    let anchor = [chain.anchors[interval[0]].point, chain.anchors[interval[1]].point];
                    let mut displaced = Request {
                        head: anchor[0],
                        target: anchor[1],
                        layer: track.layer,
                        origin: None,
                        width_nm: track.width_nm,
                        posture: displacement_posture,
                        flipped: displacement_flipped,
                        previous: chain.anchors[interval[0]..=interval[1]].iter().map(|a| a.point).collect(),
                        mode: Mode::Walkaround,
                        merge_same_net: request.merge_same_net,
                        fixed: Vec::new(),
                        replacements: Vec::new(),
                        via_moves: Vec::new(),
                    };
                    if reverse_displacements {
                        std::mem::swap(&mut displaced.head, &mut displaced.target);
                        displaced.flipped = !displaced.flipped;
                    }
                    let mut result = self.displace(obstacles, &displaced, object, contacts.clone(), incoming, &mut refinement_remaining).await?;
                    if result.outcome != Outcome::Reached {
                        incomplete |= result.outcome == Outcome::Incomplete;
                        // `displace` names the stationary obstacle it met; a displacement
                        // stopped only by the outline or keepouts names the pushed track.
                        plan.blocker = result.blocker.or_else(|| Some(object.name.clone()));
                        legal = false;
                        break;
                    }
                    if reverse_displacements {
                        result.points.reverse();
                    }
                    path.extend(result.points.into_iter().skip(1));
                    if path.len() > super::super::track::MAX_PATH_POINTS {
                        incomplete = true;
                        legal = false;
                        break;
                    }
                }
                if !legal {
                    break;
                }
                path
            };
            let Some(parts) = split_chain(chains, source, &path) else {
                incomplete = true;
                legal = false;
                break;
            };
            if let Some(prior) = self.prior_replacements.and_then(|map| map.get(&source)) {
                let old_extra: usize = prior.iter().map(|r| r.points.len().saturating_sub(2)).sum();
                segment_count = segment_count.saturating_sub(old_extra);
            }
            segment_count += parts.iter().map(|part| part.points.len().saturating_sub(2)).sum::<usize>();
            if segment_count > MAX_TRACKS {
                incomplete = true;
                legal = false;
                break;
            }
            if !chains.legal_replacements(query, chain, &parts, request.merge_same_net).await? {
                legal = false;
                plan.blocker = Some(object.name.clone());
                break;
            }
            // A drag commits under its own joint rules; a new route commits under this one.
            if !request.merge_same_net && self.drag_directions.is_none() {
                if !self.keeps_local_contacts(chain, &parts, &replaced, &placed, &mut plan.blocker).await? {
                    legal = false;
                    break;
                }
                placed.extend(final_legs(chains, chain, &parts));
            }
            let pieces: Vec<_> = path.windows(2).map(|p| (Contour::capsule(p[0], p[1], track.width_nm as f64 / 2.), vec![track.layer])).collect();
            add_path(&mut overlay, &self.geometry, &pieces, Some(source), &mut stats).await?;
            legal = Propagation {
                chains,
                owner: self.owner,
                movable,
                replaced: &replaced,
                queue: &mut queue,
                pushes: &mut pushes,
                incoming: Some(incoming),
                contact_exemptions: contacts.as_ref(),
                original_anchors: matches!(strategy, Cascade::Local).then_some(chain.anchors.as_slice()),
                drag_directions: None,
                blocker: &mut plan.blocker,
                stats: &mut stats,
                progress,
                budget,
            }
            .enqueue(query, &pieces, &object.intended_nets, &[object.island].into_iter().collect())
            .await?;
            replacements.extend(parts);
            stats.displaced_tracks = replacements.len();
        }
        if legal && fixed_count != 0 {
            let view = query.authority().view().ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
            let outline = view.outline_edges();
            if !outline.polygons.is_empty() {
                let baseline = query.authority().rules().values;
                for (contour, layers) in &route[..fixed_count] {
                    if !charge(progress, budget).await {
                        incomplete = true;
                        legal = false;
                        break;
                    }
                    let result = query.probe_membership_excluding(contour, layers, nets, |i| replaced.contains(&self.owner[i]))?;
                    let rules = result.probe_rules.as_ref().map_or(baseline, |p| p.hard_values(baseline));
                    if !outline.allows_copper(contour, rules.edge_clearance_nm) {
                        legal = false;
                        break;
                    }
                }
            }
        }
        if legal {
            if let Some(prior_replacements) = self.prior_replacements {
                for (owner, prior) in prior_replacements {
                    if !replaced.contains(owner) {
                        replacements.extend(prior.iter().cloned());
                    }
                }
            }
            replacements.sort_by_key(|r| r.track);
            stats.displaced_tracks = replacements.len();
            plan.replacements = replacements;
            plan.probes = progress.load(Ordering::Relaxed);
            plan.shove = Some(stats);
            return Ok(plan);
        }
        // A head-only refusal lets interactive clients retain their last valid shove preview.
        // No unvalidated prefix or partial replacement can become placement authority.
        plan.points = vec![request.head];
        plan.probes = progress.load(Ordering::Relaxed);
        plan.outcome = if incomplete || plan.probes >= budget { Outcome::Incomplete } else { Outcome::Blocked { last_legal: request.head } };
        if incomplete || plan.probes >= budget {
            plan.blocker = None;
        }
        plan.shove = Some(stats);
        Ok(plan)
    }
}

/// Command schemas expose bounded primitive geometry rather than captured source indices.
pub(crate) fn fixed_schema() -> Value {
    let point = crate::point_schema();
    json!({"type":"array","maxItems":super::super::track::MAX_PATH_POINTS*2,"items":{"oneOf":[
        {"type":"object","properties":{"kind":{"const":"segment"},"start":point,"end":point,"layer":{"type":"string","format":"uuid"},"width_nm":{"type":"integer","minimum":super::super::track::MIN_WIDTH_NM,"maximum":super::super::track::MAX_WIDTH_NM}},"required":["kind","start","end","layer","width_nm"],"additionalProperties":false},
        {"type":"object","properties":{"kind":{"const":"via"},"at":point,"diameter_nm":{"type":"integer","minimum":super::super::track::MIN_VIA_DRILL_NM+1,"maximum":super::super::track::MAX_VIA_DIAMETER_NM}},"required":["kind","at","diameter_nm"],"additionalProperties":false}
    ]}})
}

/// Validate catalog shapes before source capture; actual layer ownership is checked by planning.
pub(crate) fn valid_fixed(value: &Value) -> bool {
    serde_json::from_value::<Vec<FixedCopper>>(value.clone()).is_ok_and(|pieces| {
        pieces.len() <= super::super::track::MAX_PATH_POINTS * 2
            && pieces.iter().all(|piece| match piece {
                FixedCopper::Segment { start, end, layer, width_nm } => {
                    start != end && !layer.is_nil() && Contour::segment(*start, *end, *width_nm).is_ok()
                }
                FixedCopper::Via { at, diameter_nm } => {
                    crate::wire::valid_point(at)
                        && (super::super::track::MIN_VIA_DRILL_NM + 1..=super::super::track::MAX_VIA_DIAMETER_NM).contains(diameter_nm)
                }
            })
    })
}

#[cfg(test)]
mod tests;
