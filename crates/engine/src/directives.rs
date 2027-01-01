//! Schematic declarations, not effective board rules. Targets are persistent net identities in
//! the owning project. A retired identity remains readable, never followed by name or successor.

use crate::{CommandError, Project, Session, design_rules, net_classes::Property, nets::State};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;

/// Replace all schematic requests in the inspected project.
pub const SET: &str = "schematic.set_directives";

/// Maximum number of declarations in a project.
pub const MAX_DIRECTIVES: usize = 1024;
/// Maximum number of entries sharing a source net and directive identity.
pub const MAX_ENTRIES: usize = 16;

/// One authored requirement. A pair's positive member is the directive's target net.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Entry {
    /// Dimensional rule using the same units and value limits as a project design rule.
    Rule {
        #[serde(deserialize_with = "design_rules::rule_kind")]
        property: Property,
        value_nm: i64,
        priority: u32,
    },
    /// Requested membership in an existing project net class.
    Class { class: Uuid },
    /// Requested differential relationship and edge-to-edge separation, not a created pair.
    Pair { negative: Uuid, name: String, gap_nm: i64 },
    /// Required reference conductor, not evidence of connected or filled copper.
    Reference { net: Uuid },
}

/// Stable project-local identity, schematic target and ordered authored intent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Directive {
    pub id: Uuid,
    pub net: Uuid,
    pub entries: Vec<Entry>,
    /// An authored target split or merged since review, even if its UUID survived.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub topology_changed: bool,
}

impl<'de> Deserialize<'de> for Directive {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(transparent)]
        struct NamedEntry(#[serde(deserialize_with = "design_rules::object")] Entry);
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            id: Uuid,
            net: Uuid,
            entries: Vec<NamedEntry>,
            #[serde(default)]
            topology_changed: bool,
        }
        let Raw { id, net, entries, topology_changed } = design_rules::object(deserializer)?;
        Ok(Self { id, net, entries: entries.into_iter().map(|entry| entry.0).collect(), topology_changed })
    }
}

impl Directive {
    /// Yield every persistent net UUID referenced by this directive: the subject net followed by
    /// any differential-pair negative net and reference net.
    pub(crate) fn targets(&self) -> impl Iterator<Item = Uuid> + '_ {
        std::iter::once(self.net).chain(self.entries.iter().filter_map(|entry| match entry {
            Entry::Pair { negative, .. } => Some(*negative),
            Entry::Reference { net } => Some(*net),
            _ => None,
        }))
    }

    /// Inactive targets need explicit reconciliation. Even a live target does not imply that
    /// the requirement has been applied or electrically verified.
    pub fn has_inactive_target(&self, project: &Project) -> bool {
        self.targets().any(|net| !project.net_registry.canonical_record(net).is_some_and(|r| matches!(r.state, State::Active {})))
    }

    /// Existing relationships remain authoritative. A request can precede assignment, but
    /// cannot silently override different membership, polarity, name or pending pair review.
    pub fn needs_review(&self, project: &Project) -> bool {
        if self.topology_changed || self.has_inactive_target(project) {
            return true;
        }
        self.entries.iter().any(|entry| match entry {
            Entry::Class { class } => project
                .net_registry
                .canonical_record(self.net)
                .is_some_and(|record| !record.class_bindings.is_empty() && !record.class_bindings.iter().any(|binding| binding.class == *class)),
            Entry::Pair { negative, name, .. } => project.differential_pairs().iter().any(|pair| {
                let members = [pair.positive, pair.negative];
                (members.contains(&self.net) || members.contains(negative))
                    && (pair.positive != self.net
                        || pair.negative != *negative
                        || pair.name != *name
                        || !matches!(pair.state, crate::nets::PairState::Active {}))
            }),
            Entry::Reference { .. } | Entry::Rule { .. } => false,
        })
    }

    /// Validate directive identity, entry count, per-entry ranges and uniqueness, and that every
    /// referenced net and class exists in `project`. Existing inactive nets remain valid so
    /// historical declarations stay readable until reviewed.
    fn validate(&self, project: &Project) -> Result<(), String> {
        if self.id.is_nil() || self.entries.is_empty() || self.entries.len() > MAX_ENTRIES {
            return Err(format!("A schematic directive requires a non-nil UUID and 1 to {MAX_ENTRIES} entries."));
        }
        if let Some(net) = self.targets().find(|net| project.net_registry.canonical_record(*net).is_none()) {
            return Err(format!("Directive {} names unknown net {net}.", self.id));
        }
        let mut properties = BTreeSet::new();
        let mut classes = BTreeSet::new();
        let mut pair = None;
        let mut reference = None;
        for entry in &self.entries {
            match entry {
                Entry::Rule { property, value_nm, .. } => {
                    design_rules::validate_value(*property, *value_nm)?;
                    if !properties.insert(property) {
                        return Err(format!("Repeated {} in directive {}.", property.as_str(), self.id));
                    }
                }
                Entry::Class { class } => {
                    if !classes.insert(class) || project.net_classes().get(*class).is_none() {
                        return Err(format!("Repeated or unknown class {class} in directive {}.", self.id));
                    }
                }
                Entry::Pair { name, negative, gap_nm } => {
                    crate::named_catalog::validate_name("pair", name)?;
                    if pair.replace(*negative).is_some() || *negative == self.net || !(1..=Property::ClearanceNm.range().1).contains(gap_nm) {
                        return Err(format!("Invalid pair members, gap or repeated pair in directive {}.", self.id));
                    }
                }
                Entry::Reference { net } => {
                    if reference.replace(*net).is_some() || *net == self.net {
                        return Err(format!("Repeated or self reference in directive {}.", self.id));
                    }
                }
            }
        }
        if pair.is_some() && pair == reference {
            return Err(format!("Directive {} uses a pair member as its reference.", self.id));
        }
        Ok(())
    }
}

/// Validate a project's schematic directives: at most [`MAX_DIRECTIVES`] records in strictly
/// increasing UUID order, each valid against `project`.
pub(crate) fn validate(project: &Project, directives: &[Directive]) -> Result<(), String> {
    if directives.len() > MAX_DIRECTIVES || directives.windows(2).any(|d| d[0].id >= d[1].id) {
        return Err(format!("List at most {MAX_DIRECTIVES} schematic directives in strictly increasing UUID order."));
    }
    for directive in directives {
        directive.validate(project)?;
    }
    Ok(())
}

impl Project {
    /// Authored schematic intent, independent of board update or electrical qualification.
    pub fn schematic_directives(&self) -> &[Directive] {
        &self.schematic_directives
    }
}

/// Authoring schema shares the design-rule ranges and the native record's closed variants.
pub(crate) fn schema() -> Value {
    let id = crate::non_nil_uuid_schema();
    let (property, dimension, ranges) = design_rules::dimension_schema("property");
    let rule = json!({"type":"object","additionalProperties":false,"required":["kind","property","value_nm","priority"],
        "properties":{"kind":{"const":"rule"},"property":property,"value_nm":dimension,"priority":{"type":"integer","minimum":0,"maximum":u32::MAX}},
        "allOf":ranges});
    json!({"type":"array","maxItems":MAX_DIRECTIVES,"items":{
        "type":"object","additionalProperties":false,"required":["id","net","entries"],
        "properties":{"id":id,"net":id,"topology_changed":{"type":"boolean"},
        "entries":{"type":"array","minItems":1,"maxItems":MAX_ENTRIES,"items":{"oneOf":[rule,
            {"type":"object","additionalProperties":false,"required":["kind","class"],"properties":{"kind":{"const":"class"},"class":id}},
            {"type":"object","additionalProperties":false,"required":["kind","negative","name","gap_nm"],"properties":{
                "kind":{"const":"pair"},"negative":id,"name":{"type":"string","minLength":1,"maxLength":crate::nets::MAX_PAIR_NAME_CHARS},
                "gap_nm":{"type":"integer","minimum":1,"maximum":Property::ClearanceNm.range().1}}},
            {"type":"object","additionalProperties":false,"required":["kind","net"],"properties":{"kind":{"const":"reference"},"net":id}}
        ]}}}
    }})
}

impl Session {
    /// Decode the command through the same record codec used for reopening projects.
    pub(crate) fn edit_directives(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = serde_json::from_value(params["project"].clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
        let list = serde_json::from_value(params["directives"].clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
        self.set_schematic_directives(project, self.revision(), list)
    }

    /// Replace the project's schematic declarations in one undo step. Keep unchanged historical
    /// declarations during other edits, but don't author new intent against inactive nets.
    ///
    /// # Errors
    /// Reject stale project snapshots, invalid records and unresolved new targets.
    pub fn set_schematic_directives(&mut self, project_id: Uuid, expected_revision: u64, mut directives: Vec<Directive>) -> Result<(), CommandError> {
        if self.scope() == crate::SessionScope::ReadOnly {
            return Err(CommandError::OutOfScope { command: SET });
        }
        let project = self.open_project()?;
        if project.id() != project_id || self.revision() != expected_revision {
            return Err(CommandError::StaleRevision { current: self.revision() });
        }
        directives.sort_by_key(|d| d.id);
        validate(project, &directives).map_err(CommandError::InvalidParams)?;
        let old = project.schematic_directives();
        if old == directives {
            return Ok(());
        }
        for directive in &directives {
            if directive.has_inactive_target(project) && !old.binary_search_by_key(&directive.id, |d| d.id).is_ok_and(|i| old[i] == *directive) {
                return Err(CommandError::InvalidParams(format!("Directive {} requires active net targets.", directive.id)));
            }
        }
        let mut candidate = project.clone();
        candidate.prepare_storage_metadata().map_err(CommandError::InvalidParams)?;
        candidate.schematic_directives = Arc::new(directives);
        let prepared = self.prepare_change(candidate)?;
        self.publish(prepared);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
