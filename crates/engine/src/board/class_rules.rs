//! Snapshot-derived class policy for addressed copper. Membership remains in the existing graph.
#[cfg(test)]
mod tests;
use super::{clearance::BoardGeometry, rules, view::BoardView};
use crate::{
    CommandError, Project,
    net_classes::{self, Property},
    nets::{ClassBinding, NetAddress},
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Inspect defaults, hard requirements and conflicts at one current copper contact.
pub const ROUTE_RULES: &str = "pcb.route_rules";

/// Effective dimensions retain the scoped assigning nets, original binding sources and exact
/// class revisions. Conflicts remain inspectable independently of the consuming operation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Applied {
    pub nets: Vec<NetAddress>,
    pub bindings: Vec<ClassBinding>,
    pub resolution: net_classes::Resolution,
}

impl Applied {
    /// Effective spacing for the addressed net/object; unrelated preference conflicts do not
    /// make this independent hard minimum unavailable.
    pub fn clearance_nm(&self) -> Result<i64, CommandError> {
        self.value(Property::ClearanceNm)
    }
    /// Empty-rule classifications add identity/provenance but no dimensional requirement.
    pub fn has_dimensions(&self) -> bool {
        self.resolution.contributions.values().flatten().any(|contribution| matches!(contribution.source, net_classes::Source::Class { .. }))
    }
    /// Existing copper checks consume hard dimensions without choosing or validating an unused
    /// routing preference. The resolver always supplies hard values, even for contradictory bounds.
    pub(crate) fn hard_values(&self, baseline: rules::Values) -> rules::Values {
        use Property::*;
        let value = |property, fallback| self.value(property).unwrap_or(fallback);
        rules::Values {
            clearance_nm: value(ClearanceNm, baseline.clearance_nm),
            min_track_width_nm: value(MinTrackWidthNm, baseline.min_track_width_nm),
            edge_clearance_nm: value(EdgeClearanceNm, baseline.edge_clearance_nm),
            min_annular_ring_nm: value(MinAnnularRingNm, baseline.min_annular_ring_nm),
            min_via_diameter_nm: value(MinViaDiameterNm, baseline.min_via_diameter_nm),
            max_via_diameter_nm: value(MaxViaDiameterNm, baseline.max_via_diameter_nm),
            min_via_drill_nm: value(MinViaDrillNm, baseline.min_via_drill_nm),
            max_via_drill_nm: value(MaxViaDrillNm, baseline.max_via_drill_nm),
            min_plated_drill_nm: value(MinPlatedDrillNm, baseline.min_plated_drill_nm),
            max_plated_drill_nm: value(MaxPlatedDrillNm, baseline.max_plated_drill_nm),
            min_plated_slot_width_nm: value(MinPlatedSlotWidthNm, baseline.min_plated_slot_width_nm),
            max_plated_slot_width_nm: value(MaxPlatedSlotWidthNm, baseline.max_plated_slot_width_nm),
            ..baseline
        }
    }
    /// Read one resolved dimension, refusing an unresolved preference rather than inventing one.
    pub(crate) fn value(&self, property: Property) -> Result<i64, CommandError> {
        self.resolution
            .values
            .get(&property)
            .copied()
            .flatten()
            .ok_or_else(|| CommandError::Unavailable(format!("Net-class conflict leaves {} unresolved.", property.as_str())))
    }

    /// Hard-bound contradictions affect only operations needing those bounds. A conflicting
    /// preference does not prevent checking existing copper or explicitly choosing a valid size.
    pub(crate) fn require(&self, properties: &[Property]) -> Result<(), CommandError> {
        if let Some(conflict) = self.resolution.conflicts.iter().find(|conflict| {
            conflict.properties.iter().all(|property| !property.is_preference())
                && conflict.properties.iter().any(|property| properties.contains(property))
        }) {
            return Err(CommandError::Unavailable(format!("Net-class rules conflict: {}", conflict.message)));
        }
        Ok(())
    }

    /// Resolve the upcoming width only when omitted, and enforce its applicable hard minimum.
    pub fn track_width(&self, explicit: Option<i64>) -> Result<i64, CommandError> {
        self.require(&[Property::MinTrackWidthNm])?;
        let width = match explicit {
            Some(width) => width,
            None => self.value(Property::PreferredTrackWidthNm)?,
        };
        if width < self.value(Property::MinTrackWidthNm)?.max(super::track::MIN_WIDTH_NM) || width > super::track::MAX_WIDTH_NM {
            return Err(CommandError::InvalidParams("Track width cannot weaken an applicable net-class minimum.".into()));
        }
        Ok(width)
    }

    /// Defaults and hard limits stay distinct for each via operand. Explicit valid dimensions
    /// can repair a preferred pair using an unambiguous omitted operand, but cannot bypass
    /// equal-precedence ambiguity, diameter, drill or annular-ring bounds.
    pub fn via_sizes(&self, diameter: Option<i64>, drill: Option<i64>) -> Result<(i64, i64), CommandError> {
        use Property::*;
        self.require(&[MinViaDiameterNm, MaxViaDiameterNm, MinViaDrillNm, MaxViaDrillNm, MinAnnularRingNm])?;
        let operand = |property, counterpart_explicit| {
            if counterpart_explicit {
                self.resolution
                    .unambiguous_preference(property)
                    .ok_or_else(|| CommandError::Unavailable(format!("Net-class conflict leaves {} unresolved.", property.as_str())))
            } else {
                self.value(property)
            }
        };
        let (explicit_diameter, explicit_drill) = (diameter.is_some(), drill.is_some());
        let diameter = match diameter {
            Some(value) => value,
            None => operand(PreferredViaDiameterNm, explicit_drill)?,
        };
        let drill = match drill {
            Some(value) => value,
            None => operand(PreferredViaDrillNm, explicit_diameter)?,
        };
        if diameter < self.value(MinViaDiameterNm)?
            || diameter > self.value(MaxViaDiameterNm)?
            || drill < self.value(MinViaDrillNm)?
            || drill > self.value(MaxViaDrillNm)?
            || diameter <= drill
            || diameter - drill < 2 * self.value(MinAnnularRingNm)?
        {
            return Err(CommandError::InvalidParams("Via dimensions cannot weaken applicable net-class limits.".into()));
        }
        Ok((diameter, drill))
    }

    /// One via size that every policy accepts, for vias placed side by side on several nets. The
    /// omitted operands start from the largest preference among the policies, also where a policy's
    /// own two preferences do not fit together, and are moved into the limits they share, a larger
    /// diameter before a smaller drill. A given operand is never changed. Refused when the policies
    /// have no size in common, when a given operand breaks a limit, or when classes of equal
    /// precedence prefer different sizes. `None` without policies.
    pub(crate) fn shared_via_sizes(policies: &[Self], diameter: Option<i64>, drill: Option<i64>) -> Result<Option<(i64, i64)>, CommandError> {
        use Property::*;
        if policies.is_empty() {
            return Ok(None);
        }
        for policy in policies {
            policy.require(&[MinViaDiameterNm, MaxViaDiameterNm, MinViaDrillNm, MaxViaDrillNm, MinAnnularRingNm])?;
        }
        let values = |property| policies.iter().map(|policy| policy.value(property)).collect::<Result<Vec<_>, _>>();
        let largest = |property| values(property).map(|values| values.into_iter().max().unwrap_or_default());
        let smallest = |property| values(property).map(|values| values.into_iter().min().unwrap_or_default());
        let (diameters, drills) = ((largest(MinViaDiameterNm)?, smallest(MaxViaDiameterNm)?), (largest(MinViaDrillNm)?, smallest(MaxViaDrillNm)?));
        // Without a ring the drill must still be smaller than the via.
        let ring = (2 * largest(MinAnnularRingNm)?).max(1);
        let unshared = |what: &str, (least, most): (i64, i64)| {
            CommandError::InvalidParams(format!(
                "the net classes of these nets share no via {what}: one needs at least {least} nm and another allows at most {most} nm"
            ))
        };
        if diameters.0 > diameters.1 {
            return Err(unshared("diameter", diameters));
        }
        if drills.0 > drills.1 {
            return Err(unshared("drill", drills));
        }
        let preferred = |property: Property| {
            let values = policies.iter().map(|policy| {
                policy
                    .resolution
                    .unambiguous_preference(property)
                    .ok_or_else(|| CommandError::Unavailable(format!("Net-class conflict leaves {} unresolved.", property.as_str())))
            });
            values.collect::<Result<Vec<_>, _>>().map(|values| values.into_iter().max().unwrap_or_default())
        };
        let chosen_diameter = diameter.map_or_else(|| preferred(PreferredViaDiameterNm).map(|value| value.clamp(diameters.0, diameters.1)), Ok)?;
        let chosen_drill = drill.map_or_else(|| preferred(PreferredViaDrillNm).map(|value| value.clamp(drills.0, drills.1)), Ok)?;
        let chosen_diameter = if diameter.is_none() { chosen_diameter.max(chosen_drill + ring).min(diameters.1) } else { chosen_diameter };
        let chosen_drill = if drill.is_none() { chosen_drill.min(chosen_diameter - ring).max(drills.0) } else { chosen_drill };
        for policy in policies {
            policy.via_sizes(Some(chosen_diameter), Some(chosen_drill))?;
        }
        Ok(Some((chosen_diameter, chosen_drill)))
    }
}

/// Sparse, symmetric copper minima. Retain the stronger entry when both classes name each other.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct PairRules(std::sync::Arc<BTreeMap<(Uuid, Uuid), i64>>);

impl PairRules {
    pub(super) fn new(project: &Project) -> Self {
        let mut entries = BTreeMap::new();
        for class in &project.net_classes().definitions {
            for (&other, &value) in &class.clearance_to {
                let key = (class.id.min(other), class.id.max(other));
                let floor = entries.entry(key).or_insert(value);
                *floor = (*floor).max(value);
            }
        }
        Self(std::sync::Arc::new(entries))
    }

    pub(super) fn between(&self, left: &[Uuid], right: &[Uuid], mut floor: i64) -> i64 {
        if !self.0.is_empty() {
            for &a in left {
                for &b in right {
                    if let Some(&value) = self.0.get(&(a.min(b), a.max(b))) {
                        floor = floor.max(value);
                    }
                }
            }
        }
        floor
    }

    fn maximum(&self, baseline: i64) -> i64 {
        self.0.values().copied().fold(baseline, i64::max)
    }
}

/// Persistent clearance minimum and deduplicated class IDs for one active zone net, resolved
/// directly from the net registry even when the net has no projected PCB membership.
pub(super) fn zone_clearance_rules(view: BoardView<'_>, net: Uuid) -> Result<(i64, Vec<Uuid>), CommandError> {
    let project = view.project();
    let classes: BTreeSet<_> =
        project.net_registry.record(net).into_iter().flat_map(|record| record.class_bindings.iter().map(|binding| binding.class)).collect();
    let classes: Vec<_> = classes.into_iter().collect();
    let resolved = project.resolve_net_classes(&classes, Some(view.target))?;
    let minimum = resolved.values[&Property::ClearanceNm].unwrap_or(view.effective_rules().values.clearance_nm);
    Ok((minimum, classes))
}

/// Board-edge clearance for the copper of one zone net: the larger of `board_rule_nm` and the
/// largest `edge_clearance_nm` of the classes bound to that net. Like [`zone_clearance_rules`]
/// it reads the net registry directly, so a zone net with no projected PCB membership keeps its
/// class rule. A net without a class edge rule, or with no registry record, gets `board_rule_nm`.
pub(super) fn zone_edge_clearance_nm(view: BoardView<'_>, net: Uuid, board_rule_nm: i64) -> i64 {
    let project = view.project();
    let catalog = project.net_classes();
    project
        .net_registry
        .record(net)
        .into_iter()
        .flat_map(|record| record.class_bindings.iter())
        .filter_map(|binding| catalog.get(binding.class)?.rules.get(&Property::EdgeClearanceNm).copied())
        .fold(board_rule_nm, i64::max)
}

/// Deduplicated object policies explain each finding/query without copying complete rule
/// contributions into every geometric pair. Indices are local to this captured result.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Context {
    pub policies: Vec<Applied>,
    pub objects: BTreeMap<String, usize>,
    #[serde(skip)]
    pub(crate) by_object: Vec<Option<usize>>,
    /// Bridge spacing inherits member minima without treating the bridge as a net.
    #[serde(skip)]
    bridge_clearance: BTreeMap<usize, (i64, Vec<Uuid>)>,
    #[serde(skip)]
    pairs: PairRules,
}

impl Context {
    /// Inspect one exact copper address from this captured board, without name-based net lookup.
    pub fn rules_for(&self, object: &str) -> Option<&Applied> {
        self.objects.get(object).and_then(|index| self.policies.get(*index))
    }
    /// Unclassified objects retain board defaults; classified objects use the captured hard limits.
    pub(crate) fn limits_for(&self, object: &str, baseline: rules::Values) -> rules::Values {
        self.rules_for(object).map_or(baseline, |policy| policy.hard_values(baseline))
    }
    /// Resolve an existing geometry object's policy under this exact snapshot projection.
    pub(crate) fn object(&self, index: usize) -> Option<&Applied> {
        self.by_object.get(index).copied().flatten().and_then(|policy| self.policies.get(policy))
    }

    /// Broad-phase expansion covers every captured class requirement; narrow-phase decisions
    /// still use the independent requirements of their actual pair.
    pub(crate) fn max_clearance(&self, baseline: i64) -> i64 {
        self.policies
            .iter()
            .filter_map(|policy| policy.value(Property::ClearanceNm).ok())
            .chain(self.bridge_clearance.values().map(|entry| entry.0))
            .fold(self.pairs.maximum(baseline), net_classes::pair_clearance)
    }

    /// The same symmetric spacing rule as #300, without resolving unrelated route preferences.
    pub(crate) fn clearance(&self, left: Option<usize>, right: usize, baseline: i64) -> i64 {
        let spacing = |index| {
            if let Some((value, classes)) = self.bridge_clearance.get(&index) {
                return (*value, classes.as_slice());
            }
            self.object(index).map_or((baseline, &[][..]), |policy| (policy.clearance_nm().unwrap_or(baseline), policy.resolution.classes.as_slice()))
        };
        let (a, first) = left.map_or((baseline, &[][..]), spacing);
        let (b, second) = spacing(right);
        self.pairs.between(first, second, baseline.max(a).max(b))
    }
}

impl BoardView<'_> {
    /// Resolve an exact selected pad/track/via address to current class-assignment authority.
    /// Unknown objects fail, unknown membership returns None, and conflicting physical islands
    /// or pending splits refuse assignment. No class/net name or arbitrary first member is used.
    /// Circular arcs join copper by their exact sweep. An invalid arc and stored teardrops are refused.
    pub fn net_class_target_for_copper(self, object: &str) -> Result<Option<crate::nets::ClassTarget>, CommandError> {
        self.require_no_teardrops().map_err(CommandError::Unavailable)?;
        let geometry = BoardGeometry::try_with_arcs(self).map_err(CommandError::Unavailable)?;
        let index = geometry
            .items
            .iter()
            .position(|item| item.name == object)
            .ok_or_else(|| CommandError::NotFound("Unknown selected copper object.".into()))?;
        let memberships: Vec<_> = geometry
            .members
            .iter()
            .filter(|nodes| nodes.contains(&index))
            .flatten()
            .flat_map(|node| geometry.items[*node].intended_nets.iter().copied())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        match memberships.as_slice() {
            [] => Ok(None),
            [membership] => self.project().net_class_target_for_board_membership(*membership),
            _ => Err(CommandError::Unavailable(
                "Selected copper joins distinct intended nets. Resolve its connectivity before assigning classes.".into(),
            )),
        }
    }
    /// Resolve classes of copper actually touching a point on an addressed copper layer. No
    /// assignments means no geometry preparation. Unknown free space has board defaults only;
    /// through-via queries omit the layer and combine contacts across all copper layers.
    /// Circular arcs contribute their exact swept contact; an invalid arc or stored teardrop
    /// intents refuse rather than omitting copper.
    pub fn route_rules_at(self, at: crate::schematic::Point, layer: Option<Uuid>) -> Result<Option<Applied>, CommandError> {
        self.route_rules_for_points(&[at], layer).map(|mut results| results.pop().flatten())
    }

    /// As [`Self::route_rules_at`] for a via with `span`, or through the whole board without one.
    /// Copper on layers the via does not reach is ignored.
    pub(crate) fn via_rules_at(self, at: crate::schematic::Point, span: Option<&super::via_span::ViaSpan>) -> Result<Option<Applied>, CommandError> {
        let layers = span.map(super::via_span::ViaSpan::layers);
        self.contact_rules(&[at], layers.as_deref()).map(|mut results| results.pop().flatten())
    }

    /// Resolve classes of copper touching `at` on `layer` after applying validated prior track
    /// replacements and through-via moves, preserving layer filtering and unchanged behavior
    /// when no displacements are present.
    pub(crate) fn route_rules_at_displaced(
        self,
        at: crate::schematic::Point,
        layer: Option<Uuid>,
        replacements: &[super::track::replacements::Replacement],
        via_moves: &[super::route::ViaMove],
    ) -> Result<Option<Applied>, CommandError> {
        if replacements.is_empty() && via_moves.is_empty() {
            return self.route_rules_at(at, layer);
        }
        self.contact_rules_displaced(&[at], layer.as_ref().map(std::slice::from_ref), replacements, via_moves)
            .map(|mut results| results.pop().flatten())
    }

    /// Resolve a group of contacts in input order using one geometry snapshot and rule resolver.
    /// Invalid points and query errors reject the batch. A successful batch can include
    /// unresolved preferences in an Applied result. Check each requested dimension separately.
    pub fn route_rules_for_points(self, points: &[crate::schematic::Point], layer: Option<Uuid>) -> Result<Vec<Option<Applied>>, CommandError> {
        self.contact_rules(points, layer.as_ref().map(std::slice::from_ref))
    }

    /// Resolve the classes of the copper at each point, on `layers` or on every copper layer.
    fn contact_rules(self, points: &[crate::schematic::Point], layers: Option<&[Uuid]>) -> Result<Vec<Option<Applied>>, CommandError> {
        self.contact_rules_displaced(points, layers, &[], &[])
    }

    /// Resolve the classes of the copper at each point, optionally after projecting validated
    /// prior track replacements and through-via moves.
    fn contact_rules_displaced(
        self,
        points: &[crate::schematic::Point],
        layers: Option<&[Uuid]>,
        replacements: &[super::track::replacements::Replacement],
        via_moves: &[super::route::ViaMove],
    ) -> Result<Vec<Option<Applied>>, CommandError> {
        if points.iter().any(|at| !crate::wire::valid_point(at)) {
            return Err(CommandError::InvalidParams("Route contact is out of range.".into()));
        }
        self.require_no_teardrops().map_err(CommandError::Unavailable)?;
        if let Some(layers) = layers {
            let copper: BTreeSet<_> =
                self.layers().into_iter().filter(|record| record.purpose == super::setup::LayerPurpose::Copper).map(|record| record.id).collect();
            if layers.iter().any(|layer| !copper.contains(layer)) {
                return Err(CommandError::InvalidParams("Route rules require a copper layer of the addressed board.".into()));
            }
        }
        let Some(rules) = NetRules::new(self, self.effective_rules())? else { return Ok(vec![None; points.len()]) };
        let geometry = if self.arc_tracks().is_empty() {
            BoardGeometry::new(self)
        } else {
            BoardGeometry::try_with_arcs(self).map_err(CommandError::Unavailable)?
        };
        let projected;
        let items = if replacements.is_empty() && via_moves.is_empty() {
            geometry.items.as_slice()
        } else {
            projected = super::route::project_objects(&geometry.items, replacements, via_moves);
            projected.as_slice()
        };
        points
            .iter()
            .map(|&at| {
                let contact = super::geometry::Contour::capsule(at, at, 0.);
                let members: Vec<_> = items
                    .iter()
                    .filter(|item| {
                        layers.is_none_or(|layers| item.layers.iter().any(|layer| layers.contains(layer))) && item.contour.gap(&contact) <= 0.
                    })
                    .flat_map(|item| item.intended_nets.iter().copied())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                rules.resolve(self.project(), &members)
            })
            .collect()
    }
}

impl crate::Session {
    /// Read a scoped, current routing contact without changing revision, history or saved bytes.
    /// Query results remain available when MCP suppresses ordinary project inspection.
    pub(crate) fn route_rule_query(&self, params: &serde_json::Value) -> Result<serde_json::Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(serde_json::Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let at = serde_json::from_value(params["at"].clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        let layer = params
            .get("layer")
            .map(|layer| serde_json::from_value(layer.clone()))
            .transpose()
            .map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        let applied = view.route_rules_at(at, layer)?;
        Ok(
            serde_json::json!({"revision":self.revision(),"route_rules":{"board":target,"at":at,"layer":layer,"baseline":view.effective_rules(),"applied":applied}}),
        )
    }
}

/// Current stable assignments projected onto this snapshot's accepted physical memberships.
/// The map is transient, qualified by its owner's snapshot, and never saved as a second netlist.
#[derive(Clone)]
pub(crate) struct NetRules {
    baseline: rules::Effective,
    by_membership: BTreeMap<usize, BTreeSet<Uuid>>,
    clearances: BTreeMap<usize, (i64, Vec<Uuid>)>,
    pairs: PairRules,
}

#[cfg(test)]
thread_local! { pub(super) static VIA_TARGETS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

impl NetRules {
    /// Unclassified snapshots skip graph/policy construction. Accepted physical membership
    /// remains authoritative while pending schematic changes retain their current class intent.
    pub(crate) fn new(view: BoardView<'_>, baseline: rules::Effective) -> Result<Option<Self>, CommandError> {
        Self::with_via_assignments(view, baseline, view.vias().iter().filter_map(|via| via.net_assignment))
    }

    /// Prepare rules from the assigned vias already enumerated by a resumable caller.
    pub(super) fn with_via_assignments(
        view: BoardView<'_>,
        baseline: rules::Effective,
        assigned: impl Iterator<Item = NetAddress>,
    ) -> Result<Option<Self>, CommandError> {
        let project = view.project();
        let terminals = project.classified_terminals()?;
        let mut assigned = assigned.peekable();
        if terminals.is_empty() && assigned.peek().is_none() {
            return Ok(None);
        }
        let accepted = project.board.baseline.as_ref().map(|baseline| baseline.terminal_net_index());
        let graph = accepted.is_none().then(|| project.electrical_connectivity());
        let mut by_membership = BTreeMap::<usize, BTreeSet<Uuid>>::new();
        for ((component, terminal), id) in terminals {
            let membership = if let Some(accepted) = &accepted {
                accepted.get(&(component, terminal.as_str())).copied()
            } else {
                project.component_terminal(component, &terminal).and_then(|terminal| graph.as_ref()?.net_index_for(terminal))
            };
            if let Some(membership) = membership {
                by_membership.entry(membership).or_default().insert(id);
            }
        }
        // The caller can supply the first assignment before the board contains any vias.
        // Resolve its synthetic membership exactly as the candidate geometry will.
        let intent = if assigned.peek().is_some() { project.accepted_net_memberships() } else { Default::default() };
        for address in assigned {
            #[cfg(test)]
            VIA_TARGETS.set(VIA_TARGETS.get() + 1);
            // The projection contains only active identities with a resolved primary.
            if address.project == project.id
                && address.scope == project.net_scope()
                && let Some(member) = intent.ids.get(&address.net)
            {
                by_membership.entry(*member).or_default().insert(address.net);
            }
        }
        if by_membership.is_empty() {
            return Ok(None);
        }
        let mut result = Self { baseline, by_membership, clearances: BTreeMap::new(), pairs: PairRules::new(project) };
        for (&member, ids) in &result.by_membership {
            let ids: Vec<_> = ids.iter().copied().collect();
            let policy = result.resolve_ids(project, &ids)?.ok_or_else(|| CommandError::InvalidParams("Missing net rule policy.".into()))?;
            result.clearances.insert(member, (policy.clearance_nm()?, policy.resolution.classes));
        }
        // Unassigned classes cannot occur on a probe or obstacle in this projection.
        if result.has_pairs() {
            let active: BTreeSet<_> = result.clearances.values().flat_map(|entry| entry.1.iter().copied()).collect();
            std::sync::Arc::make_mut(&mut result.pairs.0).retain(|(a, b), _| active.contains(a) && active.contains(b));
        }
        Ok(Some(result))
    }

    pub(super) fn has_pairs(&self) -> bool {
        !self.pairs.0.is_empty()
    }

    /// Resolve only spacing for probe/overlay memberships without recomputing all dimensions.
    pub(crate) fn clearance(&self, members: &[usize]) -> i64 {
        members
            .iter()
            .filter_map(|member| self.clearances.get(member).map(|entry| entry.0))
            .fold(self.baseline.values.clearance_nm, net_classes::pair_clearance)
    }

    /// Bridge and pour obstacles inherit all classes, not only the strongest unary rule.
    pub(super) fn classes(&self, members: &[usize]) -> Vec<Uuid> {
        members.iter().filter_map(|member| self.clearances.get(member)).flat_map(|entry| entry.1.iter().copied()).collect()
    }

    pub(super) fn between(&self, left: &[usize], right: &[usize]) -> i64 {
        let mut floor = self.clearance(left).max(self.clearance(right));
        if self.has_pairs() {
            for (_, a) in left.iter().filter_map(|member| self.clearances.get(member)) {
                for (_, b) in right.iter().filter_map(|member| self.clearances.get(member)) {
                    floor = self.pairs.between(a, b, floor);
                }
            }
        }
        floor
    }

    /// Conservative broad phase, including pairs stronger than either unary minimum.
    pub(super) fn max_clearance(&self) -> i64 {
        self.clearances.values().map(|entry| entry.0).fold(self.pairs.maximum(self.baseline.values.clearance_nm), i64::max)
    }

    /// Free at most `budget` captured memberships, returning the unused budget. A long-running
    /// job calls this after its last query, so finishing it releases no whole table at once.
    pub(super) fn release(&mut self, mut budget: usize) -> usize {
        while budget > 0
            && (self.by_membership.pop_first().is_some()
                || self.clearances.pop_first().is_some()
                || std::sync::Arc::get_mut(&mut self.pairs.0).is_some_and(|pairs| pairs.pop_first().is_some()))
        {
            budget -= 1;
        }
        budget
    }

    /// Class sources follow stable terminal membership, including unions on conflicting copper
    /// islands. Unknown copper has no invented class or persistent net identity.
    fn ids(&self, members: &[usize]) -> Vec<Uuid> {
        members.iter().flat_map(|member| self.by_membership.get(member).into_iter().flatten().copied()).collect::<BTreeSet<_>>().into_iter().collect()
    }

    /// Combine only the requested memberships with the shared dimensional resolver and retain
    /// every original assignment. Names and physical traversal order never select a winner.
    pub(crate) fn resolve(&self, project: &Project, members: &[usize]) -> Result<Option<Applied>, CommandError> {
        self.resolve_ids(project, &self.ids(members))
    }

    /// Resolve canonical saved identities once per distinct geometry policy during capture.
    fn resolve_ids(&self, project: &Project, ids: &[Uuid]) -> Result<Option<Applied>, CommandError> {
        if ids.is_empty() {
            return Ok(None);
        }
        let mut bindings = BTreeSet::new();
        for id in ids {
            let record = project.net_registry.record(*id).ok_or_else(|| CommandError::InvalidParams("Missing classified identity.".into()))?;
            bindings.extend(record.class_bindings.iter().cloned());
        }
        let bindings: Vec<_> = bindings.into_iter().collect();
        let classes: Vec<_> = bindings.iter().map(|binding| binding.class).collect::<BTreeSet<_>>().into_iter().collect();
        let resolution = project.resolve_net_classes_with_rules(&classes, project.board_target(), Some(&self.baseline))?;
        Ok(Some(Applied {
            nets: ids.iter().map(|net| NetAddress { project: project.id, scope: project.net_scope(), net: *net }).collect(),
            bindings,
            resolution,
        }))
    }

    /// Snapshot object indices refer to deduplicated policies in the result, not saved net IDs.
    pub(super) fn capture(&self, view: BoardView<'_>, geometry: &BoardGeometry) -> Result<Context, CommandError> {
        let mut context = self.capture_named(view.project(), geometry.items.iter().map(|item| (item.name.clone(), item)))?;
        for index in (0..geometry.items.len()).filter(|&index| geometry.is_tie_bridge(index)) {
            let members = geometry.spacing_memberships(index);
            context.bridge_clearance.insert(index, (self.clearance(members), self.classes(members)));
        }
        Ok(context)
    }

    /// Overlay identities remain separate from source geometry while sharing the same canonical
    /// policy deduplication. No overlay membership is installed in the project or base index.
    pub(crate) fn capture_named<'a>(
        &self,
        project: &Project,
        items: impl IntoIterator<Item = (String, &'a super::clearance::Object)>,
    ) -> Result<Context, CommandError> {
        let mut context = Context { pairs: self.pairs.clone(), ..Context::default() };
        let mut unique = BTreeMap::new();
        for (name, item) in items {
            let ids = self.ids(&item.intended_nets);
            let index = if ids.is_empty() {
                None
            } else if let Some(index) = unique.get(&ids) {
                Some(*index)
            } else {
                let policy = self.resolve_ids(project, &ids)?.ok_or_else(|| CommandError::InvalidParams("Missing object rule policy.".into()))?;
                let index = context.policies.len();
                context.policies.push(policy);
                unique.insert(ids, index);
                Some(index)
            };
            context.by_object.push(index);
            if let Some(index) = index {
                context.objects.insert(name, index);
            }
        }
        Ok(context)
    }
}
