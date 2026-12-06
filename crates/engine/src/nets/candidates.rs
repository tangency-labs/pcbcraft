//! Read-only net-name pattern previews. A pattern only lists candidate nets for review; applying
//! a class to the reviewed nets is an ordinary explicit `nets.set_properties` edit. Nothing
//! pattern-based is saved, and nothing is re-derived when the project is edited or opened.
use super::{Anchor, ClassTarget, Scope, State, graph::Graph};
use crate::{
    CommandError, Project, Session,
    glob::{Glob, validate_pattern},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// List current nets whose authored names match a `*`/`?` pattern, without editing anything.
pub const FIND_CLASS_CANDIDATES: &str = "nets.find_class_candidates";

/// One registered net with an authored name that matches the pattern.
#[derive(Debug, Serialize)]
struct Candidate {
    /// Address accepted by `nets.set_properties`.
    target: ClassTarget,
    /// The net's authored names that match, in name order.
    names: Vec<String>,
    /// The net's current complete class set for review.
    classes: Vec<Uuid>,
}

/// A matching meaningful net without a saved identity. An explicit membership edit can
/// promote this target; a preview never does.
#[derive(Debug, Serialize)]
struct Unregistered {
    target: ClassTarget,
    names: Vec<String>,
}

/// Deterministic tie-break key so distinct nets sharing the same authored name across sheets
/// always appear in stable order.
#[derive(Eq, PartialEq, Ord, PartialOrd)]
enum TargetSortKey<'a> {
    Persistent(Uuid, Scope, Uuid),
    Derived(&'a Anchor),
}

/// Project a class target into a deterministic sort key for tie-breaking shared names.
fn target_sort_key(target: &ClassTarget) -> TargetSortKey<'_> {
    match target {
        ClassTarget::Persistent { project, scope, net } => TargetSortKey::Persistent(*project, *scope, *net),
        ClassTarget::Derived { anchor } => TargetSortKey::Derived(anchor),
    }
}

impl Project {
    /// Match each current meaningful net's authored names (label, port and power names, every
    /// alias of a net that has several). Generated numbers and display names never match.
    fn net_name_candidates(&self, glob: &Glob) -> Result<(Vec<Candidate>, Vec<Unregistered>), CommandError> {
        let graph = Graph::build(self).map_err(CommandError::InvalidParams)?;
        let mut registered = BTreeMap::new();
        for record in self.net_registry.records.iter().filter(|record| matches!(record.state, State::Active {})) {
            if let Some(index) = graph.network(&record.primary) {
                registered.entry(index).or_insert(record);
            }
        }
        let mut candidates = Vec::new();
        let mut unregistered = Vec::new();
        for (index, network) in graph.networks.iter().enumerate().filter(|(_, network)| network.meaningful()) {
            let names: Vec<String> = network.names.iter().filter(|name| glob.matches(name)).cloned().collect();
            if names.is_empty() {
                continue;
            }
            if let Some(record) = registered.get(&index) {
                let classes = record.class_bindings.iter().map(|binding| binding.class).collect::<BTreeSet<_>>().into_iter().collect();
                let target = ClassTarget::Persistent { project: self.id, scope: self.net_scope(), net: record.id };
                candidates.push(Candidate { target, names, classes });
            } else if let Some(anchor) = network.anchors.first() {
                unregistered.push(Unregistered { target: ClassTarget::Derived { anchor: anchor.clone() }, names });
            }
        }
        candidates.sort_by(|a, b| a.names.cmp(&b.names).then_with(|| target_sort_key(&a.target).cmp(&target_sort_key(&b.target))));
        unregistered.sort_by(|a, b| a.names.cmp(&b.names).then_with(|| target_sort_key(&a.target).cmp(&target_sort_key(&b.target))));
        Ok((candidates, unregistered))
    }
}

impl Session {
    /// Return the matching nets with the unchanged revision. The query changes no snapshot,
    /// saved bytes, history or dirty state, and keeps no pattern.
    pub(crate) fn find_net_class_candidates(&self, params: &Value) -> Result<Value, CommandError> {
        let pattern = params["pattern"].as_str().ok_or_else(|| CommandError::InvalidParams("`pattern` must be a string.".into()))?;
        validate_pattern(pattern).map_err(CommandError::InvalidParams)?;
        let project = self.open_project()?;
        let (candidates, unregistered) = project.net_name_candidates(&Glob::new(pattern))?;
        Ok(json!({"revision":self.revision(),"pattern":pattern,"candidates":candidates,"unregistered":unregistered}))
    }
}
