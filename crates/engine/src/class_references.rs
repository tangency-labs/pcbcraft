//! References that protect class intent from removal. Scoped rule records can extend this
//! vocabulary without changing either catalog or introducing a second membership store.

use crate::{CommandError, Project, Session, net_classes, nets::NetAddress, part_groups::part_instance_address};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// A record that explicitly uses a net class or part group, in deterministic record order.
/// Net records include retained history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClassReference {
    NetAssignment { address: NetAddress },
    PartMembership { part_instance: String },
}

impl ClassReference {
    /// The referencing record's readable identity; names never substitute for this address.
    pub fn record_id(&self) -> String {
        match self {
            Self::NetAssignment { address } => address.net.to_string(),
            Self::PartMembership { part_instance } => part_instance.clone(),
        }
    }
}

/// Validated removal intent. References are collected only for preview or a protection refusal,
/// never as a disposable result on a real rebind. This is not a simulated edit candidate.
pub(crate) struct ClassRemoval {
    pub source: Uuid,
    pub replacement: Option<Uuid>,
    pub references: Vec<ClassReference>,
}

impl Session {
    /// Validate removal against the open source without entering the edit lifecycle. A preview
    /// checks its revision, source and optional destination, not eventual candidate validation.
    /// Successful and refused reads preserve the open project and all history.
    pub(crate) fn prepare_class_removal(&self, command: &str, params: &Value) -> Result<ClassRemoval, CommandError> {
        self.validate_project_command(command, params)?;
        self.check_revision(params)?;
        let project = self.open_project()?;
        let net = command == net_classes::REMOVE;
        let source: Uuid = serde_json::from_value(params[if net { "class" } else { "group" }].clone())
            .map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        let exists = |id| if net { project.net_classes.get(id).is_some() } else { project.part_groups.get(id).is_some() };
        if !exists(source) {
            return Err(if net {
                CommandError::NotFound("Unknown net class.".into())
            } else {
                CommandError::InvalidParams("Unknown part group.".into())
            });
        }
        let replacement: Option<Uuid> = params
            .get("rebind")
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
            .map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        if replacement.is_some_and(|id| id == source || !exists(id)) {
            return Err(CommandError::InvalidParams(
                if net { "Choose a different existing replacement class." } else { "Choose a different existing replacement group." }.into(),
            ));
        }
        let preview = params["dry_run"].as_bool() == Some(true);
        let references = if preview || replacement.is_none() {
            if net { project.net_class_references(source) } else { project.part_group_references(source) }
        } else {
            Vec::new()
        };
        if !preview && replacement.is_none() && !references.is_empty() {
            return Err(CommandError::ClassReferenced {
                message: if net {
                    "The class has current or retained net assignments; explicitly rebind it before removal."
                } else {
                    "The part group still has members; remove them from the group first or explicitly rebind it before removal."
                }
                .into(),
                references,
            });
        }
        Ok(ClassRemoval { source, replacement, references })
    }
}

impl Project {
    /// Collect each current or retained net record with authored references to this class once.
    pub fn net_class_references(&self, class: Uuid) -> Vec<ClassReference> {
        self.net_registry
            .records
            .iter()
            .filter(|record| record.class_bindings.iter().any(|binding| binding.class == class))
            .map(|record| ClassReference::NetAssignment { address: NetAddress { project: self.id(), scope: self.net_scope(), net: record.id } })
            .collect()
    }

    /// Collect the part-instance records whose explicit memberships reference this group.
    /// Future scoped-rule references belong here rather than in individual command adapters.
    pub fn part_group_references(&self, group: Uuid) -> Vec<ClassReference> {
        self.part_group_memberships
            .referencing_parts(group)
            .map(|part_instance| ClassReference::PartMembership { part_instance: part_instance_address(part_instance) })
            .collect()
    }
}
