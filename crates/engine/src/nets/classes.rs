//! Scoped dimensional assignments share registry ownership and retain their originating net IDs.
use super::{Anchor, Registry, Scope, State, graph::Graph};
use crate::{CommandError, Project, Session, net_classes};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

/// Replace complete class sets on current nets, promoting eligible derived intent.
pub const SET_CLASSES: &str = "nets.set_classes";
/// Replace complete class sets on multiple registered nets in one transaction.
pub const SET_CLASSES_BULK: &str = "nets.set_classes_bulk";
/// Inspect current or historical assignments and their effective/conflicting dimensional intent.
pub const INSPECT_CLASSES: &str = "nets.inspect_classes";
/// Bound accumulated split/merge origins independently of connectivity membership.
pub const MAX_BINDINGS: usize = super::MAX_RECORDS;

/// A classification with its original assigning net, in this registry's project/instance home.
/// Split/merge copies retain that origin; explicit assignment uses the current net identity.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassBinding {
    pub class: Uuid,
    pub origin: Uuid,
}

/// Persisted identities are always qualified by project and logical electrical owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetAddress {
    pub project: Uuid,
    pub scope: Scope,
    pub net: Uuid,
}

/// A revision-checked target is either a scoped saved identity or a current typed derived anchor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClassTarget {
    Persistent { project: Uuid, scope: Scope, net: Uuid },
    Derived { anchor: Anchor },
}
impl ClassTarget {
    /// Validate the typed envelope independently of current project membership.
    pub(crate) fn parse(value: &Value) -> Result<Self, CommandError> {
        let target = Self::deserialize(value).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
        match &target {
            Self::Persistent { project, scope, net } if project.is_nil() || scope.id.is_nil() || net.is_nil() => {
                return Err(CommandError::InvalidParams("Net addresses require non-nil project, scope and net identities.".into()));
            }
            Self::Derived { anchor } => anchor.validate_form().map_err(CommandError::InvalidParams)?,
            _ => {}
        }
        Ok(target)
    }
}

/// Discovery exposes exact structured addresses, never names or unsaved membership arrays.
pub(crate) fn target_schema() -> Value {
    let uuid = json!({"type":"string","format":"uuid"});
    let scope =
        json!({"type":"object","additionalProperties":false,"required":["kind","id"],"properties":{"kind":{"enum":["schematic","board"]},"id":uuid}});
    json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["kind","project","scope","net"],"properties":{"kind":{"const":"persistent"},"project":uuid,"scope":scope,"net":uuid}},
        {"type":"object","additionalProperties":false,"required":["kind","anchor"],"properties":{"kind":{"const":"derived"},"anchor":super::anchor_schema()}}
    ]})
}

/// Explicitly empty stored lists are not a second encoding of the absent assignment vocabulary.
pub(super) fn stored_bindings<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Vec<ClassBinding>, D::Error> {
    let bindings = Vec::<ClassBinding>::deserialize(de)?;
    if bindings.is_empty() || bindings.len() > MAX_BINDINGS {
        return Err(serde::de::Error::custom("Class bindings must be omitted or nonempty and bounded."));
    }
    Ok(bindings)
}

/// An active binding resolution remains typed for future routing/query/DRC consumers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BoundResolution {
    pub address: NetAddress,
    pub bindings: Vec<ClassBinding>,
    pub resolution: net_classes::Resolution,
}

impl Registry {
    /// New assignment vocabulary selects a versioned project/instance envelope only when present.
    pub(crate) fn has_class_bindings(&self) -> bool {
        self.records.iter().any(|record| !record.class_bindings.is_empty())
    }
}
impl Project {
    /// Project current classified terminals onto stable component/pin keys without saved
    /// membership. Unclassified projects skip graph construction entirely; names are unused.
    pub(crate) fn classified_terminals(&self) -> Result<std::collections::BTreeMap<(u64, String), Uuid>, CommandError> {
        self.terminal_net_ids(true)
    }

    /// Resolve all current persistent net terminals for physical zone projection. Display
    /// names never provide identity, and historical bindings are omitted rather than reused.
    pub(crate) fn persistent_terminal_nets(&self) -> Result<std::collections::BTreeMap<(u64, String), Uuid>, CommandError> {
        self.terminal_net_ids(false)
    }

    /// Share one graph projection between classified and all-persistent terminal consumers.
    fn terminal_net_ids(&self, classified_only: bool) -> Result<std::collections::BTreeMap<(u64, String), Uuid>, CommandError> {
        let records: Vec<_> = self
            .net_registry
            .records
            .iter()
            .filter(|record| matches!(record.state, State::Active {}) && (!classified_only || !record.class_bindings.is_empty()))
            .collect();
        if records.is_empty() {
            return Ok(Default::default());
        }
        let graph = Graph::build(self).map_err(CommandError::InvalidParams)?;
        let mut result = std::collections::BTreeMap::new();
        for record in records {
            let network = graph.network(&record.primary).ok_or_else(|| CommandError::InvalidParams("Missing classified net primary.".into()))?;
            for anchor in &graph.networks[network].anchors {
                if anchor.kind == super::AnchorKind::Terminal {
                    result.insert((anchor.object, anchor.terminal.clone()), record.id);
                }
            }
        }
        Ok(result)
    }

    /// Resolve a scoped target without allocating identities. Historical targets may be inspected
    /// but must not be assigned or consumed as current dimensional authority.
    pub(super) fn class_target(&self, target: &ClassTarget) -> Result<(Option<Uuid>, Option<usize>), CommandError> {
        use super::bulk_classes::TargetLookup;
        let lookup = TargetLookup::for_targets(self, std::iter::once(target))?;
        let (slot, network) = lookup.resolve(target)?;
        Ok((slot.map(|slot| self.net_registry.records[slot].id), network))
    }

    /// Resolve active saved assignments against their exact owner's defaults, preserving binding
    /// origins and equal-precedence conflicts. Ambiguous/retired identities are never a live result.
    pub fn resolve_net_assignment(&self, address: NetAddress) -> Result<BoundResolution, CommandError> {
        self.class_target(&ClassTarget::Persistent { project: address.project, scope: address.scope, net: address.net })?;
        let record = self.net_registry.record(address.net).ok_or_else(|| CommandError::NotFound("Unknown net identity.".into()))?;
        if !matches!(record.state, State::Active {}) {
            return Err(CommandError::Unavailable("This net identity is retired or awaiting an explicit identity resolution.".into()));
        }
        let classes: Vec<_> = record.class_bindings.iter().map(|binding| binding.class).collect::<BTreeSet<_>>().into_iter().collect();
        Ok(BoundResolution { address, bindings: record.class_bindings.clone(), resolution: self.resolve_net_classes(&classes, self.board_target())? })
    }

    /// Resolve a current chooser target without promoting it. Unregistered derived nets carry
    /// board defaults; inactive saved targets return the ordinary reconciliation error.
    pub fn resolve_net_target(&self, target: &ClassTarget) -> Result<Option<BoundResolution>, CommandError> {
        let (id, _) = self.class_target(target)?;
        id.map(|net| self.resolve_net_assignment(NetAddress { project: self.id, scope: self.net_scope(), net })).transpose()
    }

    /// Inspect assignments/conflicts without editing documents or promoting derived networks.
    pub fn inspect_net_classes(&self, target: &ClassTarget) -> Result<Value, CommandError> {
        let (id, _) = self.class_target(target)?;
        if let Some(id) = id {
            let record = self.net_registry.record(id).ok_or_else(|| CommandError::NotFound("Unknown net identity.".into()))?;
            let resolution = if matches!(record.state, State::Active {}) {
                Some(self.resolve_net_assignment(NetAddress { project: self.id, scope: self.net_scope(), net: id })?.resolution)
            } else {
                None
            };
            let status = match (&record.state, &resolution) {
                (State::Retired { .. }, _) => "retired",
                (State::Ambiguous { .. }, _) => "identity_ambiguous",
                (_, Some(resolution)) if !resolution.conflicts.is_empty() => "conflicted",
                _ => "ready",
            };
            Ok(
                json!({"target":ClassTarget::Persistent{project:self.id,scope:self.net_scope(),net:id},"bindings":record.class_bindings,"status":status,"resolution":resolution}),
            )
        } else {
            Ok(json!({"target":target,"bindings":[],"status":"derived","resolution":self.resolve_net_classes(&[],self.board_target())?}))
        }
    }

    /// Consumers may skip dimensional policy preparation when no active class contributes any
    /// dimension. Historical bindings and empty classifications do not enable rule enforcement.
    pub(crate) fn has_dimensional_net_classes(&self) -> bool {
        self.net_registry
            .records
            .iter()
            .filter(|record| matches!(record.state, State::Active {}))
            .flat_map(|record| &record.class_bindings)
            .any(|binding| self.net_classes.get(binding.class).is_some_and(|class| !class.rules.is_empty() || !class.clearance_to.is_empty()))
    }
}

impl Session {
    /// Replace complete class sets in one transaction, preserving unchanged origins. New
    /// meaningful single targets are promoted in the same history step; empty derived
    /// assignments and no-ops never allocate or rewrite identity records. Validation is shared
    /// by single-target, bulk and dry-run callers.
    pub(crate) fn set_net_classes(&mut self, params: &Value) -> Result<(), CommandError> {
        let (candidate, _) = self.prepare_net_class_assignments(params, false)?;
        if let Some(candidate) = candidate {
            if params["dry_run"].as_bool() == Some(true) {
                self.prepare_change(candidate)?;
            } else {
                self.change(candidate)?;
            }
        }
        Ok(())
    }
    /// Queries return binding status even when full project inspection is suppressed by MCP.
    pub(crate) fn inspect_net_class_target(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let assignments = if let Some(target) = params.get("target") {
            project.inspect_net_classes(&ClassTarget::parse(target)?)?
        } else {
            project.inspect_net_registry().map_err(CommandError::InvalidParams)?
        };
        Ok(json!({"revision":self.revision(),"net_assignments":assignments}))
    }
}
