//! Start a new project from a saved one, which serves as its template.

use super::{decode_documents, encode_documents, prepare_opened};
use crate::{Project, Session, board::view::legacy_board_id, parameters::Parameters};
use serde_json::json;
use std::sync::Arc;

/// Copy `template` into an independent project called `name`, with its own project ID, and set
/// the project parameters in `parameters`. The template itself is only read.
///
/// Every saved reference that names the template's project, such as a net address, names the new
/// project instead. IDs of sheets, parts and board objects identify them within one project, so
/// they stay as they are. The copy has no history and no saved location.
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

/// Write the project's documents with another project ID and read them back, so that the copy
/// passes the same validation as an opened file. A board from before boards had stored IDs has
/// an ID derived from the project's, so references to that one change with it.
///
/// Identity references are saved as JSON strings that hold the ID alone, so only such strings and
/// object keys change. Text that merely contains the ID, such as a parameter value
/// `source:<ID>`, is kept as written.
fn with_id(project: &Arc<Project>, id: uuid::Uuid) -> Result<Arc<Project>, String> {
    let swaps = [(project.id(), id), (legacy_board_id(project.id()), legacy_board_id(id))].map(|(old, new)| (old.to_string(), new.to_string()));
    let mut documents = encode_documents(Arc::clone(project))?;
    for (path, bytes) in &mut documents {
        if !path.ends_with(".json") {
            continue;
        }
        let mut text = std::str::from_utf8(bytes).map_err(|error| format!("{path}: {error}"))?.to_owned();
        for (old, new) in &swaps {
            text = replace_id_strings(&text, old, new);
        }
        *bytes = text.into_bytes();
    }
    let documents = documents.into_iter().map(|(path, bytes)| (swaps.iter().fold(path, |path, (old, new)| path.replace(old, new)), bytes)).collect();
    decode_documents(&documents)
}

/// Replace every JSON string token of `json` whose whole content is `old` with `new`. A match
/// counts only when its opening quote is not escaped, which in valid JSON makes it the start of a
/// string: an escaped quote belongs to the text of a longer string, as in `"a\"<ID>"`. IDs need
/// no escaping, so the token is spelled the same in every document.
fn replace_id_strings(json: &str, old: &str, new: &str) -> String {
    let token = format!("\"{old}\"");
    let mut replaced = String::with_capacity(json.len());
    let mut kept = 0;
    for (at, _) in json.match_indices(&token) {
        let escapes = json[..at].bytes().rev().take_while(|byte| *byte == b'\\').count();
        if escapes % 2 == 0 {
            replaced.push_str(&json[kept..at]);
            replaced.push('"');
            replaced.push_str(new);
            replaced.push('"');
            kept = at + token.len();
        }
    }
    replaced.push_str(&json[kept..]);
    replaced
}

#[cfg(test)]
mod tests;
