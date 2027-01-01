//! Immutable board copper queries. Candidate enumeration is conservative and independent of
//! contact/separation predicates; the exhaustive path is a reference for later spatial indexes.
use super::{
    arc::geometry::ArcGeometry,
    footprint_rule_area::{CopperKeepouts, Restriction},
    geometry::Contour,
    pad_groups::{DirectPadTies, allows_direct_pad_tie},
    pair_index::{PairIndex, PairStep, PairWalk},
    post_machining::NpthStack,
    track::{
        Copper, Land, Via, islands_with_workers, lands, lands_from_footprints, with_logical_pad_contacts, with_logical_pad_contacts_with_workers,
    },
    view::{BoardTarget, BoardView, FootprintView},
};
use crate::{CommandError, Project, Session, schematic::Point};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, OnceLock, Weak},
};
use uuid::Uuid;

pub(super) mod index;
pub(super) use index::Tree as BoundsIndex;
mod overlay;
mod routing;
#[cfg(test)]
pub(super) use routing::ROUTE_VISITS;
pub(super) use routing::{RouteBatch, RouteFragments, RouteObstacles};
pub(crate) mod preparation;
pub use overlay::{ObstacleId, Overlay, OverlayDecision, OverlayResults};

/// At most one prepared geometry per session, shared across its views without retaining history
/// snapshots. A contended/poisoned cache is a miss; no geometry is built while holding its lock.
#[derive(Clone)]
pub(crate) struct Cached {
    snapshot: Weak<Project>,
    target: BoardTarget,
    geometry: Arc<BoardGeometry>,
}

impl Cached {
    /// Pair prepared geometry with its snapshot if the board meets every clearance-query
    /// precondition, or return `None`. This scans footprints and may project the whole board's
    /// holes, so background jobs call it on their worker.
    pub(super) fn verify(snapshot: &Arc<Project>, target: BoardTarget, geometry: &Arc<BoardGeometry>) -> Option<Self> {
        let view = snapshot.board_view(target)?;
        view.require_no_teardrops().ok()?;
        view.require_pad_group_drc_support().ok()?;
        view.require_post_machining_support().ok()?;
        Some(Self { snapshot: Arc::downgrade(snapshot), target, geometry: Arc::clone(geometry) })
    }
}

impl std::fmt::Debug for Cached {
    /// Show cache size without traversing model data or exposing a stale snapshot as current.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cached").field("target", &self.target).field("objects", &self.geometry.items.len()).finish()
    }
}

/// Runtime source authority. Snapshot-local object/net indices have meaning only under this
/// authority; neither these indices nor this token are persisted as net bindings.
#[derive(Clone, Debug)]
pub struct Authority {
    snapshot: Arc<Project>,
    fill_authority: Arc<()>,
    session: Arc<()>,
    target: BoardTarget,
    opening: u64,
    revision: u64,
    clearance_nm: i64,
    rules: super::rules::Effective,
    class_rules: Option<Arc<super::class_rules::Context>>,
    route_keepouts: Arc<OnceLock<Result<CopperKeepouts, String>>>,
}

impl Authority {
    /// The explicit project and physical board checked.
    pub fn target(&self) -> BoardTarget {
        self.target
    }
    /// The session revision captured before preparing geometry and intended membership.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// Conservative broad-phase spacing, including all captured object classes. Each decision
    /// reports its actual pair threshold; diagnostic overrides cannot weaken class requirements.
    pub fn clearance_nm(&self) -> i64 {
        self.clearance_nm
    }
    /// Shared resolved values and provenance captured with the immutable board.
    pub fn rules(&self) -> &super::rules::Effective {
        &self.rules
    }
    /// Captured per-object class contributions, origins and conflicts. Object addresses and
    /// profile indices expire with this authority; board-default-only queries omit the context.
    pub fn class_rules(&self) -> Option<&super::class_rules::Context> {
        self.class_rules.as_deref()
    }
    /// The captured board, for engine consumers that need more of the same snapshot than copper.
    pub(crate) fn view(&self) -> Option<BoardView<'_>> {
        self.snapshot.board_view(self.target)
    }
    /// The immutable project snapshot captured by this authority.
    pub(crate) fn snapshot(&self) -> &Arc<Project> {
        &self.snapshot
    }
    /// Check after copying pour policy: explicit changes always replace the token, even on refill.
    pub(super) fn fill_is_current(&self) -> bool {
        Arc::ptr_eq(&self.fill_authority, &self.snapshot.fill_authority())
    }
    /// Completed zone fill of the captured board under this capture's pour authority, read
    /// without starting, claiming or waiting for fill work. `None` means pours are pending,
    /// failed or removed, or that a repour, removal or source change has replaced the fill
    /// since capture; consumers must then stay conservative rather than assume no copper.
    pub(super) fn ready_fill(&self) -> Option<Arc<super::fill::Fill>> {
        let (authority, observation) = self.view()?.observe_zone_fill();
        match observation {
            super::fill::FillObservation::Ready { fill, .. } if Arc::ptr_eq(&authority, &self.fill_authority) => Some(fill),
            _ => None,
        }
    }
    /// Check whether two captures address the same board in the same open session.
    pub(super) fn same_open_board(&self, other: &Self) -> bool {
        self.target == other.target && self.opening == other.opening && Arc::ptr_eq(&self.session, &other.session)
    }
    /// Prepare footprint routing restrictions once for each captured geometry authority.
    fn route_keepouts(&self) -> Result<&CopperKeepouts, CommandError> {
        self.route_keepouts
            .get_or_init(|| self.view().ok_or_else(|| "The captured board is no longer available.".into()).and_then(CopperKeepouts::new))
            .as_ref()
            .map_err(|why| CommandError::Unavailable(why.clone()))
    }
    /// Return the first authored area the proposed copper would violate, with the pads whose nets
    /// it does allow. `nets` are the copper's intended memberships, which an area can let through.
    pub(super) fn restricted_area(
        &self,
        contour: &Contour,
        layers: &[Uuid],
        restriction: Restriction,
        nets: &[usize],
    ) -> Result<Option<String>, CommandError> {
        self.route_keepouts()?
            .matches(contour, layers, restriction, nets, None)
            .next()
            .map(|result| result.map(|hit| hit.text()))
            .transpose()
            .map_err(CommandError::Unavailable)
    }
    /// Reject another session, reopen, Undo/Redo, authored edits or explicit pour changes.
    /// Rule overrides are immutable inputs: a different override requires a new query.
    pub fn is_current(&self, session: &Session) -> bool {
        Arc::ptr_eq(&self.fill_authority, &self.snapshot.fill_authority())
            && Arc::ptr_eq(&self.session, &session.clearance_identity)
            && self.opening == session.history_root_revision()
            && self.revision == session.revision()
            && session.snapshot().is_some_and(|current| Arc::ptr_eq(&self.snapshot, &current))
            && self.snapshot.board_view(self.target).is_some()
    }
}

/// Identity of one prepared query without retaining its snapshot: the same snapshot, session,
/// opening, revision, prepared objects and rule capture. Snapshot-local object indices taken
/// from that query are meaningful only for another query that matches this binding.
#[derive(Clone, Debug)]
pub(crate) struct QueryBinding {
    snapshot: Weak<Project>,
    fill_authority: Weak<()>,
    session: Weak<()>,
    geometry: Weak<BoardGeometry>,
    target: BoardTarget,
    opening: u64,
    revision: u64,
    clearance_nm: i64,
    rules: super::rules::Effective,
}

/// Why a query does not match a [`QueryBinding`], checked in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BindingMismatch {
    Target,
    Revision,
    Rules,
    Snapshot,
}

impl QueryBinding {
    /// Compare by pointer identity; a held weak reference keeps each address from being reused.
    pub(crate) fn check(&self, query: &ClearanceQuery) -> Result<(), BindingMismatch> {
        let authority = &query.authority;
        if self.target != authority.target {
            return Err(BindingMismatch::Target);
        }
        if self.revision != authority.revision || self.opening != authority.opening {
            return Err(BindingMismatch::Revision);
        }
        if self.clearance_nm != authority.clearance_nm || self.rules != authority.rules {
            return Err(BindingMismatch::Rules);
        }
        let same = Weak::ptr_eq(&self.snapshot, &Arc::downgrade(&authority.snapshot))
            && Weak::ptr_eq(&self.fill_authority, &Arc::downgrade(&authority.fill_authority))
            && Weak::ptr_eq(&self.session, &Arc::downgrade(&authority.session))
            && Weak::ptr_eq(&self.geometry, &Arc::downgrade(&query.geometry));
        if same { Ok(()) } else { Err(BindingMismatch::Snapshot) }
    }
}

/// Source feature type survives projection even when different features have identical contours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ObjectKind {
    Pad,
    Track,
    Via,
    Other,
}

/// An addressed copper or mechanical obstacle in the query's source snapshot. Membership indices are sorted,
/// snapshot-local intended nets, never display names. Empty membership stays unknown; a set
/// with several entries preserves a conflicting-net island rather than choosing its first net.
#[derive(Clone, Debug)]
pub struct Object {
    pub name: String,
    pub(crate) kind: ObjectKind,
    pub contour: Contour,
    pub layers: Vec<Uuid>,
    pub intended_nets: Vec<usize>,
    pub at: Point,
    pub(crate) island: usize,
    pub(crate) net: Option<String>,
    /// An opening is an obstacle but never a conductor or a member of any island.
    pub mechanical: bool,
    /// Additional spacing requested by this pad's footprint or explicit pad process setting.
    pub(crate) local_clearance_nm: i64,
}

/// Exact represented-contour decision after candidate enumeration. Contact is independent of
/// the strict clearance comparison, so conflicting-net tangency is reported even at zero rule.
#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    /// Source object index, or absent for a disposable probe.
    pub first: Option<usize>,
    pub second: usize,
    pub gap_nm: f64,
    pub touches: bool,
    pub clearance_violation: bool,
    pub conflicting_nets: bool,
    /// Actual pair threshold, which may differ from the query's conservative broad-phase radius.
    pub clearance_nm: i64,
}

/// Derived decisions retain their authority even when the caller drops the prepared query.
#[derive(Clone, Debug)]
pub struct Results {
    pub authority: Authority,
    pub decisions: Vec<Decision>,
    /// Combined intent of a disposable probe; existing-object policy is in the authority.
    pub probe_rules: Option<super::class_rules::Applied>,
}

/// Whether prepared geometry represents the complete board or is only suitable for probes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Coverage {
    Complete,
    Projection,
}

/// First radius of the widening search for the closest pair of copper objects.
const FIRST_CLEARANCE_SEARCH_NM: i64 = 200_000;

/// A prepared query over one immutable board snapshot and its captured per-object requirements.
/// Local queries reuse a packed index (or a small-board scan); all-board pairs retain their sweep.
pub struct ClearanceQuery {
    authority: Authority,
    coverage: Coverage,
    geometry: Arc<BoardGeometry>,
    copper_layers: Vec<Uuid>,
    net_rules: Option<super::class_rules::NetRules>,
    pub(super) trace_chains: std::sync::Mutex<super::track::chains::Cache>,
}

impl Session {
    /// Capture a board and effective rule without changing revision, history or project bytes.
    /// Unknown targets, absent projects and out-of-range clearances fail before preparation.
    pub fn clearance_query(&self, target: BoardTarget, clearance_nm: i64) -> Result<ClearanceQuery, CommandError> {
        self.clearance_query_with_rules(target, &serde_json::json!({"clearance_nm":clearance_nm}))
    }

    /// Capture saved board defaults, or diagnostic overrides that cannot weaken authored limits.
    /// Rule changes invalidate the returned authority just like copper or connectivity changes.
    pub fn clearance_query_with_rules(&self, target: BoardTarget, overrides: &serde_json::Value) -> Result<ClearanceQuery, CommandError> {
        self.clearance_query_impl(target, overrides, false)
    }

    /// Capture only underlying objects. The teardrop command must project its own retained intents.
    pub(super) fn teardrop_base_query(&self, target: BoardTarget) -> Result<ClearanceQuery, CommandError> {
        self.clearance_query_impl(target, &serde_json::json!({}), true)
    }

    /// Reuse the session's cached [`BoardGeometry`] for `snapshot` and `target` without blocking.
    pub(super) fn cached_board_geometry(&self, snapshot: &Arc<Project>, target: BoardTarget) -> Option<Arc<BoardGeometry>> {
        self.clearance_cache.try_lock().ok().and_then(|cache| {
            cache.as_ref().filter(|c| c.target == target && Weak::ptr_eq(&c.snapshot, &Arc::downgrade(snapshot))).map(|c| c.geometry.clone())
        })
    }

    /// Store geometry already checked by [`Cached::verify`], so subsequent reads on the same
    /// snapshot avoid rebuilding. This never reads the board or waits for the cache.
    pub(super) fn cache_board_geometry(&self, verified: Cached) {
        if let Ok(mut cache) = self.clearance_cache.try_lock() {
            *cache = Some(verified);
        }
    }

    /// Share immutable geometry and policy; only the teardrop command supplies its own polygons.
    fn clearance_query_impl(
        &self,
        target: BoardTarget,
        overrides: &serde_json::Value,
        teardrop_projection: bool,
    ) -> Result<ClearanceQuery, CommandError> {
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let view = snapshot.board_view(target).ok_or_else(|| CommandError::NotFound("unknown board target".into()))?;
        if teardrop_projection {
            view.require_no_arcs().map_err(CommandError::Unavailable)?;
        } else {
            view.require_no_teardrops().map_err(CommandError::Unavailable)?;
        }
        let rules = view.resolve_rules(overrides)?;
        let geometry = self.clearance_cache.try_lock().ok().and_then(|cache| {
            cache.as_ref().filter(|c| c.target == target && Weak::ptr_eq(&c.snapshot, &Arc::downgrade(&snapshot))).map(|c| c.geometry.clone())
        });
        let geometry = if let Some(geometry) = geometry {
            geometry
        } else {
            view.require_pad_group_drc_support().map_err(CommandError::Unavailable)?;
            view.require_post_machining_support().map_err(CommandError::Unavailable)?;
            let geometry = Arc::new(BoardGeometry::try_with_arcs(view).map_err(CommandError::Unavailable)?);
            if let Ok(mut cache) = self.clearance_cache.try_lock() {
                *cache = Some(Cached { snapshot: Arc::downgrade(&snapshot), target, geometry: geometry.clone() });
            }
            geometry
        };
        ClearanceQuery::from_geometry(
            &super::work::Source {
                fill_authority: snapshot.fill_authority(),
                fill_slot_stamp: None,
                snapshot,
                session: self.clearance_identity.clone(),
                target,
                opening: self.history_root_revision(),
                revision: self.revision(),
                effective: rules,
            },
            geometry,
            if teardrop_projection { Coverage::Projection } else { Coverage::Complete },
        )
    }
}

impl ClearanceQuery {
    /// Capture a complete clearance query over the snapshot and saved rules a background job
    /// already holds, as [`Session::clearance_query_with_rules`] does with no overrides, so the
    /// job's worker can query copper without the session. Boards with teardrops, unsupported pad
    /// groups or post-machining are refused as there; the geometry is built here, not cached.
    pub(crate) fn for_source(source: &super::work::Source) -> Result<Self, CommandError> {
        let view = source.snapshot.board_view(source.target).ok_or_else(|| CommandError::NotFound("unknown board target".into()))?;
        view.require_no_teardrops().map_err(CommandError::Unavailable)?;
        view.require_pad_group_drc_support().map_err(CommandError::Unavailable)?;
        view.require_post_machining_support().map_err(CommandError::Unavailable)?;
        let geometry = Arc::new(BoardGeometry::try_with_arcs(view).map_err(CommandError::Unavailable)?);
        Self::from_geometry(source, geometry, Coverage::Complete)
    }

    /// Resolve policy over prepared contacts, preserving source authority and geometry coverage.
    fn from_geometry(source: &super::work::Source, geometry: Arc<BoardGeometry>, coverage: Coverage) -> Result<Self, CommandError> {
        let view = source.snapshot.board_view(source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable".into()))?;
        let rules = source.effective.clone();
        let copper_layers = view.layers().into_iter().filter(|l| l.purpose == super::setup::LayerPurpose::Copper).map(|l| l.id).collect();
        let _ = geometry.index();
        let net_rules = super::class_rules::NetRules::new(view, rules.clone())?;
        let class_rules = net_rules.as_ref().map(|rules| rules.capture(view, &geometry)).transpose()?.map(Arc::new);
        let clearance_nm = geometry.local_clearance_floor(
            class_rules.as_ref().map_or(rules.values.clearance_nm, |context| context.max_clearance(rules.values.clearance_nm)),
        );
        Ok(Self {
            authority: Authority {
                snapshot: source.snapshot.clone(),
                fill_authority: source.fill_authority.clone(),
                session: source.session.clone(),
                target: source.target,
                opening: source.opening,
                revision: source.revision,
                clearance_nm,
                rules,
                class_rules,
                route_keepouts: Arc::new(OnceLock::new()),
            },
            geometry,
            coverage,
            trace_chains: std::sync::Mutex::new(super::track::chains::Cache::default()),
            copper_layers,
            net_rules,
        })
    }

    /// Build a disposable contour projection with caller-preserved source intent/islands.
    /// The source authority stays unchanged; this grants no transaction or connectivity proof.
    /// Routing overlays and final compound validation share ordinary exact query predicates.
    pub(super) fn with_objects(&self, items: Vec<Object>) -> Result<Self, CommandError> {
        self.with_objects_inner(items, None)
    }

    /// Build a disposable contour projection that preserves net-tie bridge-contact proof only
    /// for items marked `true` in `unchanged`, withholding proof from displaced copper.
    pub(super) fn with_projected_objects(&self, items: Vec<Object>, unchanged: Vec<bool>) -> Result<Self, CommandError> {
        let flags = (self.geometry.tie_probe_source && unchanged.len() == items.len()).then_some(unchanged);
        self.with_objects_inner(items, flags)
    }

    /// Construct a disposable projection with optional per-item net-tie source proof flags.
    fn with_objects_inner(&self, items: Vec<Object>, tie_probe_unchanged: Option<Vec<bool>>) -> Result<Self, CommandError> {
        let source = super::work::Source {
            snapshot: self.authority.snapshot.clone(),
            fill_authority: self.authority.fill_authority.clone(),
            fill_slot_stamp: None,
            session: self.authority.session.clone(),
            target: self.authority.target,
            opening: self.authority.opening,
            revision: self.authority.revision,
            effective: self.authority.rules.clone(),
        };
        let mut query = Self::from_geometry(
            &source,
            Arc::new(BoardGeometry {
                items,
                lands: Vec::new(),
                members: Vec::new(),
                intent: Default::default(),
                fill_unknown_nodes: Vec::new(),
                shorted_pads: BTreeSet::new(),
                tie_clearance: self.geometry.tie_clearance.clone(),
                tie_probe_source: false,
                tie_probe_unchanged,
                index: OnceLock::new(),
            }),
            Coverage::Projection,
        )?;
        query.authority.route_keepouts = self.authority.route_keepouts.clone();
        Ok(query)
    }

    /// Bind full-board consumers to a canonical capture. An authentic source authority alone
    /// does not prove coverage: disposable projections retain the same source and revision.
    pub(super) fn complete_view(&self) -> Result<BoardView<'_>, CommandError> {
        if self.coverage != Coverage::Complete {
            return Err(CommandError::InvalidParams("a complete copper query is required, not a projection".into()));
        }
        self.authority.view().ok_or_else(|| CommandError::Unavailable("Board unavailable".into()))
    }

    /// Share immutable inputs with a topology continuation without retaining the
    /// cache that owns it. This avoids a query/future reference cycle on cancellation.
    pub(super) fn chain_source(&self) -> Self {
        Self {
            authority: self.authority.clone(),
            coverage: self.coverage,
            geometry: self.geometry.clone(),
            copper_layers: self.copper_layers.clone(),
            net_rules: self.net_rules.clone(),
            trace_chains: std::sync::Mutex::new(super::track::chains::Cache::default()),
        }
    }

    /// Captured source, opening, board, revision and effective rule.
    pub fn authority(&self) -> &Authority {
        &self.authority
    }
    /// Copper layer identities captured for the board in this query.
    pub(crate) fn copper_layers(&self) -> &[Uuid] {
        &self.copper_layers
    }
    /// Identity of this prepared query, for results that carry its snapshot-local indices.
    pub(crate) fn binding(&self) -> QueryBinding {
        let authority = &self.authority;
        QueryBinding {
            snapshot: Arc::downgrade(&authority.snapshot),
            fill_authority: Arc::downgrade(&authority.fill_authority),
            session: Arc::downgrade(&authority.session),
            geometry: Arc::downgrade(&self.geometry),
            target: authority.target,
            opening: authority.opening,
            revision: authority.revision,
            clearance_nm: authority.clearance_nm,
            rules: authority.rules.clone(),
        }
    }
    /// Borrow checking geometry and both connectivity projections from this exact capture.
    pub(super) fn geometry(&self) -> &BoardGeometry {
        &self.geometry
    }
    /// Stable pad/track/via order within this snapshot. Indices expire with this authority.
    pub fn objects(&self) -> &[Object] {
        &self.geometry.items
    }
    /// Whether this captured obstacle is an intentional footprint copper bridge.
    pub(super) fn is_tie_bridge(&self, index: usize) -> bool {
        self.geometry.is_tie_bridge(index)
    }
    /// Logical contact-graph component of source object `index` when net-tie bridges exist.
    pub(super) fn tie_logical_island(&self, index: usize) -> Option<usize> {
        self.geometry.tie_clearance.logical_island(index)
    }

    /// The closest pair of copper objects on a shared layer that clearance applies to, as its
    /// gap, the position design checks mark and the two object names. Copper of one net or one
    /// connected island, allowed net ties and non-plated holes are not measured; touching copper
    /// of different nets is a gap of zero. `None` when no such pair exists.
    ///
    /// Objects of the largest group that shares a net or island only meet each other exempt, so
    /// the search starts from all the others, skipping those whose layers each hold a single
    /// group, since they have no pair to measure. It widens from a small radius and stops once the
    /// closest pair lies inside it. A pair is only measured when its bounds come as near as the
    /// best pair found so far.
    pub(super) fn smallest_clearance(&self) -> Option<(f64, Point, [String; 2])> {
        /// Two objects with equal groups are exempt from clearance. Unequal groups prove nothing.
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        enum Group {
            Net(usize),
            Island(usize),
        }
        let items = self.objects();
        let group = |item: &Object| if let [net] = item.intended_nets[..] { Group::Net(net) } else { Group::Island(item.island) };
        let copper = |index: &usize| !items[*index].mechanical;
        let mut sizes = std::collections::BTreeMap::new();
        for index in (0..items.len()).filter(copper) {
            *sizes.entry(group(&items[index])).or_insert(0_usize) += 1;
        }
        let largest = sizes.into_iter().max_by_key(|&(_, count)| count)?.0;
        // A pair needs two groups on one layer. Record each layer's first group and whether a
        // second one appears, counting spanning objects on every layer they occupy.
        let mut layer_groups = std::collections::BTreeMap::<Uuid, (Group, bool)>::new();
        for index in (0..items.len()).filter(copper) {
            let own = group(&items[index]);
            for layer in &items[index].layers {
                let (first, mixed) = layer_groups.entry(*layer).or_insert((own, false));
                *mixed |= *first != own;
            }
        }
        let shares_a_mixed_layer = |item: &Object| item.layers.iter().any(|layer| layer_groups.get(layer).is_some_and(|&(_, mixed)| mixed));
        let others: Vec<_> =
            (0..items.len()).filter(copper).filter(|&index| group(&items[index]) != largest && shares_a_mixed_layer(&items[index])).collect();
        let reach = items
            .iter()
            .map(|item| item.contour.bounds())
            .fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |all, b| [all[0].min(b[0]), all[1].min(b[1]), all[2].max(b[2]), all[3].max(b[3])]);
        let widest = ((reach[2] - reach[0]).hypot(reach[3] - reach[1])).ceil() as i64 + 1;
        let mut margin = FIRST_CLEARANCE_SEARCH_NM;
        let mut best: Option<(f64, usize, usize)> = None;
        while !others.is_empty() {
            for &index in &others {
                let (item, own) = (&items[index], group(&items[index]));
                let bounds = item.contour.bounds();
                for other in self.geometry.index().candidates(bounds, margin as f64, &item.layers) {
                    let near = &items[other];
                    let theirs = group(near);
                    // A pair outside the largest group is listed from both ends; take it once.
                    let repeated = other <= index && theirs != largest;
                    if repeated
                        || near.mechanical
                        || own == theirs
                        || item.island == near.island
                        || best.is_some_and(|(gap, ..)| !near_bounds(bounds, near.contour.bounds(), gap))
                    {
                        continue;
                    }
                    let (first, second) = (index.min(other), index.max(other));
                    let Some(decision) = self.geometry.evaluate(first, second, margin).filter(|decision| decision.clearance_violation) else {
                        continue;
                    };
                    let found = (decision.gap_nm.max(0.), first, second);
                    if best.is_none_or(|best| found.0.total_cmp(&best.0).then((first, second).cmp(&(best.1, best.2))).is_lt()) {
                        best = Some(found);
                    }
                }
            }
            if margin >= widest || best.is_some_and(|(gap, ..)| gap <= margin as f64) {
                break;
            }
            margin = margin.saturating_mul(2);
        }
        let (gap, first, second) = best?;
        Some((gap, super::drc::clearance_marker(&items[first], &items[second]), [items[first].name.clone(), items[second].name.clone()]))
    }

    /// Evaluate conservative sweep candidates on shared layers. Same-island clearance stays
    /// suppressed, while contact between conflicting intended memberships remains observable.
    pub fn pairs(&self) -> Results {
        let mut decisions: Vec<_> = self
            .geometry
            .candidate_pairs(self.authority.clearance_nm)
            .filter_map(|(i, j)| self.geometry.evaluate(i, j, self.pair_clearance(i, j)))
            .collect();
        decisions.sort_by_key(|d| (d.first, d.second));
        Results { authority: self.authority.clone(), decisions, probe_rules: None }
    }
    /// Exhaustively evaluate all shared-layer pairs, without spatial pruning. Later indexes can
    /// compare their violating/contact pairs against this deliberately simple reference.
    pub fn exhaustive_pairs(&self) -> Results {
        let mut decisions = Vec::new();
        for i in 0..self.geometry.items.len() {
            for j in i + 1..self.geometry.items.len() {
                if let Some(decision) = self.geometry.evaluate(i, j, self.pair_clearance(i, j)) {
                    decisions.push(decision);
                }
            }
        }
        Results { authority: self.authority.clone(), decisions, probe_rules: None }
    }
    /// Exhaustively evaluate all shared-layer pairs involving the supplied object indices,
    /// retaining only contact or clearance findings. Bounds memory for large boards where
    /// `exhaustive_pairs` would materialize O(n^2) non-violating decisions.
    pub fn exhaustive_findings_for(&self, indices: &[usize]) -> Results {
        let mut selected = BTreeSet::new();
        for &index in indices {
            if index < self.geometry.items.len() {
                selected.insert(index);
            }
        }
        let mut decisions = Vec::new();
        for &index in &selected {
            for other in 0..self.geometry.items.len() {
                if other == index || (other < index && selected.contains(&other)) {
                    continue;
                }
                let (first, second) = if index < other { (index, other) } else { (other, index) };
                if let Some(decision) = self.geometry.evaluate(first, second, self.pair_clearance(first, second))
                    && (decision.touches || decision.clearance_violation)
                {
                    decisions.push(decision);
                }
            }
        }
        decisions.sort_by_key(|d| (d.first, d.second));
        Results { authority: self.authority.clone(), decisions, probe_rules: None }
    }
    /// Use independent object requirements for the narrow phase, retaining baseline behavior
    /// without constructing class metadata when the snapshot has no physical assignments.
    fn pair_clearance(&self, left: usize, right: usize) -> i64 {
        self.authority
            .class_rules
            .as_ref()
            .map_or(self.authority.rules.values.clearance_nm, |rules| rules.clearance(Some(left), right, self.authority.rules.values.clearance_nm))
    }
    /// Resolve a disposable membership set against this exact captured source and rule request.
    pub(super) fn probe_policy(&self, members: &[usize]) -> Result<Option<super::class_rules::Applied>, CommandError> {
        self.net_rules.as_ref().map(|rules| rules.resolve(&self.authority.snapshot, members)).transpose().map(Option::flatten)
    }
    /// Probe and obstacle keep separate class preferences; only their spacing requirements combine.
    pub(super) fn membership_clearance(&self, left: &[usize], right: &[usize]) -> i64 {
        self.net_rules.as_ref().map_or(self.authority.rules.values.clearance_nm, |rules| rules.between(left, right))
    }
    /// Net classes projected onto these memberships, empty when the snapshot has no class rules.
    pub(super) fn membership_classes(&self, members: &[usize]) -> Vec<Uuid> {
        self.net_rules.as_ref().map_or_else(Vec::new, |rules| rules.classes(members))
    }
    /// Combine the probe's class rule with the addressed pad or copper obstacle's request.
    pub(super) fn obstacle_clearance(&self, probe: &[usize], obstacle: &Object) -> i64 {
        let spacing = self.geometry.tie_clearance.bridge_members(obstacle).unwrap_or(&obstacle.intended_nets);
        self.membership_clearance(probe, spacing).max(obstacle.local_clearance_nm)
    }

    /// Bridge spacing memberships never enter a probe's contact-derived net union.
    fn probe_contact_nets<'a>(&self, obstacle: &'a Object) -> &'a [usize] {
        if self.geometry.tie_clearance.bridge_members(obstacle).is_some() { &[] } else { &obstacle.intended_nets }
    }

    /// Enumerate conservative obstacle indices for a contour on explicit copper layers.
    /// Equality is retained so tangency participates in zero-clearance contact checks.
    pub fn candidates(&self, contour: &Contour, layers: &[Uuid]) -> Result<Vec<usize>, CommandError> {
        self.candidates_within(contour, layers, self.authority.clearance_nm as f64)
    }
    /// Like [`Self::candidates`], but reaching `margin_nm` around the contour's bounds instead
    /// of the authority clearance, for callers whose own spacing can exceed that clearance.
    /// Refuses absent or foreign layers like [`Self::candidates`].
    pub(in crate::board) fn candidates_within(&self, contour: &Contour, layers: &[Uuid], margin_nm: f64) -> Result<Vec<usize>, CommandError> {
        self.validate_layers(layers)?;
        let mut ids = self.geometry.index().candidates(contour.bounds(), margin_nm, layers);
        ids.retain(|i| share_layers(layers, &self.geometry.items[*i].layers));
        Ok(ids)
    }
    /// Reject absent, technical or foreign layers before any overlay/query state changes.
    pub(super) fn validate_layers(&self, layers: &[Uuid]) -> Result<(), CommandError> {
        if layers.is_empty() || layers.iter().any(|id| !self.copper_layers.contains(id)) {
            return Err(CommandError::InvalidParams("explicit copper layers of the query board are required".into()));
        }
        Ok(())
    }
    /// Evaluate a disposable contour using an existing source object's intended membership, or
    /// unknown membership when absent. `intended_from` is an index from this query, never a saved
    /// net ID. The source object is replaced by the probe and excluded from obstacle results.
    /// Contacted memberships are combined before evaluation, so even an initially unknown
    /// probe bridging two intended nets reports a short at zero clearance. No physical island
    /// exemption applies to a moved/new probe; every contact is retested.
    pub fn probe(&self, contour: &Contour, layers: &[Uuid], intended_from: Option<usize>) -> Result<Results, CommandError> {
        let nets = match intended_from {
            Some(index) => {
                &self.geometry.items.get(index).ok_or_else(|| CommandError::NotFound("unknown source copper object".into()))?.intended_nets[..]
            }
            None => &[],
        };
        self.probe_membership(contour, layers, nets, intended_from)
    }

    /// Evaluate a route leg with the complete connected route's intended memberships. The
    /// optional replaced source retains the public single-contour probe's exclusion behavior;
    /// a new route passes none so every existing contact is checked.
    pub(super) fn probe_membership(
        &self,
        contour: &Contour,
        layers: &[Uuid],
        nets: &[usize],
        replaced: Option<usize>,
    ) -> Result<Results, CommandError> {
        let candidates = self.candidates(contour, layers)?.into_iter().filter(|i| Some(*i) != replaced).map(|i| (i, &self.objects()[i]));
        self.evaluate_probe_with_source(contour, nets, replaced, candidates)
    }

    /// Remove absent originals before collecting contacted nets as well as before testing gaps.
    pub(super) fn probe_membership_excluding(
        &self,
        contour: &Contour,
        layers: &[Uuid],
        nets: &[usize],
        excluded: impl Fn(usize) -> bool,
    ) -> Result<Results, CommandError> {
        let candidates = self.candidates(contour, layers)?.into_iter().filter(|i| !excluded(*i));
        self.probe_candidates(contour, nets, candidates)
    }

    /// Evaluate broad-phase candidates already collected for this contour and layer set.
    pub(super) fn probe_candidates(
        &self,
        contour: &Contour,
        nets: &[usize],
        candidates: impl Iterator<Item = usize>,
    ) -> Result<Results, CommandError> {
        let objects = candidates.map(|i| (i, &self.objects()[i]));
        self.evaluate_probe(contour, nets, objects)
    }

    /// Evaluate stable candidate identities against the same exact rules for base and route overlays.
    fn evaluate_probe<'a>(
        &self,
        contour: &Contour,
        nets: &[usize],
        objects: impl Iterator<Item = (usize, &'a Object)>,
    ) -> Result<Results, CommandError> {
        self.evaluate_probe_with_source(contour, nets, None, objects)
    }

    /// Source items carry proof only when they are from the immutable board projection.
    fn evaluate_probe_with_source<'a>(
        &self,
        contour: &Contour,
        nets: &[usize],
        replaced: Option<usize>,
        objects: impl Iterator<Item = (usize, &'a Object)>,
    ) -> Result<Results, CommandError> {
        let gaps: Vec<_> = objects.map(|(i, object)| (i, object, contour.gap(&object.contour))).collect();
        let connected: Vec<_> = nets
            .iter()
            .copied()
            .chain(gaps.iter().filter(|(_, _, gap)| *gap <= 0.).flat_map(|(_, object, _)| self.probe_contact_nets(object).iter().copied()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let policy = &self.geometry.tie_clearance;
        let replaced_island = replaced.and_then(|index| policy.logical_island(index));
        let incoming_pad =
            replaced.and_then(|index| self.objects().get(index).map(|item| (index, item))).filter(|(_, item)| item.kind == ObjectKind::Pad);
        let bridge_net = self.bridge_probe_net(
            &connected,
            incoming_pad.map(|(index, item)| (item, self.geometry.tie_probe_unchanged(index))),
            gaps.iter().filter(|(_, _, gap)| *gap <= 0.).map(|(i, item, _)| {
                let unchanged = self.geometry.tie_probe_unchanged(*i) && self.objects().get(*i).is_some_and(|source| std::ptr::eq(source, *item));
                let independent = item.kind == ObjectKind::Pad || replaced_island.is_none() || policy.logical_island(*i) != replaced_island;
                (*item, unchanged && independent)
            }),
        );
        let probe = ProbeContext { contour, connected: &connected, bridge_net, incoming_pad: incoming_pad.map(|(_, item)| item) };
        let decisions = gaps
            .into_iter()
            .map(|(index, item, gap)| {
                let required = self.obstacle_clearance(&connected, item);
                self.probe_decision(&probe, index, item, gap, required)
            })
            .collect();
        Ok(Results { authority: self.authority.clone(), decisions, probe_rules: self.probe_policy(&connected)? })
    }

    /// Resolve a bridge-contact exemption only from an independently proven singleton
    /// membership. Displaced obstacles and stale copper cannot authenticate that net.
    fn bridge_probe_net<'a>(
        &self,
        connected: &[usize],
        incoming: Option<(&Object, bool)>,
        contacts: impl Iterator<Item = (&'a Object, bool)>,
    ) -> Option<usize> {
        if !self.geometry.has_tie_probe_source() || self.geometry.tie_clearance.bridges.is_empty() {
            return None;
        }
        self.geometry.tie_clearance.probe_net(connected, incoming, contacts)
    }
}

/// Prepared snapshot geometry shared by the public captured query and DRC's immutable BoardView.
pub(super) struct BoardGeometry {
    pub(crate) items: Vec<Object>,
    pub(super) lands: Vec<Land>,
    pub(crate) members: Vec<Vec<usize>>,
    /// The already-resolved membership names used to project this copper geometry.
    pub(super) intent: super::via_nets::Memberships,
    fill_unknown_nodes: Vec<bool>,
    /// Source pads on multi-net contact groups, before each pad retains only its own intent.
    pub(super) shorted_pads: BTreeSet<usize>,
    tie_clearance: Arc<TieClearance>,
    tie_probe_source: bool,
    /// Per-item proof flags for projected queries; `None` falls back to `tie_probe_source`.
    tie_probe_unchanged: Option<Vec<bool>>,
    index: OnceLock<Arc<index::Index>>,
}

impl BoardGeometry {
    /// Whether this geometry can authenticate net-tie bridge contacts for any item.
    pub(super) fn has_tie_probe_source(&self) -> bool {
        self.tie_probe_source || self.tie_probe_unchanged.is_some()
    }

    /// Whether item `index` retains unmodified source proof for net-tie bridge contacts.
    pub(super) fn tie_probe_unchanged(&self, index: usize) -> bool {
        match &self.tie_probe_unchanged {
            Some(flags) => flags.get(index).copied().unwrap_or(false),
            None => self.tie_probe_source,
        }
    }
}

/// Intentional pair exemptions stay separate from island and intended-net identities.
#[derive(Default)]
struct TieClearance {
    pads: BTreeMap<String, (usize, Option<usize>)>,
    bridges: BTreeMap<String, (usize, Vec<usize>)>,
    resolved_routes: BTreeMap<String, usize>,
    resolved_pads: BTreeMap<String, usize>,
    logical_islands: Vec<usize>,
}

impl TieClearance {
    /// Index into the merged contact graph, which can join several raw routed islands.
    fn logical_island(&self, index: usize) -> Option<usize> {
        self.logical_islands.get(index).copied()
    }

    /// Use member classes for spacing without assigning an electrical net to a bridge.
    fn bridge_members(&self, object: &Object) -> Option<&[usize]> {
        (object.kind == ObjectKind::Other && !object.mechanical).then_some(())?;
        self.bridges.get(&object.name).map(|(_, members)| members.as_slice())
    }

    /// Lookup only proof captured from pad terminals and complete ordinary routed islands.
    fn proves_net(&self, object: &Object, net: usize) -> bool {
        let source = match object.kind {
            ObjectKind::Pad => &self.resolved_pads,
            ObjectKind::Track | ObjectKind::Via => &self.resolved_routes,
            ObjectKind::Other => return false,
        };
        object.intended_nets.as_slice() == [net] && source.get(&object.name) == Some(&net)
    }

    /// An explicit unverified source or touched conductor invalidates the exemption, even
    /// when another contact happens to use the same net. Bridges never provide proof.
    fn probe_net<'a>(
        &self,
        connected: &[usize],
        incoming: Option<(&Object, bool)>,
        contacts: impl Iterator<Item = (&'a Object, bool)>,
    ) -> Option<usize> {
        let [net] = connected else { return None };
        let mut proven = incoming.is_some_and(|(item, unchanged)| unchanged && self.proves_net(item, *net));
        if incoming.is_some() && !proven {
            return None;
        }
        for (item, unchanged) in contacts {
            if item.mechanical || self.bridge_members(item).is_some() {
                continue;
            }
            if !unchanged || !self.proves_net(item, *net) {
                return None;
            }
            proven = true;
        }
        proven.then_some(*net)
    }

    /// Keep unauthorized bridge contacts actionable even with a zero spacing rule.
    fn apply_probe(&self, decision: &mut Decision, item: &Object, net: Option<usize>, incoming_pad: Option<&Object>, unchanged: bool) {
        if decision.touches
            && self.bridge_members(item).is_some()
            && let Some(bridge) = self.bridges.get(&item.name)
        {
            let approved = unchanged
                && incoming_pad.map_or_else(|| net.is_some_and(|net| bridge.1.contains(&net)), |pad| self.approves_bridge_contact(bridge, pad));
            decision.clearance_violation = !approved;
        }
    }

    /// Preserve contact in query results while relaxing only its exact local pair policy.
    /// Every unapproved touch of a bridge remains actionable at zero spacing.
    fn apply(&self, decision: &mut Decision, a: &Object, b: &Object) {
        if !decision.touches || a.mechanical || b.mechanical || (self.pads.is_empty() && self.bridges.is_empty()) {
            return;
        }
        let a_bridge = self.bridges.get(&a.name);
        let b_bridge = self.bridges.get(&b.name);
        let approved = match (a_bridge, b_bridge) {
            (None, None) => {
                let member = |object: &Object| {
                    let (group, net) = self.pads.get(&object.name).copied()?;
                    Some((group, net?))
                };
                allows_direct_pad_tie(member(a), member(b))
            }
            (Some((group, _)), Some((other_group, _))) => group == other_group,
            (Some(bridge), None) => self.approves_bridge_contact(bridge, b),
            (None, Some(bridge)) => self.approves_bridge_contact(bridge, a),
        };
        if approved {
            decision.clearance_violation = false;
            decision.conflicting_nets = false;
        } else if a_bridge.is_some() || b_bridge.is_some() {
            decision.clearance_violation = true;
        }
    }

    /// Check exact pad ownership or independent singleton routed intent. A foreign pad
    /// does not become a member by sharing one of the approved nets.
    fn approves_bridge_contact(&self, (group, member_nets): &(usize, Vec<usize>), other: &Object) -> bool {
        match other.kind {
            ObjectKind::Pad => self.pads.get(&other.name).is_some_and(|(pad_group, _)| pad_group == group),
            ObjectKind::Track | ObjectKind::Via => {
                matches!(other.intended_nets.as_slice(), [net] if self.resolved_routes.get(&other.name) == Some(net) && member_nets.contains(net))
            }
            ObjectKind::Other => false,
        }
    }
}

#[cfg(test)]
mod tie_clearance_tests {
    use super::*;

    #[test]
    fn bridge_probe_checks_replacement_ownership_and_logical_overlay_contacts() {
        use crate::board::track::tests::{copper_layers, routed_fixture, view};

        let session = routed_fixture();
        let layer = copper_layers(&session)[0];
        let mut query = session.clearance_query(view(&session).target, 0).unwrap();
        let circle = |x_nm, radius| {
            let at = Point { x_nm, y_nm: 0 };
            Contour::capsule(at, at, radius)
        };
        let object = |name: &str, kind, x_nm, island, nets: &[usize]| Object {
            name: name.into(),
            kind,
            contour: circle(x_nm, 50_000.),
            layers: vec![layer],
            intended_nets: nets.into(),
            at: Point { x_nm, y_nm: 0 },
            island,
            net: None,
            mechanical: false,
            local_clearance_nm: 0,
        };
        let items = vec![
            object("route", ObjectKind::Track, 0, 0, &[0]),
            object("pad", ObjectKind::Pad, 4_000_000, 1, &[0]),
            object("foreign", ObjectKind::Pad, 2_000_000, 2, &[0]),
            object("bridge", ObjectKind::Other, 160_000, 3, &[]),
        ];
        query.geometry = Arc::new(BoardGeometry {
            items,
            lands: Vec::new(),
            members: Vec::new(),
            intent: Default::default(),
            fill_unknown_nodes: Vec::new(),
            shorted_pads: BTreeSet::new(),
            tie_clearance: Arc::new(TieClearance {
                pads: [("foreign".into(), (8, Some(0)))].into(),
                bridges: [("bridge".into(), (7, vec![0, 1]))].into(),
                resolved_routes: [("route".into(), 0)].into(),
                resolved_pads: [("pad".into(), 0), ("foreign".into(), 0)].into(),
                logical_islands: vec![0, 0, 2],
            }),
            tie_probe_source: true,
            tie_probe_unchanged: None,
            index: OnceLock::new(),
        });

        let moved = circle(80_000, 110_000.);
        for replaced in [0, 2] {
            let result = query.probe(&moved, &[layer], Some(replaced)).unwrap();
            let bridge = result.decisions.iter().find(|decision| decision.second == 3).unwrap();
            assert!(bridge.touches && bridge.clearance_violation);
        }

        let mut overlay = query.overlay();
        overlay.add(Uuid::from_u128(1), circle(6_000_000, 50_000.), vec![layer], None).unwrap();
        let bridge_is_blocked = |overlay: &Overlay<'_>| {
            let result = overlay.probe(&moved, &[layer], None).unwrap();
            let bridge = result.decisions.iter().find(|decision| decision.obstacle == ObstacleId::Source(3)).unwrap();
            assert!(bridge.touches);
            bridge.clearance_violation
        };
        assert!(!bridge_is_blocked(&overlay));
        overlay.add(Uuid::from_u128(2), circle(4_000_000, 50_000.), vec![layer], None).unwrap();
        assert!(bridge_is_blocked(&overlay));

        // Per-item projected proof: unchanged copper authenticates bridge contact while
        // displaced copper (`false`) cannot authenticate or satisfy an unchanged bridge.
        let unchanged_proj = query.with_projected_objects(query.objects().to_vec(), vec![true, true, true, true]).unwrap();
        let hit = unchanged_proj.probe(&moved, &[layer], None).unwrap().decisions.into_iter().find(|d| d.second == 3).unwrap();
        assert!(hit.touches && !hit.clearance_violation);

        let displaced_route = query.with_projected_objects(query.objects().to_vec(), vec![false, true, true, true]).unwrap();
        let hit = displaced_route.probe(&moved, &[layer], None).unwrap().decisions.into_iter().find(|d| d.second == 3).unwrap();
        assert!(hit.touches && hit.clearance_violation);
    }

    /// Every bridge exemption is local or independently resolved, including at zero clearance.
    #[test]
    fn bridge_clearance_requires_exact_ownership_or_resolved_member_copper() {
        let policy = TieClearance {
            pads: [
                ("owner-a".into(), (1, Some(10))),
                ("owner-b".into(), (1, Some(20))),
                ("unresolved-owner".into(), (1, None)),
                ("foreign-pad".into(), (2, Some(10))),
            ]
            .into(),
            bridges: [("bridge".into(), (1, vec![10, 20])), ("other-bridge".into(), (2, vec![10, 20]))].into(),
            resolved_routes: [("member-route".into(), 10), ("foreign-route".into(), 30)].into(),
            resolved_pads: [("owner-a".into(), 10), ("owner-b".into(), 20)].into(),
            logical_islands: Vec::new(),
        };
        let object = |name: &str, kind: ObjectKind, nets: &[usize]| {
            let at = Point { x_nm: 0, y_nm: 0 };
            Object {
                name: name.into(),
                kind,
                contour: Contour::capsule(at, at, 1.),
                layers: Vec::new(),
                intended_nets: nets.into(),
                at,
                island: 0,
                net: None,
                mechanical: false,
                local_clearance_nm: 0,
            }
        };
        let bridge = object("bridge", ObjectKind::Other, &[]);
        for (other, approved) in [
            (object("owner-a", ObjectKind::Pad, &[10]), true),
            (object("unresolved-owner", ObjectKind::Pad, &[]), true),
            (object("member-route", ObjectKind::Track, &[10]), true),
            (object("member-route", ObjectKind::Track, &[10, 20]), false),
            (object("unresolved-via", ObjectKind::Via, &[10]), false),
            (object("foreign-pad", ObjectKind::Pad, &[10]), false),
            (object("foreign-route", ObjectKind::Track, &[30]), false),
            (object("other-bridge", ObjectKind::Other, &[]), false),
        ] {
            let mut contact = decision(Some(0), 1, 0., &bridge.intended_nets, &other.intended_nets, false, 0);
            policy.apply(&mut contact, &bridge, &other);
            assert!(contact.touches);
            assert_eq!(contact.clearance_violation, !approved, "{}", other.name);
        }
        let first = object("owner-a", ObjectKind::Pad, &[10]);
        let second = object("owner-b", ObjectKind::Pad, &[20]);
        let mut contact = decision(Some(0), 1, 0., &[10], &[20], false, 100);
        policy.apply(&mut contact, &first, &second);
        assert!(contact.touches && !contact.clearance_violation && !contact.conflicting_nets);
        let mut close = decision(Some(0), 1, 10., &[10], &[20], false, 100);
        policy.apply(&mut close, &first, &second);
        assert!(!close.touches && close.clearance_violation);

        let stale = object("unresolved-via", ObjectKind::Via, &[10]);
        for (connected, incoming, contacts, unchanged_bridge, expected) in [
            (&[10][..], Some((&first, true)), vec![(&bridge, true)], true, Some(10)),
            (&[10], None, vec![(&first, true), (&bridge, true)], true, Some(10)),
            (&[10], None, vec![(&bridge, true)], true, None),
            (&[10], None, vec![(&first, false), (&bridge, true)], true, None),
            (&[10], Some((&first, false)), vec![(&bridge, true)], true, None),
            (&[10], Some((&first, true)), vec![(&stale, true), (&bridge, true)], true, None),
            (&[10, 20], Some((&first, true)), vec![(&second, true), (&bridge, true)], true, None),
            (&[10], Some((&first, true)), vec![(&bridge, false)], false, Some(10)),
        ] {
            let net = policy.probe_net(connected, incoming, contacts.into_iter());
            assert_eq!(net, expected);
            let mut probe = decision(None, 0, 0., connected, &[], false, 0);
            policy.apply_probe(&mut probe, &bridge, net, None, unchanged_bridge);
            assert_eq!(probe.clearance_violation, expected.is_none() || !unchanged_bridge);
        }
    }
}

// Used by the capacity regression to fail immediately if a doomed command starts
// synchronous connectivity work. The guard applies only to that test thread.
#[cfg(test)]
thread_local! {
    pub(in crate::board) static FORBID_SYNCHRONOUS_GEOMETRY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static GEOMETRY_WORKER_REQUESTS: std::cell::RefCell<Option<Vec<usize>>> = const { std::cell::RefCell::new(None) };
}

/// Record a board-geometry worker request when `capture_geometry_worker_requests` is active on
/// the current test thread; otherwise do nothing.
#[cfg(test)]
fn record_geometry_workers(workers: usize) {
    GEOMETRY_WORKER_REQUESTS.with(|requests| {
        if let Some(log) = requests.borrow_mut().as_mut() {
            log.push(workers);
        }
    });
}

/// Run `f` while recording every board-geometry worker limit requested on the current test thread,
/// restoring any enclosing capture log on return or panic.
#[cfg(test)]
pub(in crate::board) fn capture_geometry_worker_requests<R>(f: impl FnOnce() -> R) -> (R, Vec<usize>) {
    struct Reset(Option<Vec<usize>>);
    impl Drop for Reset {
        fn drop(&mut self) {
            GEOMETRY_WORKER_REQUESTS.with(|requests| *requests.borrow_mut() = self.0.take());
        }
    }
    let previous = GEOMETRY_WORKER_REQUESTS.with(|requests| requests.borrow_mut().replace(Vec::new()));
    let _reset = Reset(previous);
    let output = f();
    let recorded = GEOMETRY_WORKER_REQUESTS.with(|requests| requests.borrow_mut().take().unwrap_or_default());
    (output, recorded)
}

impl BoardGeometry {
    /// Publish a lazily built immutable index without making another query wait for a builder.
    /// Concurrent first queries may duplicate a bounded build; subsequent queries share one tree.
    fn index(&self) -> Arc<index::Index> {
        if let Some(index) = self.index.get() {
            return index.clone();
        }
        let index = Arc::new(index::Index::new(&self.items));
        let _ = self.index.set(index.clone());
        self.index.get().cloned().unwrap_or(index)
    }
    /// Resolve supported contours and the complete intended membership of every routed island.
    pub(crate) fn new(view: BoardView<'_>) -> Self {
        Self::new_with_workers(view, super::parallel::default_worker_count())
    }

    /// Resolve board geometry using at most `workers` native threads (`0` requests available
    /// cores, capped at 16; WebAssembly targets always run single-threaded).
    pub(crate) fn new_with_workers(view: BoardView<'_>, workers: usize) -> Self {
        Self::from_linear_lands(view, || lands(view), workers)
    }

    /// Keep legacy clearance islands separate from direct-pad contact traversal used for shorts.
    fn from_linear_lands(view: BoardView<'_>, load_lands: impl FnOnce() -> Vec<Land>, workers: usize) -> Self {
        #[cfg(test)]
        {
            assert!(!FORBID_SYNCHRONOUS_GEOMETRY.get(), "an over-capacity command started synchronous board geometry");
            record_geometry_workers(workers);
        }
        let lands = load_lands();
        let (copper, members) = islands_with_workers(&lands, view.tracks(), view.vias(), workers);
        Self::from_islands(view, lands, copper, members, workers)
    }

    /// Prepare arcs once and retain the existing projection for boards containing straight copper.
    pub(super) fn try_with_arcs(view: BoardView<'_>) -> Result<Self, String> {
        Self::try_with_arcs_with_workers(view, super::parallel::default_worker_count())
    }

    /// [`Self::try_with_arcs`] using at most `workers` native threads (`0` requests available
    /// cores, capped at 16; WebAssembly targets always run single-threaded).
    pub(super) fn try_with_arcs_with_workers(view: BoardView<'_>, workers: usize) -> Result<Self, String> {
        if Self::uses_linear_projection(view) {
            return Ok(Self::new_with_workers(view, workers));
        }
        Self::try_with_physical_islands_with_workers(view, workers).map(|(geometry, _, _)| geometry)
    }

    /// [`Self::try_with_arcs`] using at most `workers` native threads, also returning the routed
    /// copper islands it resolved so a design check can reuse them for its ratsnest. Straight
    /// copper keeps the legacy projection exactly as `new` builds it.
    pub(super) fn try_with_arcs_and_copper_with_workers(view: BoardView<'_>, workers: usize) -> Result<(Self, Copper), String> {
        if Self::uses_linear_projection(view) {
            #[cfg(test)]
            {
                assert!(!FORBID_SYNCHRONOUS_GEOMETRY.get(), "an over-capacity command started synchronous board geometry");
                record_geometry_workers(workers);
            }
            let lands = lands(view);
            let (copper, members) = islands_with_workers(&lands, view.tracks(), view.vias(), workers);
            let merged = with_logical_pad_contacts_with_workers(&lands, &copper, members.clone(), &DirectPadTies::capture(view), workers);
            let geometry = Self::project_contact_refs(view, lands, &copper, &members, merged, Vec::new());
            return Ok((geometry, copper));
        }
        Self::try_with_physical_islands_with_workers(view, workers).map(|(geometry, copper, _)| (geometry, copper))
    }

    /// Keep the legacy straight-copper island semantics, but require the same post-machining
    /// and material preflight on both paths. Observe each canonical placed footprint during
    /// land projection without replacing the lands or suppressing its artwork errors.
    pub(super) fn try_with_validated_lands<'a>(view: BoardView<'a>, observe: impl FnMut(&FootprintView<'a>)) -> Result<Self, String> {
        let load_lands = || lands_from_footprints(view.footprints().inspect(observe));
        if Self::uses_linear_projection(view) {
            let lands = Self::load_validated_lands(view, load_lands)?;
            return Ok(Self::from_linear_lands(view, || lands, super::parallel::default_worker_count()));
        }
        Self::physical_islands_from_lands(view, load_lands, super::parallel::default_worker_count()).map(|(geometry, _, _)| geometry)
    }

    /// Use the original straight-copper projection unless curved copper or authored analytic pad lands require the physical path.
    fn uses_linear_projection(view: BoardView<'_>) -> bool {
        view.arc_tracks().is_empty()
            && !view.project().board.definitions.values().any(|definition| definition.pads.iter().any(|pad| pad.has_analytic_lands()))
    }

    /// Return shared clearance contours plus their original routed islands for fill to merge.
    /// Copper indices address the unmerged members, while `Self::members` includes pad contacts.
    pub(super) fn try_with_physical_islands(view: BoardView<'_>) -> Result<(Self, Copper, Vec<Vec<usize>>), String> {
        Self::try_with_physical_islands_with_workers(view, super::parallel::default_worker_count())
    }

    /// Return shared clearance contours plus their original routed islands using at most `workers`
    /// native threads (`0` requests available cores, capped at 16; WebAssembly runs single-threaded).
    pub(super) fn try_with_physical_islands_with_workers(view: BoardView<'_>, workers: usize) -> Result<(Self, Copper, Vec<Vec<usize>>), String> {
        #[cfg(test)]
        {
            assert!(!FORBID_SYNCHRONOUS_GEOMETRY.get(), "an over-capacity command started synchronous board geometry");
            record_geometry_workers(workers);
        }
        Self::physical_islands_from_lands(view, || lands(view), workers)
    }

    /// Reject unsupported machining and unresolved material before proving copper contacts.
    fn load_validated_lands(view: BoardView<'_>, load_lands: impl FnOnce() -> Vec<Land>) -> Result<Vec<Land>, String> {
        view.require_post_machining_support()?;
        let lands = load_lands();
        lands.iter().try_for_each(Land::validate_material)?;
        Ok(lands)
    }

    /// Keep the checked land projection and prepared arc contours together with their physical
    /// islands, using at most `workers` native threads.
    fn physical_islands_from_lands(
        view: BoardView<'_>,
        load_lands: impl FnOnce() -> Vec<Land>,
        workers: usize,
    ) -> Result<(Self, Copper, Vec<Vec<usize>>), String> {
        let lands = Self::load_validated_lands(view, load_lands)?;
        let items = super::track::CopperItems { lands: &lands, tracks: view.tracks(), vias: view.vias(), arcs: view.arc_tracks() };
        let arcs = items.arcs.iter().map(ArcGeometry::from_track).collect::<Result<Vec<_>, _>>()?;
        let (copper, members) = if arcs.is_empty() {
            islands_with_workers(items.lands, items.tracks, items.vias, workers)
        } else {
            super::track::islands_with_arc_geoms_with_workers(items, &arcs, workers)
        };
        let merged = with_logical_pad_contacts_with_workers(&lands, &copper, members.clone(), &DirectPadTies::capture(view), workers);
        let geometry = Self::project_contact_refs(view, lands, &copper, &members, merged, arcs);
        Ok((geometry, copper, members))
    }

    /// Keep single-net inheritance conservative in fill on arc boards when a group has a stale via.
    /// Pad intent and competing net-class requirements still remain visible.
    pub(super) fn fill_intended_nets(&self, node: usize) -> &[usize] {
        if self.fill_unknown_nodes.get(node) == Some(&true) { &[] } else { &self.items[node].intended_nets }
    }

    /// Use the strictest member spacing for a bridge while leaving its actual
    /// electrical membership unknown to fill and connection inference.
    pub(super) fn spacing_memberships(&self, node: usize) -> &[usize] {
        let item = &self.items[node];
        self.tie_clearance.bridges.get(&item.name).map_or(item.intended_nets.as_slice(), |(_, member_nets)| member_nets.as_slice())
    }

    pub(super) fn is_tie_bridge(&self, node: usize) -> bool {
        self.items.get(node).is_some_and(|item| self.tie_clearance.bridges.contains_key(&item.name))
    }

    /// Whether this membership owns a pad in a geometrically proven placed tie.
    /// This captures direct pad ties with no bridge artwork too. Each validated
    /// bridge's member nets come from the same pad map, not the logical islands.
    pub(super) fn participates_in_net_tie(&self, membership: usize) -> bool {
        self.tie_clearance.pads.values().any(|&(_, net)| net == Some(membership))
    }

    /// Valid placed net-tie group and resolved intended net of one pad, when proven.
    pub(super) fn net_tie_group(&self, item_name: &str) -> Option<(usize, usize)> {
        let &(group, net) = self.tie_clearance.pads.get(item_name)?;
        Some((group, net?))
    }

    /// Enumerate exact unauthorized bridge contacts independently of requested spacing.
    /// Keys use authored object addresses, so a later snapshot can identify an existing pair.
    pub(super) fn unauthorized_tie_contacts(&self) -> BTreeSet<(&str, &str)> {
        if self.tie_clearance.bridges.is_empty() {
            return BTreeSet::new();
        }
        let index = self.index();
        let mut violations = BTreeSet::new();
        for (i, bridge) in self.items.iter().enumerate().filter(|(i, _)| self.is_tie_bridge(*i)) {
            for j in index.candidates(bridge.contour.bounds(), 0., &bridge.layers) {
                if i == j || self.items[j].mechanical {
                    continue;
                }
                if self.evaluate(i, j, 0).is_some_and(|hit| hit.touches && (hit.clearance_violation || hit.conflicting_nets)) {
                    violations.insert((bridge.name.as_str(), self.items[j].name.as_str()));
                }
            }
        }
        violations
    }

    /// Complete contour/membership projection from already evaluated legacy copper islands.
    pub(super) fn from_islands(
        view: BoardView<'_>,
        lands: Vec<Land>,
        copper: super::track::Copper,
        members: Vec<Vec<usize>>,
        workers: usize,
    ) -> Self {
        let merged = with_logical_pad_contacts_with_workers(&lands, &copper, members.clone(), &DirectPadTies::capture(view), workers);
        Self::from_contacts(view, lands, copper, members, merged)
    }

    /// Project memberships after a resumable caller has completed direct-pad contacts.
    pub(super) fn from_contacts(
        view: BoardView<'_>,
        lands: Vec<Land>,
        copper: super::track::Copper,
        members: Vec<Vec<usize>>,
        merged: Vec<Vec<usize>>,
    ) -> Self {
        Self::project_contacts(view, lands, copper, members, merged, Vec::new())
    }

    /// Keep the contact builder's pad, track, via and arc node order in the prepared objects.
    pub(super) fn project_contacts(
        view: BoardView<'_>,
        lands: Vec<Land>,
        copper: super::track::Copper,
        members: Vec<Vec<usize>>,
        merged: Vec<Vec<usize>>,
        arcs: Vec<ArcGeometry>,
    ) -> Self {
        Self::project_contact_refs(view, lands, &copper, &members, merged, arcs)
    }

    /// Project source contacts without transferring the routed roots needed by zone fill.
    fn project_contact_refs(
        view: BoardView<'_>,
        lands: Vec<Land>,
        copper: &Copper,
        members: &[Vec<usize>],
        merged: Vec<Vec<usize>>,
        arcs: Vec<ArcGeometry>,
    ) -> Self {
        let project = view.project();
        let mut intent = project.board_intent_memberships();
        let tracks = view.tracks();
        let vias = view.vias();
        let via_start = lands.len() + tracks.len();
        let arc_start = via_start + vias.len();
        let arc_tracks = &view.arc_tracks()[..arcs.len()];
        let copper_items = super::track::CopperItems { lands: &lands, tracks, vias, arcs: arc_tracks };
        let intrinsic = super::via_nets::node_membership_with_arcs(project, copper_items, &intent);
        let names: Vec<Option<String>> = members
            .iter()
            .map(|nodes| {
                let unresolved = has_unresolved_via(project, nodes, vias, via_start);
                let nets: BTreeSet<_> = nodes.iter().filter_map(|n| intrinsic[*n]).collect();
                if unresolved || nets.len() != 1 {
                    return None;
                }
                intent.names.get(nets.first()?).cloned().or_else(|| nodes.iter().find_map(|n| lands.get(*n)?.net.clone()))
            })
            .collect();
        let members = merged;
        let ties = DirectPadTies::capture(view);
        let mut tie_clearance = TieClearance::default();
        if !ties.bridges.is_empty() {
            tie_clearance.logical_islands.resize(intrinsic.len(), usize::MAX);
        }
        let mut resolved_routes = if ties.bridges.is_empty() { Vec::new() } else { vec![None; intrinsic.len() - lands.len()] };
        let mut node_nets = vec![Vec::new(); intrinsic.len()];
        let mut fill_unknown_nodes = Vec::new();
        for (logical_island, nodes) in members.iter().enumerate() {
            let nets: Vec<_> = nodes.iter().filter_map(|node| intrinsic.get(*node).copied().flatten()).collect::<BTreeSet<_>>().into_iter().collect();
            let fill_unknown = !arcs.is_empty() && nets.len() == 1 && has_unresolved_via(project, nodes, vias, via_start);
            if !resolved_routes.is_empty()
                && let [net] = nets.as_slice()
                && !has_unresolved_via(project, nodes, vias, via_start)
            {
                for node in nodes.iter().filter_map(|node| node.checked_sub(lands.len())) {
                    resolved_routes[node] = Some(*net);
                }
            }
            if fill_unknown && fill_unknown_nodes.is_empty() {
                fill_unknown_nodes.resize(intrinsic.len(), false);
            }
            for &node in nodes {
                if let Some(island) = tie_clearance.logical_islands.get_mut(node) {
                    *island = logical_island;
                }
                node_nets[node] = nets.clone();
                if fill_unknown && (node >= lands.len() || intrinsic[node].is_none()) {
                    fill_unknown_nodes[node] = true;
                }
            }
        }
        let mut items = Vec::new();
        let mut shorted_pads = BTreeSet::new();
        let pad_process = super::pad_process::projected(view, |process| process.clearance_nm.is_some());
        for (index, land) in lands.iter().enumerate() {
            if node_nets[index].len() > 1 {
                shorted_pads.insert(index);
            }
            let island = copper.pads[&land.key];
            let at = Point { x_nm: land.corners.iter().map(|p| p.x_nm).sum::<i64>() / 4, y_nm: land.corners.iter().map(|p| p.y_nm).sum::<i64>() / 4 };
            let name = format!("{}:{}", land.key.0, land.key.1);
            if let Some(member) = ties.owner(&land.key) {
                tie_clearance.pads.insert(name.clone(), member);
            }
            if !ties.bridges.is_empty()
                && let Some(net) = intrinsic[index]
            {
                tie_clearance.resolved_pads.insert(name.clone(), net);
            }
            let local_clearance_nm = pad_process.get(&name).and_then(|(process, _)| process.clearance_nm).unwrap_or(0);
            items.push(Object {
                name,
                local_clearance_nm,
                kind: ObjectKind::Pad,
                contour: land.contour(),
                layers: land.layers.clone(),
                island,
                intended_nets: intrinsic[index].map(|net| vec![net]).unwrap_or_else(|| node_nets[index].clone()),
                net: land.net.clone().or_else(|| names[island].clone()),
                mechanical: false,
                at,
            });
        }
        for (index, track) in view.tracks().iter().enumerate() {
            let island = copper.tracks[&track.id];
            items.push(Object {
                name: track.id.to_string(),
                kind: ObjectKind::Track,
                contour: Contour::capsule(track.start, track.end, track.width_nm as f64 / 2.),
                layers: vec![track.layer],
                island,
                intended_nets: node_nets[lands.len() + index].clone(),
                net: names[island].clone(),
                mechanical: false,
                local_clearance_nm: 0,
                at: Point { x_nm: track.start.x_nm / 2 + track.end.x_nm / 2, y_nm: track.start.y_nm / 2 + track.end.y_nm / 2 },
            });
        }
        let layers: Vec<_> = view.layers().into_iter().filter(|l| l.purpose == super::setup::LayerPurpose::Copper).map(|l| l.id).collect();
        for (index, via) in view.vias().iter().enumerate() {
            let island = copper.vias[&via.id];
            items.push(Object {
                name: via.id.to_string(),
                kind: ObjectKind::Via,
                contour: Contour::capsule(via.at, via.at, via.diameter_nm as f64 / 2.),
                layers: via.span_layers().unwrap_or_else(|| layers.clone()),
                island,
                intended_nets: node_nets[lands.len() + view.tracks().len() + index].clone(),
                net: names[island].clone(),
                at: via.at,
                mechanical: false,
                local_clearance_nm: 0,
            });
        }
        for (index, (arc, geometry)) in arc_tracks.iter().zip(arcs).enumerate() {
            let island = copper.arcs[&arc.id];
            items.push(Object {
                name: arc.id.to_string(),
                kind: ObjectKind::Track,
                contour: Contour::from_arc(geometry),
                layers: vec![arc.layer],
                island,
                intended_nets: node_nets[arc_start + index].clone(),
                net: names[island].clone(),
                at: geometry.midpoint(),
                mechanical: false,
                local_clearance_nm: 0,
            });
        }
        // Preserve copper-node indexing for the shorts and rules consumers. Only boards with
        // relevant definitions need a second walk over placements; this does not build views.
        if project.board.definitions.values().any(|definition| !definition.non_plated_holes.is_empty() || !definition.mechanical_slots.is_empty()) {
            let machining = std::cell::OnceCell::new();
            for footprint in project.board.footprints() {
                let Some(definition) = project.board.definition_for(footprint) else { continue };
                for (index, hole) in footprint.non_plated_holes(definition).enumerate() {
                    let name = format!("footprint-{}:npth:{}", footprint.id, index + 1);
                    let mut add_opening = |diameter: i64, layers: Vec<Uuid>, name| {
                        items.push(Object {
                            name,
                            kind: ObjectKind::Other,
                            contour: Contour::capsule(hole.center, hole.center, diameter as f64 / 2.),
                            layers,
                            island: usize::MAX,
                            intended_nets: Vec::new(),
                            net: None,
                            at: hole.center,
                            mechanical: true,
                            local_clearance_nm: 0,
                        });
                    };
                    if !hole.machining.is_empty()
                        && let Ok(stack) = machining.get_or_init(|| NpthStack::capture(view))
                    {
                        for (diameter, layers) in stack.diameters(&hole, footprint.bottom) {
                            add_opening(diameter, layers, format!("{name}:{diameter}"));
                        }
                    } else {
                        add_opening(hole.diameter_nm, layers.clone(), name);
                    }
                }
                for (index, (at, slot)) in footprint.mechanical_slots(definition).enumerate() {
                    items.push(Object {
                        name: format!("footprint-{}:np_slot:{}", footprint.id, index + 1),
                        kind: ObjectKind::Other,
                        contour: slot.contour(),
                        layers: layers.clone(),
                        island: usize::MAX,
                        intended_nets: Vec::new(),
                        net: None,
                        at,
                        mechanical: true,
                        local_clearance_nm: 0,
                    });
                }
            }
        }
        // Keep accepted/logical membership names from the same pad projection even on
        // via-free boards. A conflicting track deliberately has no single island name.
        for (land, member) in lands.iter().zip(intrinsic) {
            if let (Some(member), Some(name)) = (member, &land.net) {
                intent.names.entry(member).or_insert_with(|| name.clone());
            }
        }
        for (object, net) in items[lands.len()..].iter().zip(resolved_routes) {
            if let Some(net) = net {
                tie_clearance.resolved_routes.insert(object.name.clone(), net);
            }
        }
        for (index, bridge) in ties.bridges.into_iter().enumerate() {
            tie_clearance.bridges.insert(bridge.name.clone(), (bridge.group, bridge.member_nets));
            items.push(Object {
                name: bridge.name,
                kind: ObjectKind::Other,
                at: bridge.points[0],
                contour: Contour::polygon(bridge.points.into(), 0),
                layers: vec![bridge.layer],
                intended_nets: Vec::new(),
                island: usize::MAX - 1 - index,
                net: None,
                mechanical: false,
                local_clearance_nm: 0,
            });
        }
        Self {
            items,
            lands,
            members,
            intent,
            fill_unknown_nodes,
            shorted_pads,
            tie_clearance: Arc::new(tie_clearance),
            tie_probe_source: true,
            tie_probe_unchanged: None,
            index: OnceLock::new(),
        }
    }
    /// Stream conservative shared-layer bound candidates independently of narrow-phase tests.
    /// Equality stays in the candidate set; neither names nor physical connectivity prune it.
    fn candidate_pairs(&self, clearance_nm: i64) -> impl Iterator<Item = (usize, usize)> + '_ {
        let clearance = clearance_nm as f64;
        let bounds: Vec<_> = self.items.iter().map(|item| item.contour.bounds()).collect();
        let mut order: Vec<_> = (0..self.items.len()).collect();
        order.sort_by(|a, b| bounds[*a][0].total_cmp(&bounds[*b][0]));
        let (mut position, mut next) = (0, 1);
        std::iter::from_fn(move || {
            while position < order.len() {
                if next >= order.len() {
                    position += 1;
                    next = position + 1;
                    continue;
                }
                let (i, j) = (order[position], order[next]);
                next += 1;
                if bounds[j][0] > bounds[i][2] + clearance {
                    position += 1;
                    next = position + 1;
                    continue;
                }
                if near_bounds(bounds[i], bounds[j], clearance) && share_layers(&self.items[i].layers, &self.items[j].layers) {
                    return Some((i.min(j), i.max(j)));
                }
            }
            None
        })
    }
    /// Free at most `budget` objects, lands, islands, intent or net-tie entries, returning the unused
    /// budget, for a job that owns the geometry after its last query. What stays for the final
    /// drop is one allocation per emptied list and the lazily built query index, which holds one
    /// group per copper layer plus the spanning group.
    pub(in crate::board) fn release(&mut self, mut budget: usize) -> usize {
        while budget > 0 && (self.items.pop().is_some() || self.lands.pop().is_some() || self.members.pop().is_some()) {
            budget -= 1;
        }
        while budget > 0 && (self.intent.ids.pop_first().is_some() || self.intent.names.pop_first().is_some()) {
            budget -= 1;
        }
        if let Some(ties) = Arc::get_mut(&mut self.tie_clearance) {
            while budget > 0
                && (ties.pads.pop_first().is_some()
                    || ties.bridges.pop_first().is_some()
                    || ties.resolved_routes.pop_first().is_some()
                    || ties.resolved_pads.pop_first().is_some())
            {
                budget -= 1;
            }
        }
        budget
    }
    /// Bound every pair search by the largest authored pad request or supplied class rule.
    fn local_clearance_floor(&self, requested: i64) -> i64 {
        self.items.iter().map(|item| item.local_clearance_nm).fold(requested, i64::max)
    }

    /// Build a conservative clearance cursor using the greatest applicable rule. Public
    /// `pairs()` still returns its legacy AABB candidates, even when they do not violate.
    pub(super) fn clearance_walk(&self, clearance_nm: i64, context: Option<&super::class_rules::Context>) -> PairWalk {
        let maximum = self.local_clearance_floor(context.map_or(clearance_nm, |context| context.max_clearance(clearance_nm)));
        PairWalk::new(self.items.iter().map(|item| &item.contour), maximum)
    }

    /// Build the immutable four-axis bounds index and broad-phase clearance radius once so
    /// parallel DRC workers can query independent source items concurrently. The radius is the
    /// same conservative bound as [`Self::clearance_walk`], including authored local clearances.
    pub(super) fn clearance_index(&self, clearance_nm: i64, context: Option<&super::class_rules::Context>) -> (PairIndex, f64) {
        let maximum = self.local_clearance_floor(context.map_or(clearance_nm, |context| context.max_clearance(clearance_nm)));
        (PairIndex::new(self.items.iter().map(|item| &item.contour)), maximum as f64)
    }

    /// Apply the checker’s exemptions and exact spacing predicate to one canonical pair.
    /// Only one equal, resolved intended net proves a same-net exemption; equal display names
    /// do not exempt unresolved islands.
    pub(super) fn clearance_decision(
        &self,
        i: usize,
        j: usize,
        clearance_nm: i64,
        context: Option<&super::class_rules::Context>,
    ) -> Option<Decision> {
        let (a, b) = (&self.items[i], &self.items[j]);
        if a.island == b.island || (a.intended_nets.len() == 1 && a.intended_nets == b.intended_nets) {
            return None;
        }
        self.evaluate(i, j, context.map_or(clearance_nm, |context| context.clearance(Some(i), j, clearance_nm)))
    }

    /// Stream conservative candidates for synchronous DRC without retaining an all-pairs table.
    pub(super) fn clearance_pairs<'a>(
        &'a self,
        clearance_nm: i64,
        context: Option<&'a super::class_rules::Context>,
    ) -> impl Iterator<Item = Decision> + 'a {
        let mut walk = self.clearance_walk(clearance_nm, context);
        std::iter::from_fn(move || {
            loop {
                match walk.step() {
                    PairStep::Pending => (),
                    PairStep::Done => return None,
                    PairStep::Pair(i, j) => {
                        if let Some(decision) = self.clearance_decision(i, j, clearance_nm, context) {
                            return Some(decision);
                        }
                    }
                }
            }
        })
    }
    /// Items whose bounds lie within `clearance_nm` of `bounds` on any of `layers`, in source
    /// order, from the shared lazily built index. Callers apply their own exact predicate.
    pub(super) fn candidates_near(&self, bounds: [f64; 4], clearance_nm: f64, layers: &[Uuid]) -> Vec<usize> {
        self.index().candidates(bounds, clearance_nm, layers)
    }

    /// Inspect only the local mechanical neighbors of an already resolved copper contour.
    pub(super) fn mechanical_violation(&self, index: usize, clearance_nm: i64) -> bool {
        let item = &self.items[index];
        self.index().candidates(item.contour.bounds(), clearance_nm as f64, &item.layers).into_iter().any(|other| {
            self.items[other].mechanical && self.evaluate(index, other, clearance_nm).is_some_and(|decision| decision.clearance_violation)
        })
    }

    /// Evaluate shape separation independently of the candidate-enumeration strategy.
    pub(super) fn evaluate(&self, i: usize, j: usize, clearance_nm: i64) -> Option<Decision> {
        let (a, b) = (&self.items[i], &self.items[j]);
        (share_layers(&a.layers, &b.layers) && !(a.mechanical && b.mechanical)).then(|| {
            let clearance_nm =
                if a.mechanical || b.mechanical { clearance_nm } else { clearance_nm.max(a.local_clearance_nm).max(b.local_clearance_nm) };
            let gap = a.contour.clearance_gap(&b.contour, a.contour.gap(&b.contour), clearance_nm as f64);
            let mut decision = decision(Some(i), j, gap, &a.intended_nets, &b.intended_nets, a.island == b.island, clearance_nm);
            self.tie_clearance.apply(&mut decision, a, b);
            if a.mechanical || b.mechanical { decision.mechanical_clearance() } else { decision }
        })
    }
}

/// Only the via index range can carry a stale authored via assignment.
fn has_unresolved_via(project: &Project, nodes: &[usize], vias: &[Via], via_start: usize) -> bool {
    nodes
        .iter()
        .filter_map(|node| node.checked_sub(via_start).and_then(|index| vias.get(index)))
        .any(|via| via.net_assignment.is_some_and(|address| project.via_net_state(address) != "active"))
}

impl Decision {
    /// Whether a design check reports this decision as a clearance finding. Contact that the
    /// decision already rejects (an unapproved tie bridge, a non-plated hole, a short at a zero
    /// rule) is always reported. A gap short of the rule is reported only when it misses by
    /// more than [`ROUNDING_SLACK_NM`]; interactive tools keep the strict `clearance_violation`,
    /// so nothing they accept is ever reported.
    pub(crate) fn reportable(&self) -> bool {
        self.clearance_violation && (self.touches || short_of_rule(self.gap_nm, self.clearance_nm as f64))
    }

    /// A mechanical opening remains blocked on contact even at zero configured copper clearance.
    /// Contact with an opening cannot be reported as electrical conflict.
    fn mechanical_clearance(mut self) -> Self {
        self.clearance_violation |= self.touches;
        self.conflicting_nets = false;
        self
    }
}

/// Shared inputs for finalizing each disposable probe decision against captured tie rules.
struct ProbeContext<'a> {
    contour: &'a Contour,
    connected: &'a [usize],
    bridge_net: Option<usize>,
    incoming_pad: Option<&'a Object>,
}

impl ClearanceQuery {
    /// Finalize one disposable probe decision for either a synchronous or resumable caller.
    fn probe_decision(&self, probe: &ProbeContext<'_>, index: usize, item: &Object, gap: f64, required: i64) -> Decision {
        let gap = probe.contour.clearance_gap(&item.contour, gap, required as f64);
        let mut result = decision(None, index, gap, probe.connected, self.probe_contact_nets(item), false, required);
        let unchanged = self.geometry.tie_probe_unchanged(index) && self.objects().get(index).is_some_and(|source| std::ptr::eq(source, item));
        self.geometry.tie_clearance.apply_probe(&mut result, item, probe.bridge_net, probe.incoming_pad, unchanged);
        if item.mechanical { result.mechanical_clearance() } else { result }
    }
}

/// How far a measured gap may fall short of a spacing rule and still meet it, in nanometres.
/// Board coordinates are whole nanometres, so a rotated pad's corners, an arc's centre or a
/// track's end each round by up to about 0.7 nm; two such contours set exactly at the rule can
/// measure up to about 1.4 nm closer. A rounded-rectangle pad's core is derived from its rounded
/// corners and rounded again, so two of them can measure up to about 2.83 nm closer; the slack is
/// 3 nm. Design checks treat a gap within this slack of the rule as meeting it.
pub(crate) const ROUNDING_SLACK_NM: f64 = 3.0;

/// Whether `gap_nm` breaks a minimum spacing of `required_nm` for a design-check finding.
/// Equality passes, and so does a gap within [`ROUNDING_SLACK_NM`] of the rule. Contact or
/// overlap (`gap_nm <= 0`) always breaks a positive rule. Callers decide contact and crossing
/// at a zero rule on their own (copper contact, outline crossing, touching holes), so the slack
/// never hides copper that touches or crosses.
pub(crate) fn short_of_rule(gap_nm: f64, required_nm: f64) -> bool {
    gap_nm < required_nm - ROUNDING_SLACK_NM || (required_nm > 0. && gap_nm <= 0.)
}

/// Unknown membership never proves same-net clearance exemption. Conflicted islands retain all
/// memberships for short decisions; even two equal conflicting sets are not one intended net.
fn decision(first: Option<usize>, second: usize, gap_nm: f64, a: &[usize], b: &[usize], same_island: bool, clearance_nm: i64) -> Decision {
    let same_net = a.len() == 1 && a == b;
    let conflicting_nets = gap_nm <= 0. && a.first().or_else(|| b.first()).is_some_and(|first| a.iter().chain(b).any(|net| net != first));
    Decision {
        first,
        second,
        gap_nm,
        touches: gap_nm <= 0.,
        clearance_violation: !same_island && !same_net && gap_nm < clearance_nm as f64,
        conflicting_nets,
        clearance_nm,
    }
}

/// Layer sets are explicit: an empty set never invents an all-layer copper span.
fn share_layers(a: &[Uuid], b: &[Uuid]) -> bool {
    a.iter().any(|layer| b.contains(layer))
}

/// Inclusive expanded AABB comparison. False positives are allowed; final predicates decide.
pub(super) fn near_bounds(a: [f64; 4], b: [f64; 4], clearance: f64) -> bool {
    a[0] <= b[2] + clearance && b[0] <= a[2] + clearance && a[1] <= b[3] + clearance && b[1] <= a[3] + clearance
}

#[cfg(test)]
mod tests;
