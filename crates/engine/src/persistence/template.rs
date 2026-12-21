//! Start a new project from a saved one, which serves as its template.

use super::{ENTRY_POINT, decode_documents, encode_documents, prepare_opened};
use crate::{Project, Session, board::view::legacy_board_id, parameters::Parameters};
use serde_json::{Value, json};
use std::sync::Arc;

/// Copy `template` into an independent project called `name`, with its own project ID, and set
/// the project parameters in `parameters`. The template itself is only read.
///
/// Every saved reference that names the template's project, such as a net address, names the new
/// project instead. IDs of sheets, parts and board objects identify them within one project, so
/// they stay as they are, and so does user text such as a parameter value that holds the
/// template's ID. The copy has no history and no saved location.
///
/// # Errors
/// Returns a message when the template cannot be written or read back, or when the name or a
/// parameter is refused by the same checks as **Rename** and **Parameters**.
pub fn start_from_template(template: &Arc<Project>, name: &str, parameters: &Parameters) -> Result<Arc<Project>, String> {
    let id = crate::fresh_id().map_err(|error| error.to_string())?;
    let copy = with_id(template, id)?;
    let mut session = Session::default();
    session.open_snapshot(prepare_opened(copy)?);
    session.apply("project.rename", &json!({"name":name})).map_err(|error| error.to_string())?;
    for (parameter, value) in parameters {
        let params = json!({"scope":"project","name":parameter,"value":value,"expected_revision":session.revision()});
        session.apply(crate::parameters::SET, &params).map_err(|error| error.to_string())?;
    }
    session.snapshot().ok_or_else(|| "The template has no project.".to_owned())
}

/// Saved field names whose string value is a project or board identity: the `project` of a net
/// anchor, net address, net-class target or board baseline, and the `board` of a baseline,
/// instance document or output recipe.
const IDENTITY_FIELDS: [&str; 2] = ["project", "board"];

/// Saved objects keyed by names the user chooses, whose values are the user's text: project,
/// sheet and simulation `parameters`, and the component `fields` an assembly variant overrides.
/// A parameter called `project` is text like any other, so these are never searched.
const USER_MAPS: [&str; 2] = ["parameters", "fields"];

/// Old and new spellings of the IDs that move with the project.
type Swaps = [(String, String); 2];

/// Write the project's documents with another project ID and read them back, so that the copy
/// passes the same validation as an opened file. A board from before boards had stored IDs has
/// an ID derived from the project's, so references to that one change with it.
///
/// Each JSON document is parsed and only its identity positions change (see
/// [`remap_identities`]); a document without one keeps its bytes. Text that merely contains or
/// equals the ID, such as a parameter value `source:<ID>` or the bare ID, is kept as written. So
/// are document paths: a layout root or board folder that spells the ID is a storage name, and
/// its path must still match the registered one. A rewritten document is compact JSON with
/// sorted keys; reading does not depend on layout or key order, and the first save writes the
/// copy in the native form.
///
/// # Errors
/// Returns a message when the project cannot be encoded or read back, or when a `.json`
/// document is not one JSON value.
fn with_id(project: &Arc<Project>, id: uuid::Uuid) -> Result<Arc<Project>, String> {
    let swaps: Swaps =
        [(project.id(), id), (legacy_board_id(project.id()), legacy_board_id(id))].map(|(old, new)| (old.to_string(), new.to_string()));
    let mut documents = encode_documents(Arc::clone(project))?;
    for (path, bytes) in &mut documents {
        if !path.ends_with(".json") {
            continue;
        }
        let mut document: Value = serde_json::from_slice(bytes).map_err(|error| format!("{path}: {error}"))?;
        if remap_identities(&mut document, path == ENTRY_POINT, &swaps) {
            *bytes = serde_json::to_vec(&document).map_err(|error| format!("{path}: {error}"))?;
        }
    }
    decode_documents(&documents)
}

/// Replace each old ID in an identity position of one saved `document` with its new spelling,
/// and return whether anything changed. The identity positions are:
///
/// - in the entry point (`entry_point`), the project's own `id` and the `id` of each registered
///   board in `boards`, and board selectors in project design rules;
/// - anywhere, a field named in [`IDENTITY_FIELDS`] and the `id` of a net `scope`, which is the
///   project's for schematic and system nets and the board's for board nets.
///
/// Every other string, every object key and everything under a [`USER_MAPS`] field stays as
/// written, even when it equals an old ID: the `id` of a sheet or variant document is its own.
fn remap_identities(document: &mut Value, entry_point: bool, swaps: &Swaps) -> bool {
    let mut changed = false;
    if entry_point && let Value::Object(fields) = &mut *document {
        changed |= fields.get_mut("id").is_some_and(|id| swap(id, swaps));
        if let Some(Value::Array(rules)) = fields.get_mut("design_rules").and_then(|record| record.get_mut("rules")) {
            let (old_board, new_board) = &swaps[1];
            for rule in rules {
                if let Some(Value::Array(boards)) = rule.pointer_mut("/scope/boards") {
                    for board in boards {
                        if board.as_str() == Some(old_board.as_str()) {
                            *board = Value::String(new_board.clone());
                            changed = true;
                        }
                    }
                }
            }
        }
        if let Some(Value::Array(boards)) = fields.get_mut("boards") {
            for board in boards {
                changed |= board.get_mut("id").is_some_and(|id| swap(id, swaps));
            }
        }
    }
    remap_nested(document, swaps) | changed
}

/// Walk `value` for [`remap_identities`]: swap identity fields and scope IDs, skip user maps and
/// descend into everything else. Returns whether anything changed.
fn remap_nested(value: &mut Value, swaps: &Swaps) -> bool {
    match value {
        Value::Array(items) => items.iter_mut().fold(false, |changed, item| remap_nested(item, swaps) | changed),
        Value::Object(fields) => fields.iter_mut().fold(false, |changed, (key, field)| {
            let key = key.as_str();
            if USER_MAPS.contains(&key) {
                return changed;
            }
            let here = match key {
                "scope" => field.get_mut("id").is_some_and(|id| swap(id, swaps)),
                _ => IDENTITY_FIELDS.contains(&key) && swap(field, swaps),
            };
            here | remap_nested(field, swaps) | changed
        }),
        _ => false,
    }
}

/// Replace `value` with the new spelling when it is a string equal to an old ID, and return
/// whether it was. Any other value is left alone.
fn swap(value: &mut Value, swaps: &Swaps) -> bool {
    let Value::String(text) = value else { return false };
    let Some((_, new)) = swaps.iter().find(|(old, _)| old.as_str() == text.as_str()) else { return false };
    new.clone_into(text);
    true
}

#[cfg(test)]
mod tests;
