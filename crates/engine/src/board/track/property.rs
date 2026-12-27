//! `pcb.set_property`: one property set to one value over an explicit list of tracks and vias.
//!
//! The edit joins the shared copper preparation, so preview and apply run the same revision, lock,
//! geometry, short and relation checks as the commands that change one kind of copper.
use super::*;

/// Set one property on every addressed track or via.
pub const SET_PROPERTY: &str = "pcb.set_property";

/// The properties `pcb.set_property` accepts, as named by board inspection.
pub(crate) const NAMES: [&str; 4] = ["width_nm", "diameter_nm", "drill_nm", "locked"];

/// Only a lock edit can keep active teardrops without regenerating copper.
pub(super) fn is_lock_edit(command: &str, params: &Value) -> bool {
    command == SET_PROPERTY && params["property"] == "locked"
}

/// Schema of `value`: nanometers for a size, a boolean for `locked`. Which one a property takes,
/// and the tighter via limits, are checked when the property is known.
pub(crate) fn value_schema() -> Value {
    json!({"oneOf":[{"type":"integer","minimum":MIN_WIDTH_NM,"maximum":MAX_WIDTH_NM},{"type":"boolean"}]})
}

/// Whether `value` fits [`value_schema`].
pub(crate) fn valid_value(value: &Value) -> bool {
    value.is_boolean() || value.as_i64().is_some_and(|nm| (MIN_WIDTH_NM..=MAX_WIDTH_NM).contains(&nm))
}

/// A resolved field in the candidate's track or via slice, with its typed replacement.
enum Edit {
    Width(usize, i64),
    Diameter(usize, i64),
    Drill(usize, i64),
    TrackLock(usize, bool),
    ViaLock(usize, bool),
}

/// Resolve the whole selection before enforcing its cap. Count unchanged objects too, but
/// include only changes in the detailed report and only resized copper in the short check.
pub(super) fn set(
    project: &Project,
    tracks: &mut [Track],
    vias: &mut [Via],
    params: &Value,
    added: &mut BTreeSet<Uuid>,
) -> Result<Value, CommandError> {
    let property: String = param(params, "property")?;
    let value = &params["value"];
    let size = || value.as_i64().ok_or_else(|| CommandError::InvalidParams(format!("`{property}` takes an integer number of nanometers")));
    let flag = || value.as_bool().ok_or_else(|| CommandError::InvalidParams("`locked` takes true or false".into()));
    let mut seen = BTreeSet::new();
    let ids: Vec<Uuid> = param(params, "ids")?;
    let matched = ids.len();
    let mut edits = Vec::with_capacity(matched);
    for id in ids {
        if !seen.insert(id) {
            return Err(CommandError::InvalidParams(format!("{id} is listed more than once")));
        }
        let track = tracks.binary_search_by_key(&id, |track| track.id).ok();
        let via = vias.binary_search_by_key(&id, |via| via.id).ok();
        let edit = match (property.as_str(), track, via) {
            ("width_nm", Some(i), _) => Edit::Width(i, size()?),
            ("diameter_nm", _, Some(i)) => Edit::Diameter(i, size()?),
            ("drill_nm", _, Some(i)) => Edit::Drill(i, size()?),
            ("locked", Some(i), _) => Edit::TrackLock(i, flag()?),
            ("locked", _, Some(i)) => Edit::ViaLock(i, flag()?),
            (_, None, None) => return Err(CommandError::NotFound(format!("{id} is not a straight track or via on this board"))),
            (_, track, _) => {
                let kind = if track.is_some() { "track" } else { "via" };
                return Err(CommandError::InvalidParams(format!("{id} is a {kind}, which has no `{property}`")));
            }
        };
        edits.push((id, edit));
    }
    if let Some(max_objects) = params["max_objects"].as_u64().map(|n| n as usize)
        && matched > max_objects
    {
        return Err(CommandError::PropertyCap { matched, max_objects });
    }
    let mut changes = Vec::new();
    for (id, edit) in edits {
        let invalid = |message: String| CommandError::InvalidParams(format!("{id}: {message}"));
        let old = match edit {
            Edit::Width(i, nm) => {
                let old = std::mem::replace(&mut tracks[i].width_nm, nm);
                tracks[i].validate().map_err(invalid)?;
                json!(old)
            }
            Edit::Diameter(i, nm) => {
                let old = std::mem::replace(&mut vias[i].diameter_nm, nm);
                vias[i].validate().map_err(invalid)?;
                json!(old)
            }
            Edit::Drill(i, nm) => {
                let old = std::mem::replace(&mut vias[i].drill_nm, nm);
                vias[i].validate().map_err(invalid)?;
                json!(old)
            }
            Edit::TrackLock(i, locked) => json!(std::mem::replace(&mut tracks[i].locked, locked)),
            Edit::ViaLock(i, locked) => json!(std::mem::replace(&mut vias[i].locked, locked)),
        };
        if old != *value {
            changes.push(json!({"id": id, "old": old, "new": value}));
            if property != "locked" {
                added.insert(id);
            }
        }
    }
    let board = project.resolve_board(params.get("board").and_then(Value::as_str))?.board;
    let dry_run = params["dry_run"].as_bool() == Some(true);
    let changed = changes.len();
    Ok(json!({
        "set_property": {"board": board, "property": property, "changes": changes, "dry_run": dry_run},
        "property_edit": {"matched": matched, "changed": changed, "already_ok": matched - changed, "refused": 0}
    }))
}

impl Session {
    /// Set one property over the listed tracks and vias through the shared copper preparation and
    /// return `{revision, set_property, property_edit}`. The edit is one undo step; a dry run, an edit that
    /// changes nothing and a refusal leave revision and history alone.
    pub(crate) fn set_property(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_copper_edit(SET_PROPERTY, params)?;
        while !job.step(usize::MAX) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Property preparation returned no result.".into()))?;
        self.commit_copper_edit_with_report(prepared)?.1.ok_or_else(|| CommandError::Unavailable("Property preparation returned no report.".into()))
    }
}

#[cfg(test)]
mod tests;
