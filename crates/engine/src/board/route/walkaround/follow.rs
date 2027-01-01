//! Trace-mode following over one captured board: keep each guide leg that the exact probe
//! confirms, and walk round copper the trace crosses, rejoining it at a later clear vertex.
use super::*;

/// Later guide vertices one obstruction may try to rejoin before the trace is reported blocked.
const MAX_REJOINS: usize = 4;

impl Walker<'_> {
    /// Follow `guide`, which runs from the head to the target in posture legs. A leg the exact
    /// probe accepts is kept as traced. Where a leg is obstructed, the walk goes round from the
    /// last kept point to the first later guide vertex that is clear in itself, trying at most
    /// [`MAX_REJOINS`] of them; if none is reached, the route ends where the first attempt
    /// came nearest to its vertex (or as far along the obstructed leg as is legal) and is blocked. The kept path is
    /// then confirmed with its complete membership, and a trace that returns too close to itself
    /// or to fixed gesture copper keeps its longest consistent prefix.
    pub(in crate::board::route) async fn follow(&mut self, request: &Request, guide: &[Point]) -> Result<Plan, Stop> {
        let head = self.check(self.head, self.head).await?;
        if !head.legal {
            let head_blocker = self.named_blocker(&head.blockers);
            let mut plan = self.plan(vec![self.head], Outcome::Blocked { last_legal: self.head }, head_blocker);
            plan.start_blocked = true;
            plan.start_blocker = head_blocker.and_then(|index| self.query.get(index)).map(|object| object.name.clone());
            return Ok(plan);
        }
        let mut points = vec![self.head];
        let mut next = 1;
        while next < guide.len() {
            let from = points[points.len() - 1];
            let leg = self.check(from, guide[next]).await?;
            if leg.legal {
                points.push(guide[next]);
                next += 1;
                continue;
            }
            let mut rejoined = None;
            let mut first_try: Option<Walked> = None;
            let mut tries = 0;
            for (later, &vertex) in guide.iter().enumerate().skip(next) {
                if tries == MAX_REJOINS {
                    break;
                }
                if !self.check(vertex, vertex).await?.legal {
                    continue;
                }
                tries += 1;
                let walked = self.walk(from, vertex, false).await?;
                if walked.reached && walked.points.last() == Some(&vertex) {
                    rejoined = Some((later, walked.points));
                    break;
                }
                if first_try.is_none() {
                    first_try = Some(walked);
                }
            }
            if let Some((later, walked)) = rejoined {
                points.extend(walked.into_iter().skip(1));
                next = later + 1;
                continue;
            }
            let blocker = match first_try {
                Some(walked) => {
                    points.extend(walked.points.into_iter().skip(1));
                    walked.blocker
                }
                None => {
                    let reached = self.reach(from, guide[next]).await?;
                    points.push(reached);
                    self.named_blocker(&leg.blockers)
                }
            };
            return self.settle(request, points, false, blocker).await;
        }
        self.settle(request, points, true, None).await
    }

    /// Confirm the kept path, trim it to a prefix consistent with itself and the fixed gesture
    /// copper, and report reached only when the confirmed path still ends at the target.
    async fn settle(&mut self, request: &Request, points: Vec<Point>, reached: bool, blocker: Option<usize>) -> Result<Plan, Stop> {
        let points = simplify(&points);
        if points.len() > MAX_PATH_POINTS {
            return Ok(self.plan(vec![self.head], Outcome::Incomplete, None));
        }
        let confirmed = self.confirm(points).await?;
        let mut reached = reached && confirmed.reached;
        let mut blocker = if reached { None } else { confirmed.blocker.or(blocker) };
        let mut points = confirmed.points;
        let clearance_nm = self.query.membership_clearance(&self.route_nets, &self.route_nets);
        if !super::super::legal_incoming(request, &points, clearance_nm).await {
            // Legality only shrinks as legs are added, so the longest legal prefix is bisected.
            let (mut legal, mut illegal) = (1, points.len());
            while illegal - legal > 1 {
                let middle = legal + (illegal - legal) / 2;
                if super::super::legal_incoming(request, &points[..middle], clearance_nm).await {
                    legal = middle;
                } else {
                    illegal = middle;
                }
            }
            points.truncate(legal);
            reached = false;
            blocker = None;
        }
        reached &= points.last() == Some(&self.target);
        let last = points.last().copied().unwrap_or(self.head);
        let outcome = if reached { Outcome::Reached } else { Outcome::Blocked { last_legal: last } };
        Ok(self.plan(points, outcome, blocker))
    }
}
