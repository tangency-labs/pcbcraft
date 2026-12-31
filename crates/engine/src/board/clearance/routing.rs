//! Append-only route fragments over a shared, indexed obstacle projection.
use super::*;

/// Account for each visited broad-phase node, exact candidate, and decision with the
/// same quota across phases. The host can drop the private future at a yield boundary.
#[derive(Default)]
pub(in crate::board) struct RouteBatch {
    visits: usize,
}

const VISITS_PER_UNIT: usize = 32;

#[cfg(test)]
thread_local! {
    pub(in crate::board) static ROUTE_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl RouteBatch {
    /// Before doing one record's work, suspend if this unit has already spent its quota.
    pub(in crate::board) async fn visit(&mut self) {
        if self.visits == VISITS_PER_UNIT {
            self.visits = 0;
            crate::board::work::yield_unit().await;
        }
        self.visits += 1;
        #[cfg(test)]
        ROUTE_VISITS.update(|visits| visits + 1);
    }
}

/// Seal a bounded block at a time. Completed blocks are never rebuilt during a cascade.
const BLOCK_SIZE: usize = 128;

#[derive(Default)]
pub(in crate::board) struct RouteFragments {
    objects: Vec<Object>,
    /// Whether each fragment carries a source board object's identity. Planner-added
    /// copper (the incoming route itself) has a synthetic name and none.
    sourced: Vec<bool>,
    blocks: Vec<index::Index>,
    gesture_end: usize,
}
impl RouteFragments {
    /// Append one fragment under its original intent. Only each complete block is indexed;
    /// the remaining tail needs at most one small linear scan per lookup.
    pub(in crate::board) fn push(
        &mut self,
        base: &ClearanceQuery,
        contour: Contour,
        layers: Vec<Uuid>,
        source: Option<usize>,
    ) -> Result<(), CommandError> {
        base.validate_layers(&layers)?;
        let source = source.map(|i| &base.objects()[i]);
        let name = source.map_or_else(|| format!("overlay-added-{}", Uuid::from_u128(self.objects.len() as u128 + 1)), |source| source.name.clone());
        let intended_nets = source.map_or_else(Vec::new, |source| source.intended_nets.clone());
        let island = source.map_or(usize::MAX, |source| source.island);
        self.sourced.push(source.is_some());
        self.objects.push(Object {
            name,
            kind: ObjectKind::Other,
            at: contour.core[0],
            contour,
            layers,
            intended_nets,
            island,
            net: None,
            local_clearance_nm: 0,
            mechanical: false,
        });
        let len = self.objects.len();
        if len.is_multiple_of(BLOCK_SIZE) {
            self.blocks.push(index::Index::new(&self.objects[len - BLOCK_SIZE..]));
        }
        Ok(())
    }

    /// The already-fixed and proposed incoming copper share a routing guide hull.
    /// Subsequently appended displacements retain separate hulls.
    pub(in crate::board) fn finish_gesture(&mut self) {
        self.gesture_end = self.objects.len();
    }
}

/// A borrowed planning view. Base indices never move, and routing fragments follow them
/// in append order. Dropping a cascade discards only its own fragments.
#[derive(Clone, Copy)]
pub(in crate::board) struct RouteObstacles<'a> {
    base: &'a ClearanceQuery,
    fragments: Option<&'a RouteFragments>,
}
impl<'a> From<&'a ClearanceQuery> for RouteObstacles<'a> {
    /// Walkaround uses the captured board as-is, with no speculative fragments.
    fn from(base: &'a ClearanceQuery) -> Self {
        Self { base, fragments: None }
    }
}
impl<'a> RouteObstacles<'a> {
    /// Read exact base and speculative geometry through one stable index space.
    pub(in crate::board) fn new(base: &'a ClearanceQuery, fragments: &'a RouteFragments) -> Self {
        Self { base, fragments: Some(fragments) }
    }

    /// Resolve base or appended geometry without copying the source board.
    pub(in crate::board) fn get(&self, index: usize) -> Option<&'a Object> {
        let base_len = self.base.objects().len();
        if index < base_len { self.base.objects().get(index) } else { self.fragments?.objects.get(index - base_len) }
    }

    /// Whether `index` names copper a user or client can identify: any base object, or a
    /// fragment that inherited its source object's identity. Planner-added fragments without
    /// a source carry only a synthetic `overlay-added-*` name and return `false`, as do
    /// unknown indices.
    pub(in crate::board) fn names_board_object(&self, index: usize) -> bool {
        let base = self.base.objects().len();
        if index < base { true } else { self.fragments.and_then(|f| f.sourced.get(index - base)).copied().unwrap_or(false) }
    }

    /// The shared guide never changes exact probes or fragment identities.
    pub(in crate::board) fn guide_group(&self, index: usize) -> Option<std::ops::Range<usize>> {
        let base = self.base.objects().len();
        let end = self.fragments?.gesture_end;
        (end > 1 && (base..base + end).contains(&index)).then_some(base..base + end)
    }

    /// Route fragments have disposable addresses and cannot be footprint bridges.
    pub(in crate::board) fn is_tie_bridge(&self, index: usize) -> bool {
        self.base.is_tie_bridge(index)
    }

    /// Use the captured revision and rules for both base and fragment probes.
    pub(in crate::board) fn authority(&self) -> &Authority {
        self.base.authority()
    }

    /// All copper layers of the captured board, used when scanning through-vias.
    pub(in crate::board) fn copper_layers(&self) -> &'a [Uuid] {
        &self.base.copper_layers
    }

    /// Resolve the same pair requirement for original and inherited memberships.
    pub(in crate::board) fn membership_clearance(&self, left: &[usize], right: &[usize]) -> i64 {
        self.base.membership_clearance(left, right)
    }

    /// Include local pad spacing when walking around an original obstacle.
    pub(in crate::board) fn obstacle_clearance(&self, probe: &[usize], obstacle: &Object) -> i64 {
        self.base.obstacle_clearance(probe, obstacle)
    }

    /// Append only hits from the packed fragment blocks and their unfinished tail.
    /// Each group returns stable identity order, just as the original index does.
    pub(in crate::board) fn candidates(&self, contour: &Contour, layers: &[Uuid]) -> Result<Vec<usize>, CommandError> {
        let mut ids = self.base.candidates(contour, layers)?;
        if let Some(fragments) = self.fragments {
            let base = self.base.objects().len();
            let bounds = contour.bounds();
            let clearance = self.authority().clearance_nm as f64;
            for (block, tree) in fragments.blocks.iter().enumerate() {
                let start = block * BLOCK_SIZE;
                ids.extend(
                    tree.candidates(bounds, clearance, layers)
                        .into_iter()
                        .map(|i| start + i)
                        .filter(|i| share_layers(layers, &fragments.objects[*i].layers))
                        .map(|i| base + i),
                );
            }
            let start = fragments.blocks.len() * BLOCK_SIZE;
            ids.extend(fragments.objects[start..].iter().enumerate().filter_map(|(offset, object)| {
                (share_layers(layers, &object.layers) && near_bounds(bounds, object.contour.bounds(), clearance)).then_some(base + start + offset)
            }));
        }
        Ok(ids)
    }

    /// Resolve hard route dimensions after the caller has already collected electrical contacts.
    pub(in crate::board) fn route_rules(&self, nets: &[usize]) -> Result<super::super::rules::Values, CommandError> {
        let baseline = self.authority().rules().values;
        Ok(self.base.probe_policy(nets)?.map_or(baseline, |policy| policy.hard_values(baseline)))
    }

    /// Enumerate the immutable base index without a bulk search or sort. The narrow-gap
    /// attempt uses base copper only; overlay walks retain their ordinary fragment path.
    pub(in crate::board) async fn candidates_batched(
        &self,
        contour: &Contour,
        layers: &[Uuid],
        batch: &mut RouteBatch,
    ) -> Result<BTreeSet<usize>, CommandError> {
        self.base.validate_layers(layers)?;
        debug_assert!(self.fragments.is_none());
        Ok(self
            .base
            .geometry
            .index()
            .route_candidates(contour.bounds(), self.authority().clearance_nm as f64, layers, batch, self.base.objects())
            .await)
    }

    /// Base route probes use stable-order resumable lookup, gap checks and decisions. The
    /// original source is excluded before contact memberships are combined, as in `probe`.
    pub(in crate::board) async fn probe_membership_batched(
        &self,
        contour: &Contour,
        layers: &[Uuid],
        nets: &[usize],
        excluded: Option<usize>,
        batch: &mut RouteBatch,
    ) -> Result<Results, CommandError> {
        self.probe_membership_batched_without(contour, layers, nets, &|index| Some(index) == excluded, batch).await
    }

    /// As [`Self::probe_membership_batched`], leaving out every candidate for which `excluded`
    /// holds before contact memberships are combined, so excluded copper adds no nets, rules
    /// or decisions.
    pub(in crate::board) async fn probe_membership_batched_without(
        &self,
        contour: &Contour,
        layers: &[Uuid],
        nets: &[usize],
        excluded: &(dyn Fn(usize) -> bool + Sync),
        batch: &mut RouteBatch,
    ) -> Result<Results, CommandError> {
        if self.fragments.is_some() {
            let objects = self.candidates(contour, layers)?.into_iter().filter(|i| !excluded(*i)).map(|i| (i, &self[i]));
            return self.base.evaluate_probe(contour, nets, objects);
        }
        let ids = self.candidates_batched(contour, layers, batch).await?;
        let mut gaps = Vec::new();
        let mut connected = BTreeSet::new();
        for &net in nets {
            batch.visit().await;
            connected.insert(net);
        }
        for index in ids.into_iter().filter(|i| !excluded(*i)) {
            batch.visit().await;
            let item = &self[index];
            let gap = contour.gap(&item.contour);
            if gap <= 0. {
                for &net in self.base.probe_contact_nets(item) {
                    batch.visit().await;
                    connected.insert(net);
                }
            }
            gaps.push((index, gap));
        }
        let mut members = Vec::new();
        let mut probe_clearance = self.authority().rules.values.clearance_nm;
        for net in connected {
            batch.visit().await;
            members.push(net);
            probe_clearance = probe_clearance.max(self.base.membership_clearance(&[net], &[]));
        }
        let tie = &self.base.geometry.tie_clearance;
        let mut bridge_net = None;
        if self.base.geometry.has_tie_probe_source()
            && !tie.bridges.is_empty()
            && let [net] = members.as_slice()
        {
            let mut proven = false;
            let mut valid = true;
            for &(index, gap) in &gaps {
                batch.visit().await;
                if gap > 0. {
                    continue;
                }
                let item = &self[index];
                if item.mechanical || tie.bridge_members(item).is_some() {
                    continue;
                }
                if !self.base.geometry.tie_probe_unchanged(index) || !tie.proves_net(item, *net) {
                    valid = false;
                    break;
                }
                proven = true;
            }
            if valid && proven {
                bridge_net = Some(*net);
            }
        }
        let probe = ProbeContext { contour, connected: &members, bridge_net, incoming_pad: None };
        let mut decisions = Vec::new();
        for (index, gap) in gaps {
            batch.visit().await;
            let item = &self[index];
            let spacing = tie.bridge_members(item).unwrap_or(&item.intended_nets);
            let mut clearance = probe_clearance.max(item.local_clearance_nm);
            for &net in spacing {
                batch.visit().await;
                clearance = clearance.max(self.base.membership_clearance(&[], &[net]));
                if self.base.net_rules.as_ref().is_some_and(|rules| rules.has_pairs()) {
                    for &source in &members {
                        batch.visit().await;
                        clearance = clearance.max(self.base.membership_clearance(&[source], &[net]));
                    }
                }
            }
            decisions.push(self.base.probe_decision(&probe, index, item, gap, clearance));
        }
        Ok(Results { authority: self.authority().clone(), decisions, probe_rules: self.base.probe_policy(&members)? })
    }

    /// Use the same membership union and exact predicates as captured board queries; tests
    /// compare overlay and full-board results with it.
    #[cfg(test)]
    fn probe_membership(&self, contour: &Contour, layers: &[Uuid], nets: &[usize], excluded: Option<usize>) -> Result<Results, CommandError> {
        let objects = self.candidates(contour, layers)?.into_iter().filter(|i| Some(*i) != excluded).map(|i| (i, &self[i]));
        self.base.evaluate_probe(contour, nets, objects)
    }
}
impl std::ops::Index<usize> for RouteObstacles<'_> {
    type Output = Object;
    /// Resolve a candidate index returned by the same view.
    fn index(&self, index: usize) -> &Self::Output {
        let base = self.base.objects();
        if index < base.len() { &base[index] } else { &self.fragments.map_or(&[][..], |fragments| fragments.objects.as_slice())[index - base.len()] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::track::tests::{copper_layers, routed_fixture, view};

    /// Appended indexed blocks and their tail produce the same exact hits,
    /// net union and clearance decisions as a materialized projection.
    #[test]
    fn fragment_blocks_match_a_materialized_projection() {
        let session = routed_fixture();
        let layer = copper_layers(&session)[0];
        let base = session.clearance_query_with_rules(view(&session).target, &serde_json::json!({})).unwrap();
        let mut fragments = RouteFragments::default();
        let point = |x_nm, y_nm| Point { x_nm, y_nm };
        for i in 0..2 * BLOCK_SIZE + 37 {
            let x = i as i64 * 30_000;
            let contour = Contour::capsule(point(x, -20_000_000), point(x + 50_000, -19_500_000), 125_000.);
            fragments.push(&base, contour, vec![layer], (i % 2 == 0).then_some(0)).unwrap();
        }
        assert_eq!(fragments.blocks.len(), 2);
        let proposal = RouteObstacles::new(&base, &fragments);
        let first = base.objects().len();
        assert!(proposal.names_board_object(0), "base objects keep their identity");
        assert!(proposal.names_board_object(first), "a sourced fragment carries its source's name");
        assert!(!proposal.names_board_object(first + 1), "planner-added copper has only a synthetic name");
        assert!(!proposal.names_board_object(first + 2 * BLOCK_SIZE + 37), "unknown indices name nothing");
        let full = base.with_objects(base.objects().iter().chain(&fragments.objects).cloned().collect()).unwrap();
        for x in (0..=8_000_000).step_by(75_000) {
            let test = Contour::capsule(point(x, -19_850_000), point(x, -19_700_000), 125_000.);
            assert_eq!(proposal.candidates(&test, &[layer]).unwrap(), full.candidates(&test, &[layer]).unwrap());
            assert_eq!(
                proposal.probe_membership(&test, &[layer], &[], None).unwrap().decisions,
                full.probe_membership(&test, &[layer], &[], None).unwrap().decisions
            );
        }
    }
}
