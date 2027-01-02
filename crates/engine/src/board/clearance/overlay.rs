//! Small gesture-local changes over an immutable indexed board; dropping this value cancels it.
use super::*;
use std::collections::BTreeMap;

/// Stable within a captured query/overlay. Source positions expire with its authority;
/// added objects use caller-owned UUIDs and never alias source positions or saved net IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ObstacleId {
    Source(usize),
    Added(Uuid),
}

#[derive(Clone, Copy)]
struct CompletedProbe<'a> {
    ties: &'a TieClearance,
    route: &'a Object,
    routes: &'a BTreeMap<Uuid, &'a Object>,
}

/// Exact decision against an addressed obstacle. Only completed routes have island proof.
#[derive(Clone, Debug, PartialEq)]
pub struct OverlayDecision {
    pub obstacle: ObstacleId,
    pub gap_nm: f64,
    pub touches: bool,
    pub clearance_violation: bool,
    pub conflicting_nets: bool,
    /// Effective symmetric requirement for this probe/obstacle pair.
    pub clearance_nm: i64,
}

/// Overlay decisions retain source authority; callers still check current gesture ownership.
pub struct OverlayResults {
    pub authority: Authority,
    pub decisions: Vec<OverlayDecision>,
    pub probe_rules: Option<super::super::class_rules::Applied>,
    /// Deduplicated policy reports use typed overlay addresses through `rules_for`.
    pub rules: super::super::class_rules::Context,
    overlay: Arc<()>,
    generation: u64,
}

impl OverlayResults {
    /// Resolve source or added-object provenance without aliasing their separate identity spaces.
    pub fn rules_for(&self, obstacle: ObstacleId) -> Option<&super::super::class_rules::Applied> {
        self.rules.objects.get(&rule_key(obstacle)).and_then(|index| self.rules.policies.get(*index))
    }
    /// Reject changed/canceled overlays as well as changed source sessions before reuse.
    pub fn is_current(&self, overlay: &Overlay<'_>, session: &Session) -> bool {
        self.authority.is_current(session) && Arc::ptr_eq(&self.overlay, &overlay.identity) && self.generation == overlay.generation
    }
}

/// Result-local names distinguish a source position from a caller-owned added UUID.
fn rule_key(id: ObstacleId) -> String {
    match id {
        ObstacleId::Source(index) => format!("source-{index}"),
        ObstacleId::Added(id) => format!("added-{id}"),
    }
}

/// Disposable query data, never authored geometry or an authorization to publish an edit.
/// The source index remains immutable and the overlay has bounded capacity.
pub struct Overlay<'a> {
    query: &'a ClearanceQuery,
    assignment_policy: Option<Box<ClearanceQuery>>,
    radius_nm: i64,
    changed: BTreeMap<usize, Option<Object>>,
    // Membership-only overrides retain indexed geometry and do not consume edit slots.
    resolved: BTreeMap<usize, Object>,
    added: BTreeMap<Uuid, Object>,
    added_from: BTreeMap<Uuid, Option<usize>>,
    identity: Arc<()>,
    generation: u64,
    limit: usize,
}

impl ClearanceQuery {
    pub(crate) const OVERLAY_LIMIT: usize = 8_192;

    /// Start an empty disposable overlay sharing this captured board's index and authority.
    pub fn overlay(&self) -> Overlay<'_> {
        self.overlay_with_limit(Self::OVERLAY_LIMIT)
    }

    /// Bind capacity to the owner of the disposable work.
    fn overlay_with_limit(&self, limit: usize) -> Overlay<'_> {
        Overlay {
            query: self,
            assignment_policy: None,
            radius_nm: self.authority.clearance_nm,
            changed: BTreeMap::new(),
            resolved: BTreeMap::new(),
            added: BTreeMap::new(),
            added_from: BTreeMap::new(),
            identity: Arc::new(()),
            generation: 0,
            limit,
        }
    }
}

impl Overlay<'_> {
    /// Advance only after input validation, before mutation; exhaustion cannot wrap authority.
    fn advance(&mut self) -> Result<(), CommandError> {
        self.generation = self.generation.checked_add(1).ok_or_else(|| CommandError::Unavailable("overlay generation exhausted".into()))?;
        Ok(())
    }
    /// Replacing a previous change consumes no extra slot; reject excess work before mutation.
    fn room(&self, existing: bool) -> Result<(), CommandError> {
        if !existing && self.changed.len() + self.added.len() >= self.limit {
            return Err(CommandError::CapExceeded(format!("overlay supports at most {} changed objects", self.limit)));
        }
        Ok(())
    }

    /// Resolve one original identity without letting a deleted source become a different object.
    fn source(&self, source: usize) -> Result<&Object, CommandError> {
        self.query.objects().get(source).ok_or_else(|| CommandError::NotFound("unknown source copper object".into()))
    }

    /// Hide a source obstacle. Repeated deletion is idempotent and leaves the base untouched.
    pub fn remove(&mut self, source: usize) -> Result<(), CommandError> {
        self.source(source)?;
        self.room(self.changed.contains_key(&source))?;
        self.advance()?;
        self.changed.insert(source, None);
        Ok(())
    }

    /// Discard a speculative change to a source obstacle and release its overlay slot.
    pub(in crate::board) fn restore_source(&mut self, source: usize) -> Result<(), CommandError> {
        self.source(source)?;
        if self.changed.contains_key(&source) {
            self.advance()?;
            self.changed.remove(&source);
        }
        Ok(())
    }

    /// Replace source geometry/layers under the same identity and intended membership.
    /// Validation precedes mutation; prior replacements and removals can be replaced again.
    pub fn replace(&mut self, source: usize, contour: Contour, layers: Vec<Uuid>) -> Result<(), CommandError> {
        self.query.validate_layers(&layers)?;
        let mut item = self.source(source)?.clone();
        self.room(self.changed.contains_key(&source))?;
        self.advance()?;
        item.contour = contour;
        item.layers = layers;
        item.at = item.contour.arc_geometry().map_or_else(
            || {
                let vertices = item.contour.vertices();
                let count = vertices.len() as i64;
                Point { x_nm: vertices.iter().map(|p| p.x_nm).sum::<i64>() / count, y_nm: vertices.iter().map(|p| p.y_nm).sum::<i64>() / count }
            },
            |arc| arc.midpoint(),
        );
        self.changed.insert(source, Some(item));
        Ok(())
    }

    /// Add one independent UUID-addressed obstacle, optionally inheriting source intent.
    /// Duplicate IDs, invalid layers/sources and excess work leave the overlay unchanged.
    pub fn add(&mut self, id: Uuid, contour: Contour, layers: Vec<Uuid>, intended_from: Option<usize>) -> Result<(), CommandError> {
        self.add_with_assignment(id, contour, layers, intended_from, None)
    }

    /// An explicitly assigned via carries intent even without a source copper object.
    pub(in crate::board) fn add_with_assignment(
        &mut self,
        id: Uuid,
        contour: Contour,
        layers: Vec<Uuid>,
        intended_from: Option<usize>,
        assignment: Option<usize>,
    ) -> Result<(), CommandError> {
        self.query.validate_layers(&layers)?;
        if self.added.contains_key(&id) {
            return Err(CommandError::InvalidParams("duplicate overlay object identity".into()));
        }
        let (mut nets, island) = match intended_from {
            Some(source) => {
                let object = self.source(source)?;
                (object.intended_nets.clone(), object.island)
            }
            None => (Vec::new(), usize::MAX),
        };
        if let Some(net) = assignment {
            if !nets.is_empty() && nets != [net] {
                return Err(CommandError::InvalidParams("Via assignment conflicts with the proposed source net.".into()));
            }
            nets = vec![net];
        }
        self.room(false)?;
        self.advance()?;
        let at = contour.arc_geometry().map_or(contour.core[0], |arc| arc.midpoint());
        self.added.insert(
            id,
            Object {
                name: id.to_string(),
                kind: ObjectKind::Other,
                contour,
                layers,
                intended_nets: nets,
                at,
                island,
                net: None,
                local_clearance_nm: 0,
                mechanical: false,
            },
        );
        self.added_from.insert(id, intended_from);
        Ok(())
    }

    /// The first via on an unplaced net can introduce a policy absent from all source obstacles.
    pub(in crate::board) fn include_assignments<'a>(&mut self, vias: impl Iterator<Item = &'a super::Via>) -> Result<(), CommandError> {
        let view = self.query.complete_view()?;
        let mut policy = self.query.chain_source();
        let assigned = view.vias().iter().filter_map(|via| via.net_assignment).chain(vias.filter_map(|via| via.net_assignment));
        policy.net_rules = super::super::class_rules::NetRules::with_via_assignments(view, policy.authority.rules.clone(), assigned)?;
        if let Some(rules) = &policy.net_rules {
            self.radius_nm = self.radius_nm.max(rules.max_clearance());
        }
        self.assignment_policy = Some(Box::new(policy));
        Ok(())
    }

    /// Consume a completed proposal overlay so its physical proof cannot survive an edit.
    pub(in crate::board) fn probe_completed(
        mut self,
        geometry: &BoardGeometry,
        ids: impl Iterator<Item = Uuid>,
    ) -> Result<Vec<(Uuid, OverlayResults)>, CommandError> {
        let routes = self.include_contacts(geometry)?;
        let mut remaining = 65_536;
        ids.map(|id| {
            let route = *routes.get(&id).ok_or_else(|| CommandError::NotFound("missing candidate route".into()))?;
            let completed = Some(CompletedProbe { ties: &geometry.tie_clearance, route, routes: &routes });
            let probe = self.probe_inner(&route.contour, &route.layers, Some(ObstacleId::Added(id)), completed, remaining)?;
            remaining -= probe.decisions.len();
            Ok((id, probe))
        })
        .collect()
    }

    /// Keep physical routes separate from membership augmented with declared intent.
    fn include_contacts<'a>(&mut self, geometry: &'a BoardGeometry) -> Result<BTreeMap<Uuid, &'a Object>, CommandError> {
        let mut physical = BTreeMap::new();
        let route_id = |item: &Object| match item.kind {
            ObjectKind::Track | ObjectKind::Via => Uuid::parse_str(&item.name).ok(),
            _ => None,
        };
        let sources: BTreeMap<_, _> = self.query.objects().iter().enumerate().filter_map(|(i, item)| route_id(item).map(|id| (id, i))).collect();
        for nodes in &geometry.members {
            let routes = nodes.iter().filter_map(|&i| route_id(&geometry.items[i]).map(|id| (id, &geometry.items[i])));
            let mut declared = BTreeSet::new();
            for (id, _) in routes.clone() {
                if let Some(added) = self.added.get(&id) {
                    declared.extend(added.intended_nets.iter().copied());
                    // Two nets suffice for a pairwise conflict report. Reject larger conflicts
                    // instead of multiplying an arbitrary declaration set across the board.
                    if declared.len() > 2 {
                        return Err(CommandError::InvalidParams("Multiple conflicting route intents on one island.".into()));
                    }
                }
            }
            for (id, item) in routes {
                let mut nets = item.intended_nets.clone();
                nets.extend(&declared);
                nets.sort_unstable();
                nets.dedup();
                physical.insert(id, item);
                if let Some(added) = self.added.get_mut(&id) {
                    added.intended_nets = nets;
                } else if let Some(&index) = sources.get(&id) {
                    let original = &self.query.objects()[index];
                    if original.intended_nets != nets {
                        let mut resolved = original.clone();
                        resolved.intended_nets = nets;
                        self.resolved.insert(index, resolved);
                    }
                }
            }
        }
        Ok(physical)
    }

    /// Delete a previously added obstacle, releasing its overlay slot without editing the model.
    pub fn remove_added(&mut self, id: Uuid) -> Result<(), CommandError> {
        if !self.added.contains_key(&id) {
            return Err(CommandError::NotFound("unknown overlay object identity".into()));
        }
        self.advance()?;
        self.added.remove(&id);
        self.added_from.remove(&id);
        Ok(())
    }

    /// Resolve current overlay geometry; removed originals are absent rather than superseded hits.
    pub fn object(&self, id: ObstacleId) -> Option<&Object> {
        match id {
            ObstacleId::Source(i) => match self.changed.get(&i) {
                Some(item) => item.as_ref(),
                None => self.resolved.get(&i).or_else(|| self.query.objects().get(i)),
            },
            ObstacleId::Added(id) => self.added.get(&id),
        }
    }

    /// Merge indexed base hits with changed/added envelopes in deterministic identity order.
    /// Small overlays are scanned; no base copy, tree update or serialization is performed.
    pub fn candidates(&self, contour: &Contour, layers: &[Uuid]) -> Result<Vec<ObstacleId>, CommandError> {
        let radius = self.radius_nm;
        let mut ids: Vec<_> = self
            .query
            .candidates_within(contour, layers, radius as f64)?
            .into_iter()
            .filter(|i| !self.changed.contains_key(i))
            .map(ObstacleId::Source)
            .collect();
        let near = |item: &Object| share_layers(layers, &item.layers) && near_bounds(contour.bounds(), item.contour.bounds(), radius as f64);
        ids.extend(self.changed.iter().filter_map(|(i, item)| item.as_ref().filter(|item| near(item)).map(|_| ObstacleId::Source(*i))));
        ids.extend(self.added.iter().filter_map(|(id, item)| near(item).then_some(ObstacleId::Added(*id))));
        ids.sort_unstable();
        Ok(ids)
    }

    /// Apply the shared exact predicates after candidate lookup, combining all contacted intent.
    /// An inherited object is replaced by the probe and excluded, including its old location.
    pub fn probe(&self, contour: &Contour, layers: &[Uuid], intended_from: Option<ObstacleId>) -> Result<OverlayResults, CommandError> {
        self.probe_inner(contour, layers, intended_from, None, usize::MAX)
    }

    fn probe_inner(
        &self,
        contour: &Contour,
        layers: &[Uuid],
        intended_from: Option<ObstacleId>,
        completed: Option<CompletedProbe<'_>>,
        remaining: usize,
    ) -> Result<OverlayResults, CommandError> {
        let unchanged = |id| matches!(id, ObstacleId::Source(index) if !self.changed.contains_key(&index));
        // A changed overlay can sever a source route's original path to its net even when
        // the touching route itself is unchanged. Pad terminals have independent intent.
        let policy = &self.query.geometry.tie_clearance;
        let mut affected_islands = BTreeSet::new();
        if completed.is_none() && !policy.bridges.is_empty() && self.changed.is_empty() {
            if let Some(ObstacleId::Source(index)) = intended_from {
                affected_islands.extend(policy.logical_island(index));
            }
            for added in self.added.values() {
                for index in self.query.candidates(&added.contour, &added.layers)? {
                    let source = &self.query.objects()[index];
                    if added.contour.touches(&source.contour) {
                        affected_islands.extend(policy.logical_island(index));
                    }
                }
            }
        }
        let trusted = |id, item: &Object| {
            let ObstacleId::Source(index) = id else { return false };
            unchanged(id)
                && (item.kind == ObjectKind::Pad
                    || (self.changed.is_empty() && policy.logical_island(index).is_none_or(|island| !affected_islands.contains(&island))))
        };
        let incoming = intended_from
            .map(|id| {
                self.object(id).map(|item| (item, trusted(id, item))).ok_or_else(|| CommandError::NotFound("unknown overlay intent object".into()))
            })
            .transpose()?;
        let nets = incoming.map_or(&[][..], |(item, _)| self.query.probe_contact_nets(item));
        // Each candidate except the replaced object contributes one decision. Refuse before
        // computing gaps or capturing per-obstacle rules, never truncating a successful probe.
        let mut candidates = self.candidates(contour, layers)?;
        candidates.retain(|id| Some(*id) != intended_from);
        if candidates.len() > remaining {
            return Err(CommandError::CapExceeded("Routing preview exceeds the overlay decision limit.".into()));
        }
        let gaps: Vec<_> = candidates.into_iter().filter_map(|id| self.object(id).map(|item| (id, item, contour.gap(&item.contour)))).collect();
        let connected: Vec<_> = nets
            .iter()
            .copied()
            .chain(gaps.iter().filter(|(_, _, gap)| *gap <= 0.).flat_map(|(_, item, _)| self.query.probe_contact_nets(item).iter().copied()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let incoming_pad = incoming.filter(|(item, _)| item.kind == ObjectKind::Pad);
        let bridge_net = self.query.bridge_probe_net(
            &connected,
            incoming_pad,
            gaps.iter().filter(|(_, _, gap)| *gap <= 0.).map(|(id, item, _)| (*item, trusted(*id, item))),
        );
        let policy_query = self.assignment_policy.as_deref().unwrap_or(self.query);
        let rules = policy_query
            .net_rules
            .as_ref()
            .map(|rules| rules.capture_named(&self.query.authority.snapshot, gaps.iter().map(|(id, item, _)| (rule_key(*id), *item))))
            .transpose()?
            .unwrap_or_default();
        let probe_rules = policy_query.probe_policy(&connected)?;
        let decisions = gaps
            .into_iter()
            .map(|(id, item, gap)| {
                let required = policy_query.obstacle_clearance(&connected, item);
                let gap = contour.clearance_gap(&item.contour, gap, required as f64);
                // Compare only candidate route islands. Source ordinals can change and a
                // newly contacted unassigned pad must remain an independent obstacle.
                let same_island = completed.is_some_and(|probe| {
                    let other = match id {
                        ObstacleId::Added(uuid) => probe.routes.get(&uuid),
                        ObstacleId::Source(_) if matches!(item.kind, ObjectKind::Track | ObjectKind::Via) => {
                            Uuid::parse_str(&item.name).ok().and_then(|uuid| probe.routes.get(&uuid))
                        }
                        ObstacleId::Source(_) => None,
                    };
                    other.is_some_and(|other| other.island == probe.route.island)
                });
                let mut d = decision(None, 0, gap, &connected, self.query.probe_contact_nets(item), same_island, required);
                if let Some(CompletedProbe { ties, route, .. }) = completed {
                    // Only the exact bridge pair gets an exemption. Never clear conflicts
                    // discovered from declarations or other contacts on this island.
                    if d.touches
                        && let Some(bridge) = ties.bridges.get(&item.name)
                    {
                        d.clearance_violation = !ties.approves_bridge_contact(bridge, route);
                    }
                } else {
                    policy.apply_probe(&mut d, item, bridge_net, incoming_pad.map(|(pad, _)| pad), unchanged(id));
                }
                let d = if item.mechanical { d.mechanical_clearance() } else { d };
                OverlayDecision {
                    obstacle: id,
                    gap_nm: d.gap_nm,
                    touches: d.touches,
                    clearance_violation: d.clearance_violation,
                    conflicting_nets: d.conflicting_nets,
                    clearance_nm: d.clearance_nm,
                }
            })
            .collect();
        Ok(OverlayResults {
            authority: self.query.authority.clone(),
            decisions,
            probe_rules,
            rules,
            overlay: self.identity.clone(),
            generation: self.generation,
        })
    }
}
