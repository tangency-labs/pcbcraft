//! The straight two-pad gap case. Keep the normal detour when a local exception cannot be certified.
use super::*;
use crate::board::{clearance::ObjectKind, route::NarrowedLeg, track::MIN_WIDTH_NM};

impl Walker<'_> {
    /// Isolate the part of a straight approach where the requested width hits a pair of
    /// opposing pads. Both wide ends and the exact narrow leg must pass under joint membership.
    pub(super) async fn neck_down(&mut self, request: &Request) -> Result<Option<Plan>, Stop> {
        let (from, to) = (request.head, request.target);
        let (steps, _) = lattice(from, to);
        let baseline = self.query.authority().rules().values;
        // Two integer bisections, three final checks, and bounded setup. Low-budget queries
        // go directly to ordinary walkaround rather than spending their budget on this attempt.
        let reserve = 2 * steps.max(1).ilog2() as usize + 10;
        if steps < 3
            || !request.posture.allows(from, to)
            || request.width_nm <= baseline.min_track_width_nm.max(MIN_WIDTH_NM)
            || self.budget.saturating_sub(self.probes) < reserve
        {
            return Ok(None);
        }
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
        if !self.check(from, from).await?.legal || !self.check(to, to).await?.legal {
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

    /// Resolve the route's minimum without allowing an overwide speculative center leg to
    /// acquire a foreign net. Then re-probe every leg with the contacts its actual copper makes.
    async fn certify_gap(&mut self, request: &Request, points: Vec<Point>) -> Result<Option<Plan>, Stop> {
        let baseline = self.query.authority().rules().values;
        let mut widths = [request.width_nm, baseline.min_track_width_nm.max(MIN_WIDTH_NM), request.width_nm];
        let mut nets = self.route_nets.iter().copied().collect::<BTreeSet<_>>();
        for (leg, width) in points.windows(2).zip(widths) {
            super::super::search::yield_unit().await;
            let contour = Contour::capsule(leg[0], leg[1], width as f64 / 2.);
            for index in self.query.candidates(&contour, &self.layers).map_err(Stop::Failed)? {
                let item = &self.query[index];
                if !item.mechanical && item.contour.gap(&contour) <= 0. {
                    nets.extend(item.intended_nets.iter().copied());
                }
            }
        }
        if nets.len() > 1 {
            return Ok(None);
        }
        let nets: Vec<_> = nets.into_iter().collect();
        let contour = Contour::capsule(points[1], points[2], widths[1] as f64 / 2.);
        super::super::search::yield_unit().await;
        let checked = self.query.probe_membership(&contour, &self.layers, &nets, None).map_err(Stop::Failed)?;
        let rules = checked.probe_rules.as_ref().map_or(baseline, |policy| policy.hard_values(baseline));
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
