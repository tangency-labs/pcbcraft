//! Placement findings from the adopted lifecycle policy. They advise; they never refuse a placement.

use super::{Assessments, Key, Reference};
use crate::{CommandError, PartInstance, Project, Session, library::sources::Kind};
use serde::Serialize;
use serde_json::{Value, json};
use std::{ops::Bound, sync::Arc};

/// List informational and warning findings for adopted revisions in use.
pub const FINDINGS: &str = "project.lifecycle_findings";
/// One finding kind for a placed revision in a state that needs attention, whatever decided the state.
pub const PLACED_REVISION_STATE: &str = "placed_revision_state";

/// Where the state of the placed revision came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StateSource {
    /// A publisher assertion adopted into the project, read through the project policy.
    LifecycleAssessment,
}

/// Draft is visible during inspection but never triggers a placement warning.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
}

/// A placed part instance and the exact revision assessed by the project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PlacedRevisionState {
    pub kind: &'static str,
    pub severity: Severity,
    pub instance: String,
    pub reference: String,
    pub revision: Key,
    pub state: String,
    pub state_source: StateSource,
    pub assertion: Reference,
}

/// Ordinary new placements, excluding additional units, paste, and changes to an existing part.
pub fn is_advised_placement(id: &str) -> bool {
    matches!(id, crate::PLACE_SYMBOL | crate::PLACE_RESISTOR | crate::part_instances::PLACE_PART)
}

#[cfg(test)]
std::thread_local! {
    pub(super) static ADVISORY_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static COMPONENT_ITERATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Count actual component iterator visits, including ordinal-only scans before finding extraction.
#[cfg(test)]
pub(crate) fn count_component_iteration() {
    COMPONENT_ITERATIONS.with(|count| count.set(count.get() + 1));
}

/// Check only this instance's exact reusable part (if selected) and symbol, in that order.
fn revision_states<'a>(lifecycle: &'a Assessments, part: &'a PartInstance) -> impl Iterator<Item = PlacedRevisionState> + 'a {
    #[cfg(test)]
    ADVISORY_VISITS.with(|count| count.set(count.get() + 1));
    let symbol = &part.definition;
    let reusable = part.part.as_ref().map(|selection| {
        let definition = &selection.resolved.definition;
        Key { library: definition.library.clone(), kind: Kind::Part, id: definition.id.clone(), revision: definition.revision }
    });
    reusable
        .into_iter()
        .chain(std::iter::once(Key { library: symbol.library.clone(), kind: Kind::Symbol, id: symbol.id.clone(), revision: symbol.revision() }))
        .filter_map(move |revision| {
            let (assertion, severity) = lifecycle.finding(&revision)?;
            Some(PlacedRevisionState {
                severity,
                kind: PLACED_REVISION_STATE,
                instance: part.id(),
                reference: part.reference().into(),
                state: assertion.state.clone(),
                state_source: StateSource::LifecycleAssessment,
                assertion: assertion.address.clone(),
                revision,
            })
        })
}

impl Project {
    /// Resolve a committed ordinal in the component map, without traversing other placements.
    pub(crate) fn new_placement_states(&self, ordinal: u64) -> Vec<PlacedRevisionState> {
        if !self.lifecycle.warns_on_placement() {
            return Vec::new();
        }
        self.components
            .get(&ordinal)
            .into_iter()
            .flat_map(|part| self.component_lifecycle_findings(part))
            .filter(|row| row.severity == Severity::Warning)
            .collect()
    }

    /// Inspect one placed component without reading a library or scanning other components.
    pub fn component_lifecycle_findings<'a>(&'a self, part: &'a PartInstance) -> impl Iterator<Item = PlacedRevisionState> + 'a {
        revision_states(&self.lifecycle, part)
    }

    /// Drain the same placement batches for synchronous command clients.
    pub(crate) fn placed_revision_states(self: &Arc<Self>) -> Vec<PlacedRevisionState> {
        let mut findings = Vec::new();
        PlacementReport::new(self.clone()).step(usize::MAX, |finding| findings.push(finding));
        findings
    }
}

/// An on-demand report over an immutable project, independently discardable between batches.
#[derive(Debug)]
pub struct PlacementReport {
    source: Arc<Project>,
    after: Bound<u64>,
    remaining: usize,
}

impl PlacementReport {
    /// Draft findings are available even when the project enables no placement warnings.
    pub fn new(source: Arc<Project>) -> Self {
        let remaining = if source.lifecycle.has_findings() { source.components.len() } else { 0 };
        Self { source, after: Bound::Unbounded, remaining }
    }

    /// Visit at most `budget` component rows, emitting at most two findings per row, in component
    /// order. Return the number actually visited and whether the immutable report is complete.
    pub fn step(&mut self, budget: usize, mut emit: impl FnMut(PlacedRevisionState)) -> (usize, bool) {
        let visited = budget.min(self.remaining);
        if visited != 0 {
            for (&id, part) in self.source.components.range((self.after, Bound::Unbounded)).take(visited) {
                #[cfg(test)]
                count_component_iteration();
                revision_states(&self.source.lifecycle, part).for_each(&mut emit);
                self.after = Bound::Excluded(id);
            }
            self.remaining -= visited;
        }
        (visited, self.remaining == 0)
    }
}

impl Session {
    /// Report placed parts under the current policy without editing them or needing live sources.
    pub(crate) fn lifecycle_findings(&self, params: &Value) -> Result<Value, CommandError> {
        crate::check_params(&super::COMMANDS[3], params)?;
        let project = self.project.clone().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        Ok(json!({"project":project.id(),"revision":self.revision(),"findings":project.placed_revision_states()}))
    }
}
