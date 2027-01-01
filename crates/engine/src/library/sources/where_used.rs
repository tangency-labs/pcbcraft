//! Exact, on-demand reverse lookup over the current project's authored records.
use super::{Catalog, Key, Kind, inventory::Inventory, updates};
use crate::{
    CommandError, Project, Session,
    library::parts::{ModelBinding, Reference},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

/// Maximum caller-selected inputs in one saved-project query, including duplicates.
pub const MAX_PROJECT_PATHS: usize = 8;
/// UTF-8 byte limit for each explicit path.
pub const MAX_PATH_BYTES: usize = 4096;

/// Advertise the bounded explicit list; the native host additionally validates path semantics.
pub(crate) fn path_schema() -> Value {
    json!({"type":"array","minItems":1,"maxItems":MAX_PROJECT_PATHS,"items":{"type":"string","minLength":1,"maxLength":MAX_PATH_BYTES}})
}

/// Reject empty, oversized or non-string lists before the native host can perform I/O.
pub(crate) fn validate_path_list(value: &Value) -> Result<(), &'static str> {
    if value.as_array().is_some_and(|paths| {
        (1..=MAX_PROJECT_PATHS).contains(&paths.len())
            && paths.iter().all(|path| path.as_str().is_some_and(|s| (1..=MAX_PATH_BYTES).contains(&s.len()) && !s.chars().any(char::is_control)))
    }) {
        Ok(())
    } else {
        Err("requires 1–8 nonempty path strings, at most 4096 UTF-8 bytes each, with no control characters")
    }
}

/// Parse the same exact immutable address for open and saved project queries.
pub fn key_from_params(params: &Value) -> Result<Key, CommandError> {
    let command = crate::command(super::WHERE_USED).ok_or_else(|| CommandError::Unavailable("The where-used command is unavailable".into()))?;
    crate::check_params(command, params)?;
    let key = Key {
        library: params["library"].as_str().unwrap_or_default().into(),
        kind: serde_json::from_value(params["kind"].clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?,
        id: params["definition"].as_str().unwrap_or_default().into(),
        revision: params["definition_revision"].as_u64().and_then(|value| u32::try_from(value).ok()).unwrap_or_default(),
    };
    Ok(key)
}

/// Validate a typed query from a host that already owns the exact key (such as Library Preview).
pub fn validate_key(key: &Key) -> Result<(), CommandError> {
    super::super::check_id(&key.library).and_then(|()| super::super::check_id(&key.id)).map_err(CommandError::InvalidParams)?;
    if key.revision == 0 {
        return Err(CommandError::InvalidParams("Definition references require a positive revision.".into()));
    }
    Ok(())
}

/// An exact item query, including the source comparison at the time of inspection.
#[derive(Debug, Serialize)]
pub struct Report {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub catalog_generation: u64,
    pub item: Key,
    pub all_revisions: bool,
    pub revision_info: Option<Value>,
    /// `None` means the loaded sources cannot establish whether this is the newest revision.
    pub newest_revision: Option<bool>,
    pub instances: Vec<Instance>,
}

/// One logical instance, regardless of unit count or matching assignment and placement.
/// A footprint retained after schematic deletion keeps the former instance ID and designator.
#[derive(Debug, Serialize)]
pub struct Instance {
    /// Actual revision of the matching relationship, not necessarily the selected revision.
    pub definition_revision: u32,
    /// Empty for a board-only placement, whose address is in `board.footprint`.
    pub part_instance: String,
    pub reference: Option<String>,
    pub part: Option<Reference>,
    /// The exact queried footprint is the instance's desired package.
    pub assigned: bool,
    /// The desired package is logical intent only because the component is excluded from the board.
    /// A real retained placement, if any, is still reported separately in `board`.
    pub assignment_excluded: bool,
    pub board: Option<BoardUse>,
}

/// Board-local use. An assigned package may not have been placed yet.
#[derive(Debug, Serialize)]
pub struct BoardUse {
    pub id: uuid::Uuid,
    pub name: String,
    pub footprint: Option<String>,
    pub pending_removal: bool,
}

impl Session {
    /// Report actual uses of one exact native revision without editing the project or catalog.
    /// Both the library preview and the catalog command use this projection. An absent item
    /// has no uses; opening a project and supplying a valid immutable address are required.
    pub fn library_where_used(&self, key: &Key) -> Result<Report, CommandError> {
        self.library_item_uses(key, false)
    }

    /// Retain the selected address for source comparison even when expanding the revision scope.
    pub fn library_item_uses(&self, key: &Key, all_revisions: bool) -> Result<Report, CommandError> {
        let project = self.project().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        validate_key(key)?;
        inspect(project, self.libraries(), self.revision(), key, all_revisions).map_err(CommandError::InvalidParams)
    }
}

/// Reuse the revision provider's source/conflict rules once, not once per instance.
/// Inventory defines the broader saved closure; only the live relationships below are uses.
fn inspect(project: &Project, catalog: &Catalog, revision: u64, key: &Key, all_revisions: bool) -> Result<Report, String> {
    let inventory = Inventory::from_project(project)?;
    let revision_info = inventory.item(key).or_else(|| catalog.item(key).ok()).map(|item| updates::inspect_revision(&inventory, item, catalog));
    let newest_revision = match revision_info.as_ref().and_then(|info| info["status"].as_str()) {
        Some("Matches source") => Some(true),
        Some("Update available") => Some(false),
        _ => None,
    };
    Ok(Report {
        project: project.id(),
        revision,
        catalog_generation: catalog.generation(),
        item: key.clone(),
        revision_info,
        newest_revision,
        all_revisions,
        instances: instances(project, key, all_revisions),
    })
}

/// List the instances in `project` that use `key`, walking components once and physical
/// placements once. With `all_revisions` false, only the exact address matches, including its
/// revision. With `all_revisions` true, every revision of the same kind, library and ID matches,
/// and each row reports the revision it uses in `definition_revision`.
///
/// Footprint assignments and placements merge by component ordinal and revision, so a component
/// assigned one matching revision while its placement keeps another gives two rows. Other kinds
/// give one row per component, and each matching board-only footprint has its own row. Geometry,
/// pad mappings and net snapshots are not resolved.
pub fn instances(project: &Project, key: &Key, all_revisions: bool) -> Vec<Instance> {
    let matching = |library: &str, id: &str, revision: u32| {
        (library == key.library && id == key.id && (all_revisions || revision == key.revision)).then_some(revision)
    };
    let board = project.boards().next(); // This project model registers at most one physical board.
    let assignments = project.package_assignments();
    let mut uses = BTreeMap::new();
    let mut board_only_uses = Vec::new();
    for component in project.components() {
        let ordinal = component.ordinal;
        let selection = component.part.as_ref();
        let used = match key.kind {
            Kind::Footprint => assignments.get(&ordinal).and_then(|a| matching(&a.library, &a.definition, a.definition_revision)),
            Kind::Symbol => matching(&component.definition.library, &component.definition.id, component.definition.revision()),
            Kind::Part => selection.and_then(|part| {
                let item = &part.resolved.definition;
                matching(&item.library, &item.id, item.revision)
            }),
            Kind::Category => match selection {
                Some(part) => part.resolved.category.as_ref().and_then(|item| matching(&item.library, &item.id, item.revision)),
                None => component.definition.category.as_ref().and_then(|binding| {
                    let item = &binding.definition;
                    matching(&item.library, &item.id, item.revision)
                }),
            },
            Kind::ManufacturerPart => {
                selection.and_then(|part| part.manufacturer.as_ref()).and_then(|item| matching(&item.library, &item.id, item.revision))
            }
            Kind::Model => {
                let package = selection.and_then(|part| part.resolved.definition.packages.get(part.package.as_ref()?));
                match package.and_then(|package| package.model.as_ref()) {
                    Some(ModelBinding::Library { definition, .. }) => matching(&definition.library, &definition.id, definition.revision),
                    Some(ModelBinding::NoBody {}) | None => None,
                }
            }
        };
        if let Some(revision) = used {
            let assigned = key.kind == Kind::Footprint;
            let mut row = instance(project, ordinal, revision);
            row.assigned = assigned;
            row.assignment_excluded = assigned && !project.component_is_board_eligible(ordinal);
            if assigned && !row.assignment_excluded {
                row.board =
                    board.map(|board| BoardUse { id: board.target.board, name: board.name().into(), footprint: None, pending_removal: false });
            }
            // A retained placement can still use an older revision than the assignment.
            uses.insert((ordinal, if assigned { revision } else { 0 }), row);
        }
    }
    if let Some(board) = board {
        for footprint in project.board.footprints() {
            let board_use = || BoardUse {
                id: board.target.board,
                name: board.name().into(),
                footprint: Some(format!("footprint-{}", footprint.id)),
                pending_removal: footprint.pending_removal(project),
            };
            let row = if key.kind == Kind::Footprint {
                if footprint.library.as_deref().and_then(|library| matching(library, &footprint.definition, footprint.definition_revision)).is_none()
                {
                    continue;
                }
                if let Some(reference) = &footprint.board_reference {
                    board_only_uses.push(Instance {
                        definition_revision: footprint.definition_revision,
                        part_instance: String::new(),
                        reference: Some(reference.clone()),
                        part: None,
                        assigned: false,
                        assignment_excluded: false,
                        board: Some(board_use()),
                    });
                    continue;
                }
                uses.entry((footprint.component, footprint.definition_revision))
                    .or_insert_with(|| instance(project, footprint.component, footprint.definition_revision))
            } else if let Some(row) = uses.get_mut(&(footprint.component, 0)) {
                row
            } else {
                continue;
            };
            row.board = Some(board_use());
        }
    }
    uses.into_values().chain(board_only_uses).collect()
}

/// Use the schematic designator when present and the accepted board designator for a retained
/// placement. Do not present an accepted placement as a newly selected part or assignment.
fn instance(project: &Project, ordinal: u64, definition_revision: u32) -> Instance {
    let component = project.components.get(&ordinal);
    let reference = component
        .map(|component| component.reference())
        .or_else(|| project.board.baseline.as_ref()?.components.get(&ordinal).map(|component| component.reference.as_str()));
    Instance {
        definition_revision,
        part_instance: format!("component-{ordinal}"),
        reference: reference.map(str::to_owned),
        part: component.and_then(|component| component.part.as_ref()).map(|part| part.resolved.definition.reference()),
        assigned: false,
        assignment_excluded: false,
        board: None,
    }
}
