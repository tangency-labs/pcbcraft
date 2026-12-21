//! Catalog and membership transactions through the shared command path.
use super::*;
use crate::{CommandError, Session};
use serde_json::{Value, json};
use std::sync::Arc;

/// Read a typed part-instance address. Membership in the current project is checked by the caller.
fn parse_part_instance(value: &Value) -> Result<PartInstanceKey, CommandError> {
    value
        .as_str()
        .and_then(part_instance_key)
        .ok_or_else(|| CommandError::InvalidParams(format!("Expected a part-instance ID such as {}.", part_instance_address(1))))
}

/// Read one group UUID parameter.
fn parse_group(value: &Value) -> Result<Uuid, CommandError> {
    serde_json::from_value(value.clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))
}

/// Report one part instance's memberships with its addressable ID.
fn membership(project: &Project, part_instance: PartInstanceKey) -> Value {
    json!({"part_instance":part_instance_address(part_instance),"groups":project.groups_of_part_instance(part_instance).collect::<Vec<_>>()})
}

impl Project {
    /// Prepare a candidate for group persistence, adopting the current folder and occurrence
    /// metadata when a legacy snapshot is edited. Undo restores the earlier representation.
    fn group_candidate(&self) -> Result<Project, CommandError> {
        let mut candidate = if self.layout.is_none() { self.with_board_folders(".").map_err(CommandError::InvalidParams)? } else { self.clone() };
        if !candidate.has_sheet_occurrences() {
            candidate = candidate.with_sheet_occurrences().map_err(CommandError::InvalidParams)?;
        }
        Ok(candidate)
    }

    /// Build an unpublished candidate. Only matching rows replace their shared group set.
    pub(super) fn removed_group(&self, source: Uuid, replacement: Option<Uuid>, cancelled: impl Fn() -> bool) -> Result<Option<Self>, CommandError> {
        if cancelled() {
            return Ok(None);
        }
        let mut candidate = self.group_candidate()?;
        let catalog = Arc::make_mut(&mut candidate.part_groups);
        catalog.groups.retain(|group| group.id != source);
        catalog.validate().map_err(CommandError::InvalidParams)?;
        if let Some(replacement) = replacement
            && !Arc::make_mut(&mut candidate.part_group_memberships).rebind(source, replacement, cancelled)
        {
            return Ok(None);
        }
        Ok(Some(candidate))
    }
}

impl Session {
    /// Author one atomic part-group catalog transaction. Stale, invalid and no-op requests
    /// publish no catalog or history change. Used groups require an explicit rebind; refusal
    /// lists referencing part instances, and rebind preserves unrelated memberships. Preview
    /// and protection refusal return before copying the catalog or membership index.
    pub(crate) fn edit_part_group(&mut self, command: &str, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let removal = if command == REMOVE { Some(self.prepare_class_removal(command, params)?) } else { None };
        if removal.is_some() && params["dry_run"].as_bool() == Some(true) {
            return Ok(());
        }
        let original = self.open_project()?;
        if let Some(removal) = removal {
            let candidate = original
                .removed_group(removal.source, removal.replacement, || false)?
                .ok_or_else(|| CommandError::Unavailable("Group removal canceled.".into()))?;
            return self.change(candidate);
        }
        let mut catalog = (*original.part_groups).clone();
        let id = if command == CREATE {
            if catalog.groups.len() >= MAX_GROUPS {
                return Err(CommandError::Unavailable("Part-group catalog is full.".into()));
            }
            crate::fresh_id()?
        } else {
            parse_group(&params["group"])?
        };
        let name = params["name"].as_str().ok_or_else(|| CommandError::InvalidParams("Missing group name.".into()))?.to_owned();
        crate::named_catalog::validate_name("group", &name).map_err(CommandError::InvalidParams)?;
        let revision = if command == CREATE {
            1
        } else {
            let previous = catalog.get(id).ok_or_else(|| CommandError::InvalidParams("Unknown part group.".into()))?;
            if previous.name == name {
                return Ok(());
            }
            previous.revision.checked_add(1).ok_or_else(|| CommandError::Unavailable("Group revision exhausted.".into()))?
        };
        catalog.groups.retain(|group| group.id != id);
        catalog.groups.push(PartGroup { id, revision, name });
        catalog.groups.sort_by_key(|group| group.id);
        catalog.validate().map_err(CommandError::InvalidParams)?;
        let mut candidate = original.group_candidate()?;
        candidate.part_groups = Arc::new(catalog);
        self.change(candidate)
    }

    /// Replace one part instance's complete group set in one undo step. An unchanged set is a
    /// no-op; an unknown part instance or group refuses the whole request.
    pub(crate) fn set_part_instance_groups(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let original = self.open_project()?;
        let part_instance = parse_part_instance(&params["part_instance"])?;
        if !original.has_part_instance(part_instance) {
            return Err(CommandError::InvalidParams("Unknown part instance.".into()));
        }
        let groups: BTreeSet<_> = crate::net_classes::parse_set(&params["groups"])?.into_iter().collect();
        if groups.iter().any(|group| original.part_groups.get(*group).is_none()) {
            return Err(CommandError::InvalidParams("Unknown part group.".into()));
        }
        if original.groups_of_part_instance(part_instance).eq(groups.iter().copied()) {
            return Ok(());
        }
        let mut candidate = original.group_candidate()?;
        // The part instance and every group were checked above and the set is sorted and unique;
        // every other set comes unchanged from the valid open snapshot, so nothing else needs a scan.
        Arc::make_mut(&mut candidate.part_group_memberships).replace(part_instance, &groups);
        self.change(candidate)
    }

    /// Return catalog or membership data even when MCP suppresses full project inspection.
    /// Neither query changes the document, its history or its revision.
    pub(crate) fn part_group_query(&self, command: &str, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        if command == INSPECT {
            return Ok(json!({"revision":self.revision(),"part_groups":project.part_groups()}));
        }
        let memberships = if let Some(value) = params.get("part_instance") {
            let part_instance = parse_part_instance(value)?;
            if !project.has_part_instance(part_instance) {
                return Err(CommandError::InvalidParams("Unknown part instance.".into()));
            }
            vec![membership(project, part_instance)]
        } else {
            project.part_group_memberships.part_instances().map(|part_instance| membership(project, part_instance)).collect()
        };
        Ok(json!({"revision":self.revision(),"part_instance_memberships":memberships}))
    }
}
