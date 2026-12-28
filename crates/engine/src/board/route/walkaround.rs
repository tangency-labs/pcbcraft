//! Walkaround over one captured board. The head goes toward the target in the route's posture;
//! where a leg would break clearance, it follows the blocking copper's hull round, in the
//! cheaper sense, until the posture elbow to the target no longer enters the hull. Copper met
//! while following a hull joins it. Every kept leg is confirmed by the exact clearance probe and
//! the board-outline predicates that DRC uses; where no way round exists the route ends at the
//! walk's nearest legal point to the target. Final passes replace runs of corners with elbows
//! where they are clear, drop loops and retraced legs and cut hairpin corners.
mod alternatives;
mod approach;
mod follow;
mod neck_down;
mod portals;
mod tidy;
mod unfold;

use super::{
    Outcome, Plan, Request,
    hull::Hull,
    posture::{Posture, along, elbow, lattice},
};
use crate::{
    CommandError,
    board::{
        clearance::{RouteBatch, RouteObstacles},
        drc,
        geometry::{Contour, continues_straight},
        track::MAX_PATH_POINTS,
    },
    schematic::Point,
};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// A gesture piece's node and the copper layer of one of its ends; a via's `None` reaches
/// every layer.
type PieceEnd = (usize, Option<Uuid>);

/// Most blocking obstacles (or merged clusters) one walk goes round.
const MAX_BLOCKS: usize = 24;
/// Most times a blocked walk returns to an earlier obstacle to go round its other side.
const MAX_RETRIES: usize = 8;
/// Most obstacles merged into one hull while following it.
const MAX_MERGES: usize = 6;
/// Corners one shortcut may skip.
const SHORTCUT_SPAN: usize = 10;
/// Hull growth beyond the exact requirement, covering whole-nanometre rounding of corners.
const MARGIN_NM: f64 = 2.;
/// A blocked leg shorter than this adds no copper: a sliver toward a wall is not progress.
const MIN_REACH_NM: i64 = 1_000;
/// A detour on the previous result's side is kept unless the other is this much shorter.
const HYSTERESIS: f64 = 0.1;
/// Distinct board objects remembered from failed probes for blocker attribution.
const MAX_MET: usize = 64;

/// Why a walk stopped before finishing.
pub(super) enum Stop {
    /// The probe budget or a search bound ran out.
    Exhausted,
    /// The captured query refused a probe (an invalid layer or object index).
    Failed(CommandError),
}

/// The exact verdict for one leg.
struct Leg {
    legal: bool,
    edge_blocked: bool,
    /// Copper of other memberships that breaks clearance, with each pair's actual requirement.
    blockers: Vec<(usize, i64)>,
}

/// One way round a hull, from where the walk's elbow enters it.
struct Detour {
    /// The elbow leg the walk enters the hull on, and the whole-nanometre entry point.
    leg: usize,
    entry: Point,
    /// Hull corners followed after the entry.
    path: Vec<Point>,
    flip: bool,
    cost: f64,
}

/// The other way round an earlier obstacle: the walked points before it, the points that go
/// round it and the elbow's flip after it. A walk that blocks further on resumes from here.
struct Branch {
    points: Vec<Point>,
    round: Vec<Point>,
    flip: bool,
    blocks: usize,
}

/// Where a walk got to; `blocker` names the first copper that stopped a blocked walk.
struct Walked {
    points: Vec<Point>,
    reached: bool,
    blocker: Option<usize>,
}

/// One planning run: the captured query, the route's copper and membership, and its budget.
pub(super) struct Walker<'a> {
    query: RouteObstacles<'a>,
    layers: [Uuid; 1],
    half: f64,
    posture: Posture,
    highlight: bool,
    head: Point,
    target: Point,
    /// An original gesture contact with resolved membership, lending it to every probe.
    intended_from: Option<usize>,
    /// Islands the head touches; the new copper joins them, so DRC exempts their clearance.
    own_islands: BTreeSet<usize>,
    /// Resolved membership of the original contact (empty for unassigned/free copper).
    route_nets: Vec<usize>,
    /// Displacement permits the original segment's direct contacts, not every member of its net.
    displacement_contacts: Option<BTreeSet<String>>,
    /// Source-line half-plane selected by the incoming push, not the cheapest walk direction.
    displacement_side: Option<(Point, Point, i128)>,
    /// Complete net membership during final connected-path validation only. Search probes
    /// must not inherit contacts from speculative detours, retries or discarded previous plans.
    path_membership: Option<Vec<usize>>,
    outline: drc::Outline,
    budget: usize,
    probes: usize,
    progress: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// Legs already confirmed legal, so repeated checks cost no budget.
    clear: BTreeSet<(i64, i64, i64, i64)>,
    /// The side of the head-to-target line the previous result ran on, if any.
    prefer_side: Option<i8>,
    /// Board objects that made any probe illegal, in first-encounter order, bounded by
    /// [`MAX_MET`]. Planner-added fragments are never recorded.
    met: Vec<usize>,
    /// Narrowest segment in the contiguous fixed prefix joined at the route head.
    fixed_min_width_nm: Option<i64>,
}

impl<'a> Walker<'a> {
    /// Capture the head's copper contacts and the board outline. The request was validated by
    /// the caller; an invalid layer still fails here before any probe is charged.
    pub(super) fn new(
        query: impl Into<RouteObstacles<'a>>,
        request: &Request,
        budget: usize,
        progress: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) -> Result<Self, CommandError> {
        let query = query.into();
        let layers = [request.layer];
        let half = request.width_nm as f64 / 2.;
        let at_head = Contour::capsule(request.head, request.head, half);
        let objects = query;
        let head_candidates = query.candidates(&at_head, &layers)?;
        let (origin, origin_layer, origin_width) = super::shove::pickup_geometry(request);
        let at_origin = Contour::capsule(origin, origin, origin_width as f64 / 2.);
        let candidates = if (origin, origin_layer, origin_width) == (request.head, request.layer, request.width_nm) {
            head_candidates
        } else {
            query.candidates(&at_origin, &[origin_layer])?
        };
        let contacts: Vec<usize> = candidates.into_iter().filter(|i| !objects[*i].mechanical && objects[*i].contour.gap(&at_origin) <= 0.).collect();
        let route_nets: Vec<usize> =
            contacts.iter().flat_map(|i| objects[*i].intended_nets.iter().copied()).collect::<BTreeSet<_>>().into_iter().collect();
        let view = query.authority().view().ok_or_else(|| CommandError::Unavailable("The captured board is no longer available.".into()))?;
        let mut walker = Self {
            query,
            layers,
            half,
            posture: request.posture,
            highlight: request.mode == super::Mode::Highlight,
            head: request.head,
            target: request.target,
            intended_from: contacts.iter().copied().find(|i| !objects[*i].intended_nets.is_empty()),
            own_islands: contacts.iter().map(|i| objects[*i].island).collect(),
            route_nets,
            displacement_contacts: None,
            displacement_side: None,
            path_membership: None,
            outline: view.outline_edges(),
            budget,
            probes: progress.load(std::sync::atomic::Ordering::Relaxed),
            progress,
            clear: BTreeSet::new(),
            prefer_side: None,
            met: Vec::new(),
            fixed_min_width_nm: fixed_prefix_min_width(&request.fixed, request.head, request.layer, request.width_nm),
        };
        walker.prefer_side = walker.side(&request.previous);
        Ok(walker)
    }

    /// Displaced fragments retain their original intent/island even while their source is
    /// excluded from the speculative obstacle projection. Final topology is validated separately.
    pub(super) fn inherit(&mut self, object: &crate::board::clearance::Object, contacts: Option<BTreeSet<String>>) {
        self.route_nets = object.intended_nets.clone();
        self.displacement_contacts = contacts;
        self.own_islands = [object.island].into_iter().collect();
        self.intended_from = None;
        self.fixed_min_width_nm = None;
    }

    /// Restrict displacement to the side ahead of the incoming gesture. A parallel approach
    /// pushes away from its final position; a collinear approach imposes no arbitrary side.
    pub(super) fn push_forward(&mut self, start: Point, end: Point, from: Point, toward: Point) {
        let cross = |x: i128, y: i128| (end.x_nm as i128 - start.x_nm as i128) * y - (end.y_nm as i128 - start.y_nm as i128) * x;
        let motion = cross(toward.x_nm as i128 - from.x_nm as i128, toward.y_nm as i128 - from.y_nm as i128);
        let side = if motion != 0 {
            motion.signum()
        } else {
            -cross(toward.x_nm as i128 - start.x_nm as i128, toward.y_nm as i128 - start.y_nm as i128).signum()
        };
        self.displacement_side = (side != 0).then_some((start, end, side));
    }

    /// Test a soft trace bend with the same inherited membership/contact policy as
    /// its eventual displacement. An obstructed hint may move; protected contacts may not.
    pub(super) async fn displacement_anchor(&mut self, point: Point) -> Result<bool, Stop> {
        Ok(self.check(point, point).await?.legal)
    }

    /// Check the original shove pickup and retain the address of any named obstacle.
    pub(super) async fn displacement_pickup(&mut self, point: Point) -> Result<(bool, Option<String>), Stop> {
        let head = self.check(point, point).await?;
        let blocker = self.named_blocker(&head.blockers).and_then(|index| self.query.get(index)).map(|object| object.name.clone());
        Ok((head.legal, blocker))
    }

    /// Certify one altered leg against the current displacement overlay and hard rules.
    pub(super) async fn displacement_leg(&mut self, a: Point, b: Point, original: [Point; 2]) -> Result<bool, Stop> {
        let baseline = Contour::capsule(original[0], original[1], self.half);
        Ok(self.check_with_baseline(a, b, Some(&baseline)).await?.legal)
    }

    /// Probes charged so far; never more than the budget.
    pub(super) fn probes(&self) -> usize {
        self.probes
    }

    /// Test the preferred elbow without changing it or displacing copper. Keep the full
    /// obstructed path for display and withhold placement authority until every leg passes.
    pub(super) async fn highlight(&mut self, request: &Request) -> Result<Plan, Stop> {
        let points = super::posture::elbow(request.head, request.target, request.posture, request.flipped);
        let head = self.check(self.head, self.head).await?;
        // Keep the head's own blocker: the preview legs add theirs below, and only the head
        // decides whether the pickup itself is refused.
        let head_blocker = self.named_blocker(&head.blockers);
        let mut legal = head.legal;
        let mut blockers = head.blockers;
        for pair in points.windows(2) {
            let leg = self.check(pair[0], pair[1]).await?;
            legal &= leg.legal;
            blockers.extend(leg.blockers);
        }
        let clearance_nm = self.query.membership_clearance(&self.route_nets, &self.route_nets);
        let outcome = if legal && super::legal_incoming(request, &points, clearance_nm).await {
            Outcome::Reached
        } else {
            Outcome::Blocked { last_legal: self.head }
        };
        let mut plan = self.plan(points, outcome, self.named_blocker(&blockers));
        plan.start_blocked = !head.legal;
        plan.start_blocker = head_blocker.and_then(|index| self.query.get(index)).map(|object| object.name.clone());
        plan.collisions = blockers.into_iter().map(|(index, _)| self.query[index].name.clone()).collect();
        Ok(plan)
    }

    /// Preserve an existing drag leg's angle when it clears all captured obstacles.
    pub(super) async fn clear_drag_leg(&mut self, start: Point, end: Point) -> Result<bool, Stop> {
        Ok(self.check(start, end).await?.legal)
    }

    /// Check the route head and reuse an eligible still-legal previous path before searching.
    async fn start(&mut self, request: &Request) -> Result<Option<Plan>, Stop> {
        let head = self.check(self.head, self.head).await?;
        if !head.legal {
            let head_blocker = self.named_blocker(&head.blockers);
            let mut plan = self.plan(vec![self.head], Outcome::Blocked { last_legal: self.head }, head_blocker);
            plan.start_blocked = true;
            plan.start_blocker = head_blocker.and_then(|index| self.query.get(index)).map(|object| object.name.clone());
            return Ok(Some(plan));
        }
        if self.head == self.target {
            return Ok(Some(self.plan(vec![self.head], Outcome::Reached, None)));
        }
        if self.continues(&request.previous).await? {
            return Ok(Some(self.plan(request.previous.clone(), Outcome::Reached, None)));
        }
        Ok(None)
    }

    /// Run ordinary hull walkaround after the head and previous-path checks have been cleared.
    async fn walk_plan(&mut self, request: &Request) -> Result<Plan, Stop> {
        let walked = self.walk(self.head, self.target, request.flipped).await?;
        if walked.points.len() > MAX_PATH_POINTS {
            return Ok(self.plan(vec![self.head], Outcome::Incomplete, None));
        }
        let last = walked.points.last().copied().unwrap_or(self.head);
        let outcome = if walked.reached { Outcome::Reached } else { Outcome::Blocked { last_legal: last } };
        Ok(self.plan(walked.points, outcome, walked.blocker))
    }

    /// Plan the route, yielding between work units. Errors are budget exhaustion or a refused probe; the owner cancels by dropping the continuation.
    pub(super) async fn run(&mut self, request: &Request) -> Result<Plan, Stop> {
        if let Some(plan) = self.start(request).await? {
            return Ok(plan);
        }
        self.walk_plan(request).await
    }

    /// Resolve an exact target, retry legal concave pockets from their other end, or approach
    /// an obstructed walkaround cursor's clearance boundary. All searches retain the original
    /// pickup intent and global budget; a nearby boundary stays explicitly blocked.
    pub(super) async fn run_target(&mut self, request: &Request) -> Result<Plan, Stop> {
        let first = match self.start(request).await {
            Ok(Some(plan)) => return Ok(plan),
            Ok(None) => {
                if request.mode == super::Mode::Walkaround
                    && let Some(plan) = self.neck_down(request).await?
                {
                    return Ok(plan);
                }
                match self.walk_plan(request).await {
                    Ok(plan) if plan.outcome == Outcome::Reached => return Ok(plan),
                    Err(Stop::Failed(error)) => return Err(Stop::Failed(error)),
                    result => result,
                }
            }
            Err(Stop::Failed(error)) => return Err(Stop::Failed(error)),
            Err(Stop::Exhausted) => Err(Stop::Exhausted),
        };
        if self.probes >= self.budget {
            return first;
        }
        let goal = match self.check(request.target, request.target).await {
            Ok(goal) => goal,
            Err(Stop::Exhausted) if request.mode == super::Mode::Walkaround => return self.refinement_exhausted(first),
            Err(stop) => return Err(stop),
        };
        if !goal.legal {
            if request.mode == super::Mode::Walkaround {
                match self.approach_target(request, &goal).await {
                    Ok(Some(plan)) => return Ok(plan),
                    Ok(None) => {}
                    Err(Stop::Exhausted) => return self.refinement_exhausted(first),
                    Err(stop) => return Err(stop),
                }
            }
            return first.map(|mut plan| {
                // Shove can try a board-edge prefix on its overlay. Placement still
                // requires successful propagation, and a copper blocker stays blocked.
                if request.mode != super::Mode::Walkaround
                    && goal.edge_blocked
                    && plan.blocker.is_none()
                    && plan.points.len() >= 2
                    && let Outcome::Blocked { last_legal } = plan.outcome
                {
                    plan.adjusted_target = Some(last_legal);
                }
                plan.probes = self.probes;
                plan
            });
        }
        let first = match first {
            Ok(plan) => plan,
            Err(Stop::Exhausted) if request.mode == super::Mode::Walkaround => self.plan(vec![request.head], Outcome::Incomplete, None),
            Err(stop) => return Err(stop),
        };
        self.finish_target(request, first).await
    }

    /// Preserve only a usable certified prefix when optional work spends the remaining budget.
    fn refinement_exhausted(&self, first: Result<Plan, Stop>) -> Result<Plan, Stop> {
        let mut first = first?;
        if first.points.len() < 2 {
            return Err(Stop::Exhausted);
        }
        first.probes = self.probes;
        Ok(first)
    }

    /// Refine an exact legal goal without discarding a certified fallback on a local
    /// search limit. All attempts share the captured intent and global probe budget.
    async fn finish_target(&mut self, request: &Request, first: Plan) -> Result<Plan, Stop> {
        let mut fallback = match self.reverse_target(request, first.clone()).await {
            Ok(plan) if plan.outcome == Outcome::Reached => return Ok(plan),
            Ok(plan) => plan,
            Err(Stop::Exhausted) if request.mode == super::Mode::Walkaround && self.probes < self.budget => first,
            Err(Stop::Exhausted) if request.mode == super::Mode::Walkaround => return self.refinement_exhausted(Ok(first)),
            Err(stop) => return Err(stop),
        };
        if request.mode == super::Mode::Walkaround {
            match self.portal_target(request).await {
                Ok(Some(plan)) => return Ok(plan),
                Ok(None) => {}
                Err(Stop::Exhausted) => return self.refinement_exhausted(Ok(fallback)),
                Err(stop) => return Err(stop),
            }
        }
        fallback.probes = self.probes;
        Ok(fallback)
    }

    /// Approach an already-legal goal from its other end, retaining the original contact
    /// authority and only adopting a completely reached, exact-confirmed reverse path.
    async fn reverse_target(&mut self, request: &Request, mut first: Plan) -> Result<Plan, Stop> {
        let mut reverse_request = request.clone();
        reverse_request.head = request.target;
        reverse_request.target = request.head;
        reverse_request.origin = Some(request.origin.unwrap_or((request.head, request.layer)));
        reverse_request.flipped = !request.flipped;
        reverse_request.previous.reverse();
        let mut reverse = Self::new(self.query, &reverse_request, self.budget, self.progress.clone()).map_err(Stop::Failed)?;
        reverse.fixed_min_width_nm = self.fixed_min_width_nm;
        let result = reverse.run(&reverse_request).await;
        self.probes = reverse.probes();
        match result {
            Ok(mut plan) if plan.outcome == Outcome::Reached => {
                plan.points.reverse();
                Ok(self.plan(plan.points, Outcome::Reached, None))
            }
            Ok(_) => {
                first.probes = self.probes;
                Ok(first)
            }
            Err(stop) => Err(stop),
        }
    }

    /// Assemble a result, naming the blocking copper by its query address. Only a blocked
    /// outcome carries a blocker, and only one that names a board object: a planner-added
    /// fragment (the incoming route pushing displaced copper) is never reported by its
    /// synthetic overlay name, so the caller supplies its own attribution instead.
    fn plan(&self, points: Vec<Point>, outcome: Outcome, blocker: Option<usize>) -> Plan {
        let blocker = blocker
            .filter(|_| matches!(outcome, Outcome::Blocked { .. }))
            .filter(|i| self.query.names_board_object(*i))
            .and_then(|i| self.query.get(i))
            .map(|o| o.name.clone());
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
            blocker,
            collisions: Default::default(),
            probes: self.probes,
        }
    }

    /// The first obstruction in `blockers` that names a board object. Planner-added overlay
    /// fragments are skipped so a later stationary obstacle in the same leg is reported;
    /// `None` when every obstruction is planner-added copper.
    fn named_blocker(&self, blockers: &[(usize, i64)]) -> Option<usize> {
        blockers.iter().map(|b| b.0).find(|&index| self.query.names_board_object(index))
    }

    /// The first board object that made any of this walker's probes illegal and that
    /// `accept` admits, by query address; `None` when no recorded object qualifies, for
    /// example when only the board outline, a keepout or planner-added copper stopped it.
    /// Shove uses this to name the stationary obstacle behind a failed displacement even
    /// when the reported prefix ended at other copper.
    pub(super) fn first_met(&self, accept: impl Fn(usize) -> bool) -> Option<String> {
        self.met.iter().copied().find(|&index| accept(index)).and_then(|index| self.query.get(index)).map(|object| object.name.clone())
    }

    /// Certify an incoming shove candidate against the same geometry and membership as
    /// walkaround. A guide gains no authority if any leg clips a fixed object or edge.
    pub(super) async fn certify_candidate(&mut self, points: &[Point]) -> Result<Option<Plan>, Stop> {
        Ok(self.continues(points).await?.then(|| self.plan(points.to_vec(), Outcome::Reached, None)))
    }

    /// Whether the previous result still applies unchanged: same ends, posture legs only, and
    /// every leg still legal. Reusing it keeps a stationary pointer's route from oscillating.
    async fn continues(&mut self, previous: &[Point]) -> Result<bool, Stop> {
        if previous.len() < 2
            || previous.len() > MAX_PATH_POINTS
            || previous.first() != Some(&self.head)
            || previous.last() != Some(&self.target)
            || !previous.windows(2).all(|leg| self.posture.allows(leg[0], leg[1]))
        {
            return Ok(false);
        }
        Ok(self.confirm(previous.to_vec()).await?.points == previous)
    }

    /// Spend one probe of the budget and publish the count.
    ///
    /// # Errors
    ///
    /// [`Stop::Exhausted`] when the budget is already spent.
    fn charge_probe(&mut self) -> Result<(), Stop> {
        if self.probes >= self.budget {
            return Err(Stop::Exhausted);
        }
        self.probes += 1;
        self.progress.store(self.probes, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    /// For each fixed piece, the nets of the connected part of the gesture it belongs to. Pieces
    /// join when they share an end point on a common layer (a via spans every copper layer),
    /// and the part holding the pickup also carries the route's nets. Each part collects the
    /// nets of the copper its pieces touch, ignoring mechanical openings, net-tie bridges and
    /// copper for which `may_move` holds.
    ///
    /// # Errors
    ///
    /// [`Stop::Exhausted`] when the budget is spent; [`Stop::Failed`] when the query fails.
    async fn gesture_parts(
        &mut self,
        request: &Request,
        copper: &[Uuid],
        may_move: &(dyn Fn(usize) -> bool + Sync),
    ) -> Result<Vec<BTreeSet<usize>>, Stop> {
        let count = request.fixed.len();
        // Node `count` stands for the pickup at the origin.
        let mut parent: Vec<usize> = (0..=count).collect();
        let root = |parent: &mut Vec<usize>, mut node: usize| {
            while parent[node] != node {
                parent[node] = parent[parent[node]];
                node = parent[node];
            }
            node
        };
        let (origin, origin_layer, _) = super::shove::pickup_geometry(request);
        // Ends by point: (node, layer), where a via's `None` reaches every layer.
        let mut ends: BTreeMap<(i64, i64), Vec<PieceEnd>> = BTreeMap::new();
        ends.entry((origin.x_nm, origin.y_nm)).or_default().push((count, Some(origin_layer)));
        let mut touched = Vec::with_capacity(count);
        for (index, piece) in request.fixed.iter().enumerate() {
            super::search::yield_unit().await;
            self.charge_probe()?;
            let (contour, layers) = match *piece {
                super::FixedCopper::Segment { start, end, layer, width_nm } => {
                    for point in [start, end] {
                        ends.entry((point.x_nm, point.y_nm)).or_default().push((index, Some(layer)));
                    }
                    match Contour::segment(start, end, width_nm) {
                        Ok(contour) => (contour, vec![layer]),
                        Err(_) => {
                            touched.push(BTreeSet::new());
                            continue;
                        }
                    }
                }
                super::FixedCopper::Via { at, diameter_nm } => {
                    ends.entry((at.x_nm, at.y_nm)).or_default().push((index, None));
                    (Contour::capsule(at, at, diameter_nm as f64 / 2.), copper.to_vec())
                }
            };
            let mut batch = RouteBatch::default();
            let results = self.query.probe_membership_batched_without(&contour, &layers, &[], may_move, &mut batch).await.map_err(Stop::Failed)?;
            let mut nets = BTreeSet::new();
            for decision in results.decisions.iter().filter(|decision| decision.touches) {
                batch.visit().await;
                let object = &self.query[decision.second];
                if !object.mechanical && !self.query.is_tie_bridge(decision.second) {
                    nets.extend(object.intended_nets.iter().copied());
                }
            }
            touched.push(nets);
        }
        // At each point, ends on one layer join that layer's first end, vias join the first
        // via, and that via joins every layer's representative: linear in the ends.
        for at_point in ends.values() {
            let mut via = None;
            let mut by_layer: BTreeMap<Uuid, usize> = BTreeMap::new();
            for &(node, layer) in at_point {
                let representative = match layer {
                    None => *via.get_or_insert(node),
                    Some(layer) => *by_layer.entry(layer).or_insert(node),
                };
                let (a, b) = (root(&mut parent, node), root(&mut parent, representative));
                parent[a] = b;
            }
            if let Some(via) = via {
                for &representative in by_layer.values() {
                    let (a, b) = (root(&mut parent, representative), root(&mut parent, via));
                    parent[a] = b;
                }
            }
        }
        let mut nets_of: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
        let pickup = root(&mut parent, count);
        nets_of.entry(pickup).or_default().extend(self.route_nets.iter().copied());
        for (index, nets) in touched.iter().enumerate() {
            let part = root(&mut parent, index);
            nets_of.entry(part).or_default().extend(nets.iter().copied());
        }
        Ok((0..count).map(|index| nets_of.get(&root(&mut parent, index)).cloned().unwrap_or_default()).collect())
    }

    /// A head-only blocked plan when one of the gesture's fixed vias breaks clearance, crosses
    /// the board edge clearance or would join distinct nets, naming the first copper it meets as
    /// the start blocker; `None` when every fixed via is legal. Each via is probed on every
    /// copper layer, so front-only copper near a via counts even while the route continues on
    /// the back. Copper the via touches without joining distinct nets is a contact, not an
    /// obstacle, and copper on the route's or those contacts' nets, or in the pickup's own
    /// islands (even without a net), needs no clearance. A net-tie bridge is judged as for any
    /// leg: a contact it does not approve blocks. The via replaces no copper, so unlike a leg
    /// probe it keeps the pickup contact: a via on a tie's member pad thereby proves that pad's
    /// net and may touch the bridge, while a via touching only the bridge stays refused.
    /// Copper for which `may_move` holds is left out of the probe entirely, so it adds no net to
    /// the via; the caller's solver may displace it and validates the final placement itself.
    /// A via's own nets are those of its connected part of the gesture, whatever the order of
    /// the pieces: segments sharing an end on one layer, a via and the segment ends at its
    /// centre, and the pickup at the origin are joined, and each part collects the nets of the
    /// copper its pieces touch. Pieces that share no end stay apart, so a disconnected piece
    /// lends no net. Every piece costs one probe and yields as a leg probe does.
    ///
    /// # Errors
    ///
    /// [`Stop::Exhausted`] when the budget is spent; [`Stop::Failed`] when the query fails.
    pub(super) async fn fixed_via_blocked(&mut self, request: &Request, may_move: &(dyn Fn(usize) -> bool + Sync)) -> Result<Option<Plan>, Stop> {
        let copper: Vec<Uuid> = {
            let view = self.query.authority().view().ok_or_else(|| Stop::Failed(CommandError::Unavailable("Board unavailable.".into())))?;
            view.layers().into_iter().filter(|layer| layer.purpose == crate::board::setup::LayerPurpose::Copper).map(|layer| layer.id).collect()
        };
        let parts = self.gesture_parts(request, &copper, may_move).await?;
        for (index, piece) in request.fixed.iter().enumerate() {
            let super::FixedCopper::Via { at, diameter_nm } = *piece else { continue };
            super::search::yield_unit().await;
            self.charge_probe()?;
            let contour = Contour::capsule(at, at, diameter_nm as f64 / 2.);
            let mut batch = RouteBatch::default();
            let gesture = &parts[index];
            let nets: Vec<usize> = gesture.iter().copied().collect();
            let results = self.query.probe_membership_batched_without(&contour, &copper, &nets, may_move, &mut batch).await.map_err(Stop::Failed)?;
            let objects = self.query;
            // The nets the via joins: the gesture's so far and those of copper it touches.
            let mut own = gesture.clone();
            for decision in results.decisions.iter().filter(|decision| decision.touches && !decision.conflicting_nets) {
                own.extend(objects[decision.second].intended_nets.iter().copied());
            }
            let mut blockers = Vec::new();
            for decision in &results.decisions {
                batch.visit().await;
                let object = &objects[decision.second];
                let shares_net = !object.intended_nets.is_empty() && object.intended_nets.iter().all(|net| own.contains(net));
                let violation = if objects.is_tie_bridge(decision.second) {
                    // As for any leg: an unapproved net-tie bridge contact blocks in every mode.
                    decision.clearance_violation || decision.conflicting_nets
                } else {
                    decision.conflicting_nets
                        || (object.mechanical && decision.clearance_violation)
                        || (!object.mechanical
                            && !decision.touches
                            && !shares_net
                            && !self.own_islands.contains(&object.island)
                            && decision.gap_nm < decision.clearance_nm as f64)
                };
                if violation {
                    blockers.push((decision.second, decision.clearance_nm));
                }
            }
            let baseline = self.query.authority().rules().values;
            let rules = results.probe_rules.as_ref().map_or(baseline, |rules| rules.hard_values(baseline));
            if blockers.is_empty() && self.outline.allows_copper(&contour, rules.edge_clearance_nm) {
                continue;
            }
            let blocker = self.named_blocker(&blockers);
            let mut plan = self.plan(vec![self.head], Outcome::Blocked { last_legal: self.head }, blocker);
            plan.start_blocked = true;
            plan.start_blocker = blocker.and_then(|index| self.query.get(index)).map(|object| object.name.clone());
            return Ok(Some(plan));
        }
        Ok(None)
    }

    /// Exactly check the leg `a`–`b` against captured copper and the board outline, charging
    /// one probe unless the same leg was already confirmed. Contact with the head's islands is
    /// exempt unless it joins distinct nets; copper of the route's own single net never becomes
    /// a hull, though it still makes a leg illegal when a short widens the leg's membership.
    async fn check(&mut self, a: Point, b: Point) -> Result<Leg, Stop> {
        self.check_with_baseline(a, b, None).await
    }

    /// A local slide can retain an existing tight gap within its own island.
    /// Such a check depends on the original leg and cannot certify cached geometry alone.
    async fn check_with_baseline(&mut self, a: Point, b: Point, original: Option<&Contour>) -> Result<Leg, Stop> {
        let key = (a.x_nm, a.y_nm, b.x_nm, b.y_nm);
        if self.clear.contains(&key) {
            return Ok(Leg { legal: true, edge_blocked: false, blockers: Vec::new() });
        }
        super::search::yield_unit().await;
        if self.probes >= self.budget {
            return Err(Stop::Exhausted);
        }
        self.probes += 1;
        self.progress.store(self.probes, std::sync::atomic::Ordering::Relaxed);
        let contour = Contour::capsule(a, b, self.half);
        let mut batch = RouteBatch::default();
        let (nets, excluded) = self.path_membership.as_deref().map_or((self.route_nets.as_slice(), self.intended_from), |nets| (nets, None));
        let results = self.query.probe_membership_batched(&contour, &self.layers, nets, excluded, &mut batch).await.map_err(Stop::Failed)?;
        let objects = self.query;
        let mut legal = self.displacement_side.is_none_or(|(start, end, side)| {
            [a, b].iter().all(|p| {
                side * ((end.x_nm as i128 - start.x_nm as i128) * (p.y_nm as i128 - start.y_nm as i128)
                    - (end.y_nm as i128 - start.y_nm as i128) * (p.x_nm as i128 - start.x_nm as i128))
                    >= 0
            })
        });
        let mut blockers = Vec::new();
        for decision in results.decisions {
            batch.visit().await;
            let object = &objects[decision.second];
            if objects.is_tie_bridge(decision.second) {
                if decision.clearance_violation || decision.conflicting_nets {
                    legal = false;
                    blockers.push((decision.second, decision.clearance_nm));
                }
                continue;
            }
            // Only the starting contact's resolved net grants a clearance exemption. A probe combines
            // contacted nets for short/class checks; that union cannot assign this route a
            // foreign net merely by crossing it, including during previous-path confirmation.
            let same_net = self.displacement_contacts.is_none() && self.route_nets.len() == 1 && object.intended_nets == self.route_nets;
            let clearance_violation =
                if object.mechanical { decision.clearance_violation } else { !same_net && decision.gap_nm < decision.clearance_nm as f64 };
            if !clearance_violation && !decision.conflicting_nets {
                continue;
            }
            let permitted_contact = self
                .displacement_contacts
                .as_ref()
                .map_or_else(|| self.own_islands.contains(&object.island), |contacts| contacts.contains(&object.name));
            if !object.mechanical && !decision.conflicting_nets && permitted_contact {
                continue;
            }
            if !object.mechanical
                && self.own_islands.contains(&object.island)
                && !decision.touches
                && original.is_some_and(|original| super::shove::retains_gap(original, &contour, &object.contour))
            {
                continue;
            }
            legal = false;
            if !same_net || self.highlight {
                blockers.push((decision.second, decision.clearance_nm));
            }
        }
        let baseline = self.query.authority().rules().values;
        let rules = results.probe_rules.as_ref().map_or(baseline, |rules| rules.hard_values(baseline));
        if self.half * 2. < rules.min_track_width_nm as f64 || self.fixed_min_width_nm.is_some_and(|width| width < rules.min_track_width_nm) {
            legal = false;
        }
        let edge_blocked = !self.outline.allows_copper(&contour, rules.edge_clearance_nm);
        use crate::board::footprint_rule_area::Restriction;
        let rule_blocked =
            self.query.authority().restricted_area(&contour, &self.layers, Restriction::Tracks, &self.route_nets).map_err(Stop::Failed)?.is_some();
        legal &= !edge_blocked && !rule_blocked;
        if legal && original.is_none() {
            self.clear.insert(key);
        }
        if !legal {
            for &(index, _) in &blockers {
                if self.met.len() < MAX_MET && self.query.names_board_object(index) && !self.met.contains(&index) {
                    self.met.push(index);
                }
            }
        }
        Ok(Leg { legal, edge_blocked, blockers })
    }

    /// The farthest lattice point of the leg `a`–`b` reached legally, by bisection. Each kept
    /// point was confirmed; `a` is returned when no step, or less than [`MIN_REACH_NM`], is legal.
    async fn reach(&mut self, a: Point, b: Point) -> Result<Point, Stop> {
        let (steps, _) = lattice(a, b);
        let (mut lo, mut hi) = (0, steps);
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if self.check(a, along(a, b, mid, steps)).await?.legal {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        Ok(if lo < MIN_REACH_NM { a } else { along(a, b, lo, steps) })
    }

    /// The hull of source copper `index` for this route, grown by its pair requirement.
    fn hull(&self, index: usize, clearance_nm: i64) -> Option<Hull> {
        let object = self.query.get(index)?;
        let mut hull =
            Hull::grown(&object.contour.routing_hull_vertices(), object.contour.radius + self.half + clearance_nm as f64 + MARGIN_NM, self.posture)?;
        if self.displacement_side.is_some()
            && let Some(group) = self.query.guide_group(index)
        {
            for sibling in group.filter(|i| *i != index) {
                let other = &self.query[sibling];
                if other.layers.iter().any(|l| self.layers.contains(l))
                    && let Some(grown) = Hull::grown(
                        &other.contour.routing_hull_vertices(),
                        other.contour.radius + self.half + clearance_nm as f64 + MARGIN_NM,
                        self.posture,
                    )
                {
                    hull.merge(&grown);
                }
            }
        }
        Some(hull)
    }

    /// Walk from `from` toward `to`, going round blocking hulls, then shorten and re-confirm.
    /// Each obstacle is gone round on the preferred side first. Should the walk then block,
    /// it resumes from the most recent obstacle's other side, at most [`MAX_RETRIES`] times;
    /// when every try blocks, the first try's legal prefix is reported up to its nearest point to
    /// `to`, with the obstacle it was going round or toward there. Either way [`Self::unfold`]
    /// then drops loops and retraced legs and cuts hairpin corners.
    async fn walk(&mut self, from: Point, to: Point, flipped: bool) -> Result<Walked, Stop> {
        let mut points = vec![from];
        let (mut cur, mut flip, mut reached, mut blocker) = (from, flipped, false, None);
        let (mut blocks, mut retries) = (0, 0);
        let mut branches: Vec<Branch> = Vec::new();
        // Where each block of the first try began, as an index into its points, and the blocker.
        let mut stops: Vec<(usize, Option<usize>)> = Vec::new();
        let mut first_try: Option<Vec<Point>> = None;
        loop {
            let ended = if blocks >= MAX_BLOCKS {
                return Err(Stop::Exhausted);
            } else {
                blocks += 1;
                let legs = elbow(cur, to, self.posture, flip);
                if legs.len() < 2 {
                    reached = true;
                    break;
                }
                let mut failing = None;
                for (i, leg) in legs.windows(2).enumerate() {
                    let verdict = self.check(leg[0], leg[1]).await?;
                    if !verdict.legal {
                        failing = Some((i, verdict.blockers));
                        break;
                    }
                }
                let Some((leg, blockers)) = failing else {
                    points.extend(legs.iter().skip(1));
                    reached = true;
                    break;
                };
                blocker = self.named_blocker(&blockers).or(blocker);
                let (a, b) = (legs[leg], legs[leg + 1]);
                // The blocking hull the leg enters first; ties keep the lower source index.
                let first = blockers
                    .iter()
                    .filter_map(|&(index, clearance)| {
                        let hull = self.hull(index, clearance)?;
                        let (t, _, _) = hull.inside(a, b)?;
                        Some((t, index, hull))
                    })
                    .min_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)));
                if first_try.is_none() {
                    let ahead = first.as_ref().map(|(_, index, _)| *index).filter(|&index| self.query.names_board_object(index));
                    stops.push((points.len() - 1, ahead.or(blocker)));
                }
                let mut detours = Vec::new();
                if let Some((_, index, hull)) = first {
                    for ccw in [true, false] {
                        if let Some(detour) = self.detour(&legs, hull.clone(), index, to, ccw, flip).await? {
                            detours.push(detour);
                        }
                    }
                }
                let mut ordered = self.order(detours).into_iter().map(|detour| {
                    let mut round = legs[1..=detour.leg].to_vec();
                    round.push(detour.entry);
                    round.extend(detour.path.iter().copied());
                    (round, detour.flip)
                });
                match ordered.next() {
                    Some((round, exit)) => {
                        if let Some((other, other_flip)) = ordered.next() {
                            branches.push(Branch { points: points.clone(), round: other, flip: other_flip, blocks });
                        }
                        points.extend(round);
                        cur = points.last().copied().unwrap_or(cur);
                        flip = exit;
                        false
                    }
                    None => {
                        // A wall (the board edge), a short or copper with no way round: go as
                        // far as is legal.
                        points.extend(legs[1..=leg].iter().copied());
                        points.push(self.reach(a, b).await?);
                        true
                    }
                }
            };
            if !ended {
                continue;
            }
            if first_try.is_none() {
                first_try = Some(points.clone());
            }
            if !branches.is_empty() && retries >= MAX_RETRIES {
                return Err(Stop::Exhausted);
            }
            let Some(branch) = branches.pop() else { break };
            retries += 1;
            points = branch.points;
            points.extend(branch.round);
            cur = points.last().copied().unwrap_or(cur);
            flip = branch.flip;
            blocks = branch.blocks;
        }
        let points = if reached {
            let short = self.shortcut(&simplify(&points), flipped).await?;
            self.unfold(&short).await?
        } else {
            let walked = first_try.unwrap_or(points);
            let unfolded = self.unfold(&unfold::nearest_prefix(&walked, to).0).await?;
            // A cut can pass nearer to the target than the walk did, so the end is taken again and
            // the obstacle looked up where the walk came nearest to that end.
            let path = unfold::nearest_prefix(&unfolded, to).0;
            let last = path.last().map_or(0, |&end| unfold::nearest_prefix(&walked, end).1);
            blocker = stops.iter().rev().find(|(start, _)| *start <= last).and_then(|stop| stop.1);
            path
        };
        let mut confirmed = self.confirm(points).await?;
        confirmed.reached &= reached && confirmed.points.last() == Some(&to);
        if !confirmed.reached && confirmed.blocker.is_none() {
            confirmed.blocker = blocker;
        }
        Ok(confirmed)
    }

    /// Revalidate a complete connected path, including earlier legs, with the union of every
    /// physical contact's net membership. Only head-contact islands are exempt from clearance;
    /// crossing another island does not authorize joining it. If a leg fails, shorten to its legal prefix
    /// and recompute membership: discarded contacts must not authorize that prefix. Speculative
    /// search/reuse checks never retain this context or its cached clear legs.
    async fn confirm(&mut self, points: Vec<Point>) -> Result<Walked, Stop> {
        let result = self.confirm_path(points).await;
        self.path_membership = None;
        self.clear.clear();
        result
    }

    /// Trim failing legs until the entire prefix is legal under its own complete membership.
    /// Each pass discards a segment or shortens its last leg; the explicit bound also covers
    /// pathological changes in net-class rules while contacts disappear.
    async fn confirm_path(&mut self, mut points: Vec<Point>) -> Result<Walked, Stop> {
        let mut reached = true;
        let mut blocker = None;
        for _ in 0..MAX_PATH_POINTS * 2 {
            if points.len() > MAX_PATH_POINTS {
                return Err(Stop::Exhausted);
            }
            let mut contacts = BTreeSet::new();
            for leg in points.windows(2) {
                super::search::yield_unit().await;
                let contour = Contour::capsule(leg[0], leg[1], self.half);
                for index in self.query.candidates(&contour, &self.layers).map_err(Stop::Failed)? {
                    if self.query[index].contour.gap(&contour) <= 0. {
                        contacts.insert(index);
                    }
                }
            }
            let objects = self.query;
            let nets = self
                .route_nets
                .iter()
                .copied()
                .chain(contacts.iter().flat_map(|i| objects[*i].intended_nets.iter().copied()))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            self.path_membership = Some(nets);
            self.clear.clear();
            let mut trimmed = None;
            for (index, leg) in points.windows(2).enumerate() {
                let verdict = self.check(leg[0], leg[1]).await?;
                if !verdict.legal {
                    blocker = self.named_blocker(&verdict.blockers).or(blocker);
                    let last = self.reach(leg[0], leg[1]).await?;
                    trimmed = Some((index, last));
                    break;
                }
            }
            let Some((index, last)) = trimmed else {
                return Ok(Walked { points, reached, blocker });
            };
            reached = false;
            points.truncate(index + 1);
            if points.last() != Some(&last) {
                points.push(last);
            }
            points = simplify(&points);
        }
        Err(Stop::Exhausted)
    }

    /// Order the detours to try: the one on the previous result's side first unless the other
    /// is markedly shorter; otherwise the shorter, counter-clockwise first on equal cost.
    fn order(&self, mut detours: Vec<Detour>) -> Vec<Detour> {
        let shortest = detours.iter().map(|d| d.cost).fold(f64::INFINITY, f64::min);
        let preferred = self.prefer_side.and_then(|side| {
            detours.iter().position(|d| {
                let mut path = vec![d.entry];
                path.extend(d.path.iter().copied());
                self.side(&path) == Some(side) && d.cost <= shortest * (1. + HYSTERESIS)
            })
        });
        if let Some(index) = preferred.or_else(|| detours.iter().position(|d| d.cost <= shortest)) {
            let chosen = detours.remove(index);
            detours.insert(0, chosen);
        }
        detours
    }

    /// The side of the head-to-target line a path runs on, by its summed signed offsets.
    fn side(&self, points: &[Point]) -> Option<i8> {
        let (dx, dy) = (i128::from(self.target.x_nm - self.head.x_nm), i128::from(self.target.y_nm - self.head.y_nm));
        let sum: i128 = points.iter().map(|p| dx * i128::from(p.y_nm - self.head.y_nm) - dy * i128::from(p.x_nm - self.head.x_nm)).sum();
        (sum != 0).then(|| sum.signum() as i8)
    }

    /// Follow `hull` round from where `legs` enter it until an elbow to `to` leaves it, merging
    /// copper met on the way. `None` when this sense meets a wall or has no exit; exhausted merge bounds propagate.
    async fn detour(&mut self, legs: &[Point], mut hull: Hull, first: usize, to: Point, ccw: bool, flip: bool) -> Result<Option<Detour>, Stop> {
        let mut members = vec![first];
        let mut excluded = false;
        'merge: for _ in 0..=MAX_MERGES {
            let Some((leg, entry)) = entry(legs, &mut hull) else { return Ok(None) };
            if leg == 0 && legs.first() == Some(&entry) {
                // The head lies inside a hull corner's rounding while clear of the exact copper:
                // pull the hull back to it once.
                if excluded {
                    return Ok(None);
                }
                excluded = true;
                hull.exclude(entry);
                continue 'merge;
            }
            let mut path = Vec::new();
            let mut c = entry;
            let corners = hull.corners_from(entry, ccw);
            for v in corners.iter().copied().chain(std::iter::once(entry)) {
                if let Some(exit) = [flip, !flip].into_iter().find(|f| !hull.crossed_by(&elbow(c, to, self.posture, *f))) {
                    let mut walked = legs[..=leg].to_vec();
                    walked.push(entry);
                    walked.extend(path.iter().copied());
                    walked.extend(elbow(c, to, self.posture, exit).into_iter().skip(1));
                    return Ok(Some(Detour { leg, entry, path, flip: exit, cost: length(&walked) }));
                }
                if c == v {
                    continue;
                }
                let verdict = self.check(c, v).await?;
                if !verdict.legal {
                    let met = verdict.blockers.into_iter().find(|(index, _)| !members.contains(index));
                    if let Some((index, clearance)) = met
                        && let Some(grown) = self.hull(index, clearance)
                    {
                        hull.merge(&grown);
                        members.push(index);
                        continue 'merge;
                    }
                    return Ok(None);
                }
                path.push(v);
                c = v;
            }
            return Ok(None);
        }
        Err(Stop::Exhausted)
    }

    /// Replace runs of corners with elbows where those are legal. Ends never move.
    async fn shortcut(&mut self, points: &[Point], flip: bool) -> Result<Vec<Point>, Stop> {
        let n = points.len();
        if n < 3 {
            return Ok(points.to_vec());
        }
        let mut out = vec![points[0]];
        let mut i = 0;
        while i + 1 < n {
            let mut next = i + 1;
            let mut via = None;
            'search: for j in (i + 2..=(i + SHORTCUT_SPAN).min(n - 1)).rev() {
                for f in [flip, !flip] {
                    let legs = elbow(points[i], points[j], self.posture, f);
                    if legs.len() >= 2 && self.legal(&legs).await? {
                        via = Some(legs);
                        next = j;
                        break 'search;
                    }
                }
            }
            match via {
                Some(legs) => out.extend(legs.into_iter().skip(1)),
                None => out.push(points[next]),
            }
            i = next;
        }
        Ok(simplify(&out))
    }

    /// Whether every leg of the polyline is legal, stopping at the first that is not.
    async fn legal(&mut self, points: &[Point]) -> Result<bool, Stop> {
        for leg in points.windows(2) {
            if !self.check(leg[0], leg[1]).await?.legal {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// Where the polyline first enters `hull`: the leg and a whole-nanometre point on its lattice.
/// A diagonal leg meeting a perpendicular diagonal edge between lattice points widens that
/// edge by one unit so the entry is exact; otherwise the entry stays just outside.
fn entry(legs: &[Point], hull: &mut Hull) -> Option<(usize, Point)> {
    for attempt in 0..2 {
        let (i, a, b, through) =
            legs.windows(2).enumerate().find_map(|(i, leg)| hull.inside(leg[0], leg[1]).map(|(_, _, through)| (i, leg[0], leg[1], through)))?;
        let (steps, unit) = lattice(a, b);
        let Some(k) = through else { return Some((i, a)) };
        match hull.boundary_step(k, a, unit) {
            Some(m) if (0..=steps).contains(&m) => return Some((i, along(a, b, m, steps))),
            _ if attempt == 0 => hull.widen(k),
            _ => {
                let (t, _, _) = hull.inside(a, b)?;
                let m = ((t * steps as f64).floor() as i64).clamp(0, steps);
                return Some((i, along(a, b, m, steps)));
            }
        }
    }
    None
}

/// Total centre-line length in nanometres.
fn length(points: &[Point]) -> f64 {
    points.windows(2).map(|leg| ((leg[1].x_nm - leg[0].x_nm) as f64).hypot((leg[1].y_nm - leg[0].y_nm) as f64)).sum()
}

/// Drop repeated points and corners between collinear legs. Every dropped corner lies on legs
/// already kept, so the remaining legs cover only copper that was checked.
pub(super) fn simplify(points: &[Point]) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(points.len());
    for &p in points {
        if out.last() == Some(&p) {
            continue;
        }
        if out.len() >= 2 && continues_straight(out[out.len() - 2], out[out.len() - 1], p) {
            out.pop();
        }
        out.push(p);
    }
    out
}

/// Fixed copper physically connected to `(head, layer)` at `width_nm`, including segments joined
/// on the same layer or across through-hole vias and any fixed vias touching joined copper (at
/// vertices or along segment interiors).
pub(super) fn joined_fixed_prefix(fixed: &[super::FixedCopper], head: Point, layer: Uuid, width_nm: i64) -> Vec<super::FixedCopper> {
    if fixed.is_empty() {
        return Vec::new();
    }
    let items: Vec<_> = fixed
        .iter()
        .map(|piece| {
            let (contour, piece_layer) = match *piece {
                super::FixedCopper::Segment { start, end, layer, width_nm } => (Contour::capsule(start, end, width_nm as f64 / 2.), Some(layer)),
                super::FixedCopper::Via { at, diameter_nm } => (Contour::capsule(at, at, diameter_nm as f64 / 2.), None),
            };
            let bounds = contour.bounds();
            (contour, bounds, piece_layer)
        })
        .collect();
    let overlaps = |a: [f64; 4], b: [f64; 4]| a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3];
    let touches = |(a, a_bounds, a_layer): &(Contour, [f64; 4], Option<Uuid>), (b, b_bounds, b_layer): &(Contour, [f64; 4], Option<Uuid>)| {
        (a_layer.is_none() || b_layer.is_none() || a_layer == b_layer) && overlaps(*a_bounds, *b_bounds) && a.touches(b)
    };
    let head_contour = Contour::capsule(head, head, width_nm as f64 / 2.);
    let head_bounds = head_contour.bounds();
    let seed = (head_contour, head_bounds, Some(layer));
    let mut visited = vec![false; fixed.len()];
    let mut remaining: Vec<usize> = (0..fixed.len()).collect();
    let mut frontier = vec![None];
    while let Some(current) = frontier.pop() {
        let source = current.map_or(&seed, |index| &items[index]);
        let mut i = 0;
        while i < remaining.len() {
            let index = remaining[i];
            if touches(source, &items[index]) {
                visited[index] = true;
                frontier.push(Some(index));
                remaining.swap_remove(i);
            } else {
                i += 1;
            }
        }
    }
    fixed.iter().zip(visited).filter(|&(_, joined)| joined).map(|(piece, _)| piece.clone()).collect()
}

/// Narrowest segment in the fixed prefix physically connected to `(head, layer)` at `width_nm`.
fn fixed_prefix_min_width(fixed: &[super::FixedCopper], head: Point, layer: Uuid, width_nm: i64) -> Option<i64> {
    joined_fixed_prefix(fixed, head, layer, width_nm)
        .into_iter()
        .filter_map(|piece| match piece {
            super::FixedCopper::Segment { width_nm, .. } => Some(width_nm),
            super::FixedCopper::Via { .. } => None,
        })
        .min()
}
