//! Manually polled search continuation, shared by synchronous callers and bounded hosts.
use super::*;
use std::{
    future::Future,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll, Waker},
};

pub(super) use crate::board::work::yield_unit;

/// Retain the walk's own stack and local geometry across budget boundaries without replay.
pub(super) async fn walk(
    query: crate::board::clearance::RouteObstacles<'_>,
    request: &Request,
    budget: usize,
    progress: Arc<AtomicUsize>,
) -> Result<Plan, CommandError> {
    let mut walker = walkaround::Walker::new(query, request, budget, progress)?;
    let result = if request.mode == Mode::Highlight { walker.highlight(request).await } else { walker.run_target(request).await };
    match result {
        Ok(mut plan) => {
            if request.mode == Mode::Walkaround
                && !plan.start_blocked
                && plan.points.len() >= 2
                && let Outcome::Blocked { last_legal } = plan.outcome
            {
                // The whole prefix was exact-confirmed, even if no nearby-goal refinement
                // succeeded. Its displayed endpoint is still a valid vertex to fix.
                plan.adjusted_target = Some(last_legal);
            }
            Ok(plan)
        }
        Err(walkaround::Stop::Exhausted) => Ok(Plan {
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
        Err(walkaround::Stop::Failed(error)) => Err(error),
    }
}

/// Project prior track replacements and through-via moves onto captured copper objects.
pub(crate) fn project_objects(
    objects: &[crate::board::clearance::Object],
    replacements: &[crate::board::track::replacements::Replacement],
    via_moves: &[ViaMove],
) -> Vec<crate::board::clearance::Object> {
    project_objects_with_unchanged(objects, replacements, via_moves, |_| None).0
}

/// Project prior displacements and return a parallel flag marking unchanged source objects
/// (`true`) versus displaced copper and routed tracks/vias on displaced raw or logical
/// components (`false`).
fn project_objects_with_unchanged(
    objects: &[crate::board::clearance::Object],
    replacements: &[crate::board::track::replacements::Replacement],
    via_moves: &[ViaMove],
    logical_island: impl Fn(usize) -> Option<usize>,
) -> (Vec<crate::board::clearance::Object>, Vec<bool>) {
    use crate::board::{clearance::ObjectKind, geometry::Contour};
    use std::collections::{BTreeMap, BTreeSet};

    let tracks: BTreeMap<Uuid, &[Point]> = replacements.iter().map(|r| (r.track, r.points.as_slice())).collect();
    let vias: BTreeMap<Uuid, Point> = via_moves.iter().map(|m| (m.via, m.at)).collect();
    let mut displaced_islands = BTreeSet::new();
    let mut displaced_logical = BTreeSet::new();
    for (index, object) in objects.iter().enumerate() {
        let displaced = match object.kind {
            ObjectKind::Track => Uuid::parse_str(&object.name).is_ok_and(|id| tracks.contains_key(&id)),
            ObjectKind::Via => Uuid::parse_str(&object.name).is_ok_and(|id| vias.contains_key(&id)),
            _ => false,
        };
        if displaced {
            displaced_islands.insert(object.island);
            displaced_logical.extend(logical_island(index));
        }
    }
    let capacity = objects.len() + replacements.iter().map(|r| r.points.len().saturating_sub(2)).sum::<usize>();
    let mut items = Vec::with_capacity(capacity);
    let mut unchanged = Vec::with_capacity(capacity);
    for (index, object) in objects.iter().enumerate() {
        match object.kind {
            ObjectKind::Track => {
                if let Ok(id) = Uuid::parse_str(&object.name)
                    && let Some(&points) = tracks.get(&id)
                {
                    let radius = object.contour.radius;
                    for leg in points.windows(2) {
                        let mut part = object.clone();
                        part.contour = Contour::capsule(leg[0], leg[1], radius);
                        part.at = Point { x_nm: leg[0].x_nm / 2 + leg[1].x_nm / 2, y_nm: leg[0].y_nm / 2 + leg[1].y_nm / 2 };
                        items.push(part);
                        unchanged.push(false);
                    }
                    continue;
                }
            }
            ObjectKind::Via => {
                if let Ok(id) = Uuid::parse_str(&object.name)
                    && let Some(&at) = vias.get(&id)
                {
                    let mut moved = object.clone();
                    moved.at = at;
                    moved.contour = Contour::capsule(at, at, object.contour.radius);
                    items.push(moved);
                    unchanged.push(false);
                    continue;
                }
            }
            _ => {}
        }
        let route_on_displaced = matches!(object.kind, ObjectKind::Track | ObjectKind::Via)
            && (displaced_islands.contains(&object.island) || logical_island(index).is_some_and(|logical| displaced_logical.contains(&logical)));
        items.push(object.clone());
        unchanged.push(!route_on_displaced);
    }
    (items, unchanged)
}

/// Project prior track replacements and through-via moves into a read-only obstacle view
/// so walkaround and highlight legs avoid moved copper without hitting stale ghost positions,
/// while preserving net-tie bridge-contact proof for unchanged source copper.
fn project_displaced(
    query: &ClearanceQuery,
    replacements: &[crate::board::track::replacements::Replacement],
    via_moves: &[ViaMove],
) -> Result<ClearanceQuery, CommandError> {
    let (items, unchanged) = project_objects_with_unchanged(query.objects(), replacements, via_moves, |index| query.tie_logical_island(index));
    query.with_projected_objects(items, unchanged)
}

/// Select a read-only solver for inputs already validated by the caller.
async fn run(query: &ClearanceQuery, request: &Request, budget: usize, progress: Arc<AtomicUsize>) -> Result<Plan, CommandError> {
    match request.mode {
        Mode::Walkaround | Mode::Highlight => {
            if request.replacements.is_empty() && request.via_moves.is_empty() {
                if let Some(plan) = fixed_via_gate(query.into(), request, budget, progress.clone(), &|_| false).await? {
                    return Ok(plan);
                }
                walk(query.into(), request, budget, progress).await
            } else {
                let projected = project_displaced(query, &request.replacements, &request.via_moves)?;
                if let Some(plan) = fixed_via_gate((&projected).into(), request, budget, progress.clone(), &|_| false).await? {
                    return Ok(plan);
                }
                let mut plan = walk((&projected).into(), request, budget, progress).await?;
                if matches!(plan.outcome, Outcome::Reached | Outcome::Blocked { .. }) {
                    plan.replacements = request.replacements.clone();
                    plan.replacements.sort_by_key(|r| r.track);
                    plan.via_moves = request.via_moves.clone();
                }
                Ok(plan)
            }
        }
        Mode::Shove | Mode::ShoveVias => shove::run(query, request, budget, progress).await,
    }
}

/// Follow a trace-mode guide over the same captured copper. Exhaustion and a blocked prefix
/// map exactly as they do for a walkaround plan.
async fn follow(
    query: crate::board::clearance::RouteObstacles<'_>,
    request: &Request,
    guide: &[Point],
    budget: usize,
    progress: Arc<AtomicUsize>,
) -> Result<Plan, CommandError> {
    if let Some(plan) = fixed_via_gate(query, request, budget, progress.clone(), &|_| false).await? {
        return Ok(plan);
    }
    let mut walker = walkaround::Walker::new(query, request, budget, progress)?;
    let result = walker.follow(request, guide).await;
    match result {
        Ok(mut plan) => {
            if !plan.start_blocked
                && plan.points.len() >= 2
                && let Outcome::Blocked { last_legal } = plan.outcome
            {
                plan.adjusted_target = Some(last_legal);
            }
            Ok(plan)
        }
        Err(walkaround::Stop::Exhausted) => Ok(settled(vec![request.head], Outcome::Incomplete, walker.probes())),
        Err(walkaround::Stop::Failed(error)) => Err(error),
    }
}

/// Every mode and trace first refuses a gesture via that breaks clearance, naming what it
/// meets, so no mode places such a via and none blames a later leg for it. The shove modes
/// pass the copper they may displace as `may_move`, so the gate leaves it to them. `None` when
/// the request has no fixed via or every one is legal; an exhausted budget gives an incomplete
/// plan.
///
/// # Errors
///
/// Fails when the head cannot be captured or the query fails.
pub(super) async fn fixed_via_gate(
    query: crate::board::clearance::RouteObstacles<'_>,
    request: &Request,
    budget: usize,
    progress: Arc<AtomicUsize>,
    may_move: &(dyn Fn(usize) -> bool + Sync),
) -> Result<Option<Plan>, CommandError> {
    if !request.fixed.iter().any(|piece| matches!(piece, FixedCopper::Via { .. })) {
        return Ok(None);
    }
    let mut walker = walkaround::Walker::new(query, request, budget, progress)?;
    match walker.fixed_via_blocked(request, may_move).await {
        Ok(plan) => Ok(plan),
        Err(walkaround::Stop::Exhausted) => Ok(Some(settled(vec![request.head], Outcome::Incomplete, walker.probes()))),
        Err(walkaround::Stop::Failed(error)) => Err(error),
    }
}

/// A plan with nothing but `points` and `outcome`: no blocker, displacement or adjustment.
pub(super) fn settled(points: Vec<Point>, outcome: Outcome, probes: usize) -> Plan {
    Plan {
        adjusted_target: None,
        start_blocked: false,
        start_blocker: None,
        via_moves: Vec::new(),
        replacements: Vec::new(),
        shove: None,
        points,
        narrowed: None,
        outcome,
        blocker: None,
        collisions: Default::default(),
        probes,
    }
}

/// Drain the same continuation for existing synchronous clients, checking cancellation at
/// every work boundary. Cancellation never returns a partially validated path.
pub(super) fn complete(query: &ClearanceQuery, request: &Request, budget: usize, cancel: &dyn Fn() -> bool) -> Result<Plan, CommandError> {
    let progress = Arc::new(AtomicUsize::new(0));
    let future = run(query, request, budget, progress.clone());
    drain(future, request.head, &progress, cancel)
}

/// Drain a trace-mode continuation with the same cancellation contract as [`complete`].
pub(super) fn complete_trace(
    query: &ClearanceQuery,
    request: &Request,
    guide: &[Point],
    budget: usize,
    cancel: &dyn Fn() -> bool,
) -> Result<Plan, CommandError> {
    let progress = Arc::new(AtomicUsize::new(0));
    let future = follow(query.into(), request, guide, budget, progress.clone());
    drain(future, request.head, &progress, cancel)
}

/// Poll `future` to completion, returning a head-only canceled plan as soon as `cancel` is set.
fn drain(
    future: impl Future<Output = Result<Plan, CommandError>>,
    head: Point,
    progress: &AtomicUsize,
    cancel: &dyn Fn() -> bool,
) -> Result<Plan, CommandError> {
    let mut future = std::pin::pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if cancel() {
            return Ok(settled(vec![head], Outcome::Canceled, progress.load(Ordering::Relaxed)));
        }
        if let Poll::Ready(plan) = future.as_mut().poll(&mut cx) {
            return plan;
        }
    }
}

/// Owned continuation suitable for either the native snapshot worker or browser frame queue.
pub(in crate::board) struct Search {
    future: Pin<Box<dyn Future<Output = Result<Plan, CommandError>> + Send>>,
    progress: Arc<AtomicUsize>,
}
impl Search {
    /// Own captured inputs so suspension cannot borrow a live editor/session.
    pub(super) fn new(query: Arc<ClearanceQuery>, request: Request, budget: usize) -> Self {
        let progress = Arc::new(AtomicUsize::new(0));
        let counter = progress.clone();
        let future = Box::pin(async move {
            super::validate(&query, &request, budget)?;
            run(&query, &request, budget, counter).await
        });
        Self { future, progress }
    }
    /// Own the drag input across cooperative steps. Cursor drags also check
    /// that their motion did not pass across a stationary trace.
    pub(in crate::board) fn drag(
        query: Arc<ClearanceQuery>,
        ends: Vec<crate::board::track::Ends>,
        mode: Mode,
        cursor_drag: bool,
        merge_same_net: bool,
    ) -> Self {
        let progress = Arc::new(AtomicUsize::new(0));
        let counter = progress.clone();
        let future =
            Box::pin(async move { shove::drag(&query, ends, mode, cursor_drag, merge_same_net, mode.default_probe_budget(), counter).await });
        Self { future, progress }
    }
    /// Exact probes completed so far, independent of host scheduling frequency.
    pub(super) fn probes(&self) -> usize {
        self.progress.load(Ordering::Relaxed)
    }
    /// Advance at most the supplied suspension boundaries; partial paths stay private.
    pub(in crate::board) fn step(&mut self, budget: usize) -> Option<Result<Plan, CommandError>> {
        let mut cx = Context::from_waker(Waker::noop());
        for _ in 0..budget {
            if let Poll::Ready(plan) = self.future.as_mut().poll(&mut cx) {
                return Some(plan);
            }
        }
        None
    }
}
