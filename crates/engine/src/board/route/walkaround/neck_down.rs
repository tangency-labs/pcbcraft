//! The straight two-pad gap case. Keep the normal detour when a local exception cannot be certified.
use super::*;
use crate::board::{clearance::ObjectKind, route::NarrowedLeg, track::MIN_WIDTH_NM};

/// Optional straight-gap narrowing may spend at most one eighth of the remaining probe
/// budget (and at most 128 probes), reserving at least seven eighths for ordinary walkaround.
const MAX_PROBES: usize = 128;
const BUDGET_DIVISOR: usize = 8;

impl Walker<'_> {
    /// Isolate the part of a straight approach where the requested width hits a pair of
    /// opposing pads. Both wide ends and the exact narrow leg must pass under joint membership.
    pub(super) async fn neck_down(&mut self, request: &Request) -> Result<Option<Plan>, Stop> {
        let (from, to) = (request.head, request.target);
        let (steps, _) = lattice(from, to);
        let baseline = self.query.authority().rules().values;
        if steps < 3 || !request.posture.allows(from, to) || request.width_nm <= baseline.min_track_width_nm.max(MIN_WIDTH_NM) {
            return Ok(None);
        }
        // Worst-case probes: straight check (1), target check (1), two integer bisections
        // (ceil(log2(steps)) each), and three final leg checks (3). Only enter when this fits
        // inside the capped optional allowance so ordinary walkaround retains at least 7/8 of
        // the remaining budget after any failed attempt.
        let needed = 2 * ((steps - 1).ilog2() as usize + 1) + 5;
        let allowance = (self.budget.saturating_sub(self.probes) / BUDGET_DIVISOR).min(MAX_PROBES);
        if allowance < needed {
            return Ok(None);
        }
        let budget = self.budget;
        self.budget = budget.min(self.probes.saturating_add(allowance));
        let result = self.try_neck_down(request, from, to, steps).await;
        self.budget = budget;
        match result {
            Ok(plan) => Ok(plan),
            Err(Stop::Exhausted) => Ok(None),
            Err(stop) => Err(stop),
        }
    }

    async fn try_neck_down(&mut self, request: &Request, from: Point, to: Point, steps: i64) -> Result<Option<Plan>, Stop> {
        let wide = self.check(from, to).await?;
        let [(a, a_clearance), (b, b_clearance)] = wide.blockers.as_slice() else { return Ok(None) };
        let (Some(a), Some(b)) = (self.query.get(*a), self.query.get(*b)) else { return Ok(None) };
        let side = |p: Point| {
            (i128::from(to.x_nm) - i128::from(from.x_nm)) * (i128::from(p.y_nm) - i128::from(from.y_nm))
                - (i128::from(to.y_nm) - i128::from(from.y_nm)) * (i128::from(p.x_nm) - i128::from(from.x_nm))
        };
        if wide.edge_blocked || a.kind != ObjectKind::Pad || b.kind != ObjectKind::Pad || side(a.at).signum() * side(b.at).signum() >= 0 {
            return Ok(None);
        }
        if !self.check(to, to).await?.legal {
            return Ok(None);
        }
        let left = self.wide_limit(from, to, steps).await?;
        let right = self.wide_limit(to, from, steps).await?;
        if left == 0 || right == 0 || left + right >= steps {
            return Ok(None);
        }
        // Separate obstacles along the route are not one pad gap. A capsule at the middle of
        // the blocked stretch must conflict with both pads at the requested width.
        let middle = along(from, to, left + (steps - right - left) / 2, steps);
        let at_middle = Contour::capsule(middle, middle, self.half);
        if at_middle.gap(&a.contour) >= *a_clearance as f64 || at_middle.gap(&b.contour) >= *b_clearance as f64 {
            return Ok(None);
        }
        let points = vec![from, along(from, to, left, steps), along(to, from, right, steps), to];
        let wide_half = self.half;
        let result = self.certify_gap(request, points).await;
        self.half = wide_half;
        self.path_membership = None;
        self.clear.clear();
        result
    }

    /// Find the last legal lattice point of a wide prefix, given a legal start and blocked end.
    async fn wide_limit(&mut self, a: Point, b: Point, steps: i64) -> Result<i64, Stop> {
        let (mut lo, mut hi) = (0, steps);
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if self.check(a, along(a, b, mid, steps)).await?.legal {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        Ok(lo)
    }

    /// Union electrical contacts touching `contour` on `layers` into `net`, returning `false`
    /// if the copper would join more than one resolved net.
    async fn collect_contact_net(&self, contour: &Contour, layers: &[Uuid], batch: &mut RouteBatch, net: &mut Option<usize>) -> Result<bool, Stop> {
        for index in self.query.candidates_batched(contour, layers, batch).await.map_err(Stop::Failed)? {
            batch.visit().await;
            let item = &self.query[index];
            if !item.mechanical && !self.query.is_tie_bridge(index) && item.contour.gap(contour) <= 0. {
                match item.intended_nets.as_slice() {
                    [] => (),
                    [contact] if net.is_none_or(|prior| prior == *contact) => *net = Some(*contact),
                    _ => return Ok(false),
                }
            }
        }
        Ok(true)
    }

    /// Resolve the route's minimum without allowing an overwide speculative center leg to
    /// acquire a foreign net. Then re-probe every leg with the contacts its actual copper makes.
    async fn certify_gap(&mut self, request: &Request, points: Vec<Point>) -> Result<Option<Plan>, Stop> {
        let baseline = self.query.authority().rules().values;
        let mut widths = [request.width_nm, baseline.min_track_width_nm.max(MIN_WIDTH_NM), request.width_nm];
        if self.route_nets.len() > 1 {
            return Ok(None);
        }
        super::super::search::yield_unit().await;
        let mut batch = RouteBatch::default();
        let mut net = self.route_nets.first().copied();
        for piece in super::joined_fixed_prefix(&request.fixed, request.head, request.layer) {
            let (contour, single_layer);
            let layers = match piece {
                super::super::FixedCopper::Segment { start, end, layer, width_nm } => {
                    contour = Contour::capsule(start, end, width_nm as f64 / 2.);
                    single_layer = [layer];
                    &single_layer[..]
                }
                super::super::FixedCopper::Via { at, diameter_nm } => {
                    contour = Contour::capsule(at, at, diameter_nm as f64 / 2.);
                    self.query.copper_layers()
                }
            };
            if !self.collect_contact_net(&contour, layers, &mut batch, &mut net).await? {
                return Ok(None);
            }
        }
        for (leg, width) in points.windows(2).zip(widths) {
            let contour = Contour::capsule(leg[0], leg[1], width as f64 / 2.);
            if !self.collect_contact_net(&contour, &self.layers, &mut batch, &mut net).await? {
                return Ok(None);
            }
        }
        // The passes above already include every electrical contact of the joined fixed prefix
        // and the provisional legs. No second full candidate scan is needed just to resolve rules.
        let nets: Vec<_> = net.into_iter().collect();
        let rules = self.query.route_rules(&nets).map_err(Stop::Failed)?;
        if self.fixed_min_width_nm.is_some_and(|width| width < rules.min_track_width_nm) {
            return Ok(None);
        }
        widths[1] = widths[1].max(rules.min_track_width_nm);
        if widths[1] >= request.width_nm {
            return Ok(None);
        }
        self.path_membership = Some(nets.clone());
        for (leg, width) in points.windows(2).zip(widths) {
            self.clear.clear();
            self.half = width as f64 / 2.;
            if !self.check(leg[0], leg[1]).await?.legal {
                return Ok(None);
            }
        }
        let narrowed = NarrowedLeg { index: 1, width_nm: widths[1] };
        if !super::super::legal_incoming_with_width(request, &points, self.query.membership_clearance(&nets, &nets), Some(narrowed)).await {
            return Ok(None);
        }
        let mut plan = self.plan(points, Outcome::Reached, None);
        plan.narrowed = Some(narrowed);
        Ok(Some(plan))
    }
}
