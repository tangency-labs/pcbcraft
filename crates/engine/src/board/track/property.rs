//! Resumable, step-budgeted planning for `pcb.set_property` over an immutable board snapshot.
//!
//! Query binding, optional net-membership resolution, predicate evaluation and candidate
//! construction all yield between bounded work units so large boards and wide queries stay
//! cancellable on the worker thread without stalling editor responsiveness.
use super::{preparation::BaseProjection, *};
use crate::board::{
    query::{ObjectKind, ObjectMatch, Row, bind_board_query},
    via_nets::Memberships,
    view::BoardTarget,
    work::yield_unit,
};
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, TryLockError},
    task::{Context, Poll, Waker},
};

/// Counts on successful validation, shared by revision-only and full replies.
#[derive(serde::Serialize)]
struct PropertyCounts {
    matched: usize,
    changed: usize,
    already_ok: usize,
    refused: usize,
}

/// Planned property edit ready for copper contact/class validation and publication.
pub(super) struct PreparedProperty {
    /// Next project when at least one track changes; `None` for no-ops and empty query matches.
    pub candidate: Option<Project>,
    /// Addressed track IDs requiring contact and net-class validation when effectful.
    pub added: BTreeSet<Uuid>,
    /// Partial report (`{"property_edit": ...}`); commit stamps `"revision"`.
    pub report: Value,
}

/// Own the immutable inputs while any native or browser work queue advances `pcb.set_property`.
/// Dropping the continuation cancels all remaining work without mutating project state.
pub(super) struct Planner {
    work: Pin<Box<dyn Future<Output = Result<PreparedProperty, CommandError>> + Send>>,
    completed: usize,
}

impl Planner {
    /// Capture only owned inputs; the first planning unit runs when polled.
    pub(super) fn new(snapshot: Arc<Project>, target: BoardTarget, base: Arc<Mutex<BaseProjection>>, params: Arc<Value>) -> Self {
        Self { work: Box::pin(async move { prepare(&snapshot, target, base, &params).await }), completed: 0 }
    }

    /// Consume at most `budget` units, retaining planning state between polls.
    pub(super) fn step(&mut self, budget: usize) -> Option<Result<PreparedProperty, CommandError>> {
        let mut context = Context::from_waker(Waker::noop());
        for _ in 0..budget {
            match self.work.as_mut().poll(&mut context) {
                Poll::Ready(result) => return Some(result),
                Poll::Pending => self.completed = self.completed.saturating_add(1),
            }
        }
        None
    }

    /// Logical progress, not an estimate of total work on a dense board.
    pub(super) fn completed(&self) -> usize {
        self.completed
    }
}

/// Plan and validate a property edit against an immutable board snapshot without mutating it.
async fn prepare(project: &Project, target: BoardTarget, base: Arc<Mutex<BaseProjection>>, params: &Value) -> Result<PreparedProperty, CommandError> {
    yield_unit().await;
    let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let query = params.get("query").and_then(Value::as_str);
    let addressed = if let Some(text) = query {
        query_track_ids_async(project, view, base, text).await?
    } else {
        selected_ids_async(params, view.tracks()).await?
    };
    let matched = addressed.len();
    if matched == 0 && query.is_none() {
        return Err(CommandError::InvalidParams("name at least one track".into()));
    }
    if params.get("max_objects").is_some() {
        let max_objects: usize = param(params, "max_objects")?;
        if matched > max_objects {
            return Err(CommandError::PropertyCap { matched, max_objects });
        }
    }
    let width_nm: i64 = param(params, "value")?;
    let mut tracks = Vec::with_capacity(project.board.tracks.len());
    let mut changed = 0usize;
    for track in &project.board.tracks {
        yield_unit().await;
        let mut next = track.clone();
        if addressed.contains(&next.id) {
            changed += usize::from(next.width_nm != width_nm);
            next.width_nm = width_nm;
        }
        tracks.push(next);
    }
    let report = json!({"property_edit": PropertyCounts { matched, changed, already_ok: matched - changed, refused: 0 }});
    if changed == 0 {
        return Ok(PreparedProperty { candidate: None, added: BTreeSet::new(), report });
    }
    let mut vias = project.board.vias.clone();
    validate_async(project, &mut tracks, &mut vias).await.map_err(CommandError::InvalidParams)?;
    let mut next = project.clone();
    let board = Arc::make_mut(&mut next.board);
    board.tracks = tracks;
    board.vias = vias;
    protect_locked(project, &next)?;
    Ok(PreparedProperty { candidate: Some(next), added: addressed, report })
}

/// Resolve an explicit UUID list against the board's tracks in bounded units.
async fn selected_ids_async(params: &Value, tracks: &[Track]) -> Result<BTreeSet<Uuid>, CommandError> {
    let Some(raw) = params.get("ids") else {
        return Ok(BTreeSet::new());
    };
    let Some(items) = raw.as_array() else {
        return Err(CommandError::InvalidParams("ids must be unique IDs of existing board items".into()));
    };
    let mut unique = BTreeSet::new();
    for item in items {
        yield_unit().await;
        let Some(id) = item.as_str().and_then(|s| Uuid::parse_str(s).ok()) else {
            return Err(CommandError::InvalidParams("ids must be unique IDs of existing board items".into()));
        };
        if !unique.insert(id) || tracks.binary_search_by_key(&id, |track| track.id).is_err() {
            return Err(CommandError::InvalidParams("ids must be unique IDs of existing board items".into()));
        }
    }
    Ok(unique)
}

/// Evaluate a board query against `view` in bounded units. Any matched non-track refuses the
/// whole edit immediately rather than silently editing a partial subset.
async fn query_track_ids_async(
    project: &Project,
    view: BoardView<'_>,
    base: Arc<Mutex<BaseProjection>>,
    text: &str,
) -> Result<BTreeSet<Uuid>, CommandError> {
    let syntax = crate::query::parse(text).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
    view.require_no_arcs().map_err(CommandError::InvalidParams)?;
    let bound = bind_board_query(view, &syntax.expression).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
    yield_unit().await;
    let membership = if let Some(intent) = bound.intent
        && (!view.tracks().is_empty() || !view.vias().is_empty())
    {
        query_memberships_async(project, view, base, &intent).await?
    } else {
        BTreeMap::new()
    };
    for via in view.vias() {
        let row =
            Row { object: ObjectMatch { kind: ObjectKind::Via, id: via.id }, layers: &bound.copper_layers, net: membership.get(&via.id).copied() };
        if bound.predicate.matches_async(&row).await {
            return Err(CommandError::InvalidParams("width_nm applies to tracks; the query also matched other object kinds".into()));
        }
    }
    let mut addressed = BTreeSet::new();
    for track in view.tracks() {
        let row = Row {
            object: ObjectMatch { kind: ObjectKind::Track, id: track.id },
            layers: std::slice::from_ref(&track.layer),
            net: membership.get(&track.id).copied(),
        };
        if bound.predicate.matches_async(&row).await {
            addressed.insert(track.id);
        }
    }
    Ok(addressed)
}

/// Resolve query memberships from authored linear copper in bounded batches, reusing the
/// shared `BaseProjection` lands so later copper contact phases do not reproject footprints.
async fn query_memberships_async(
    project: &Project,
    view: BoardView<'_>,
    base: Arc<Mutex<BaseProjection>>,
    intent: &Memberships,
) -> Result<BTreeMap<Uuid, usize>, CommandError> {
    let lands = loop {
        let maybe_ready = match base.try_lock() {
            Ok(mut guard) => {
                if let Some(ready) = guard.ready.clone() {
                    Some(ready)
                } else {
                    let next = guard.next;
                    let count = 32;
                    guard.lands.extend(lands_from_footprints(view.footprints_range(next, count)));
                    guard.next = next.saturating_add(count);
                    if guard.next >= project.board.footprints.len() {
                        guard.lands.iter().try_for_each(Land::validate_material).map_err(CommandError::Unavailable)?;
                        let ready = Arc::new(std::mem::take(&mut guard.lands));
                        guard.ready = Some(ready.clone());
                        Some(ready)
                    } else {
                        None
                    }
                }
            }
            Err(TryLockError::WouldBlock) => None,
            Err(TryLockError::Poisoned(_)) => return Err(CommandError::Unavailable("copper preparation state is unavailable".into())),
        };
        if let Some(ready) = maybe_ready {
            break ready;
        }
        yield_unit().await;
    };
    let tracks = view.tracks();
    let vias = view.vias();
    let mut builder = IslandBuilder::new(&lands, tracks, vias);
    while !builder.step(1) {
        yield_unit().await;
    }
    builder.begin_pad_contacts();
    builder.install_direct_pad_ties(&lands, &DirectPadTies::capture(view));
    while !builder.step_pads(lands.len(), 1) {
        yield_unit().await;
    }
    let (_, members) = builder.finish(&lands, tracks, vias);
    yield_unit().await;
    let items = CopperItems { lands: &lands, tracks, vias, arcs: &[] };
    let intrinsic = node_membership_async(project, view, &lands, tracks, vias, intent).await;
    let mut membership = BTreeMap::new();
    for nodes in &members {
        yield_unit().await;
        let unresolved = nodes
            .iter()
            .filter_map(|n| n.checked_sub(items.lands.len() + items.tracks.len()).and_then(|i| items.vias.get(i)))
            .any(|v| v.net_assignment.is_some_and(|a| project.via_net_state(a) != "active"));
        let ids: BTreeSet<_> = nodes.iter().filter_map(|n| intrinsic[*n]).collect();
        if unresolved || ids.len() != 1 {
            continue;
        }
        if let Some(&net_id) = ids.first() {
            for id in routed_ids(nodes, items) {
                membership.insert(id, net_id);
            }
        }
    }
    Ok(membership)
}

/// Compute intrinsic pad and active-via net membership in bounded units, matching
/// `via_nets::node_membership_with_arcs` for linear copper.
async fn node_membership_async(
    project: &Project,
    view: BoardView<'_>,
    lands: &[Land],
    tracks: &[Track],
    vias: &[Via],
    memberships: &Memberships,
) -> Vec<Option<usize>> {
    let accepted = project.board.baseline.as_ref().map(|b| b.terminal_net_index());
    let graph = accepted.is_none().then(|| project.electrical_connectivity());
    let jumpers = super::super::pad_groups::accepted_jumpers(view);
    let local = &project.board.local_nets;
    let mut intrinsic = Vec::with_capacity(lands.len() + tracks.len() + vias.len());
    for land in lands {
        yield_unit().await;
        let net = super::super::Pad::parse(&land.key.0, &land.key.1).and_then(|pad| {
            if let Some((member, _)) = local.pad(pad) {
                return Some(member);
            }
            let assigned = project.board.component_pin_for(pad).and_then(|(component, terminal)| {
                if let Some(accepted) = &accepted {
                    accepted.get(&(component, terminal)).copied()
                } else {
                    graph.as_ref()?.net_index_for(project.component_terminal(component, terminal)?)
                }
            });
            assigned.or_else(|| jumpers.get(&pad.footprint)?.iter().find(|set| set.pads.contains(pad.number.as_str())).map(|set| set.net))
        });
        intrinsic.push(net);
    }
    for track in tracks {
        yield_unit().await;
        intrinsic.push(local.copper(track.id));
    }
    for via in vias {
        yield_unit().await;
        let net = if let Some(address) = via.net_assignment {
            (project.via_net_state(address) == "active").then(|| memberships.ids.get(&address.net).copied()).flatten()
        } else {
            local.copper(via.id)
        };
        intrinsic.push(net);
    }
    intrinsic
}

/// Bounded equivalent of `track::validate` for candidate track and via slices.
async fn validate_async(project: &Project, tracks: &mut [Track], vias: &mut [Via]) -> Result<(), String> {
    validate_counts(tracks.len(), vias.len())?;
    let copper = copper_layer_ids(project);
    let mut ids = BTreeSet::new();
    for track in tracks.iter() {
        yield_unit().await;
        check_track(track, &copper, &mut ids)?;
    }
    check_via_layers(!vias.is_empty(), &copper)?;
    for via in vias.iter() {
        yield_unit().await;
        check_via(via, &mut ids)?;
    }
    tracks.sort_by_key(|track| track.id);
    vias.sort_by_key(|via| via.id);
    Ok(())
}
