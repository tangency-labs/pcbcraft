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

/// Set the requested property on each listed track or via of the candidate, collect resized
/// copper in `added` for the short check, and return the command's report. An object that
/// already has the value is neither changed nor reported. The first ID that is repeated, unknown
/// or of a kind without the property refuses the whole edit and is named in the error, as is
/// the first object whose new size is invalid.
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
    let mut changes = Vec::new();
    for id in param::<Vec<Uuid>>(params, "ids")? {
        if !seen.insert(id) {
            return Err(CommandError::InvalidParams(format!("{id} is listed more than once")));
        }
        let track = tracks.binary_search_by_key(&id, |track| track.id).ok().map(|index| &mut tracks[index]);
        let via = vias.binary_search_by_key(&id, |via| via.id).ok().map(|index| &mut vias[index]);
        let invalid = |message: String| CommandError::InvalidParams(format!("{id}: {message}"));
        let old = match (property.as_str(), track, via) {
            ("width_nm", Some(track), _) => {
                let old = std::mem::replace(&mut track.width_nm, size()?);
                track.validate().map_err(invalid)?;
                json!(old)
            }
            ("diameter_nm", _, Some(via)) => {
                let old = std::mem::replace(&mut via.diameter_nm, size()?);
                via.validate().map_err(invalid)?;
                json!(old)
            }
            ("drill_nm", _, Some(via)) => {
                let old = std::mem::replace(&mut via.drill_nm, size()?);
                via.validate().map_err(invalid)?;
                json!(old)
            }
            ("locked", Some(track), _) => json!(std::mem::replace(&mut track.locked, flag()?)),
            ("locked", _, Some(via)) => json!(std::mem::replace(&mut via.locked, flag()?)),
            (_, None, None) => return Err(CommandError::NotFound(format!("{id} is not a straight track or via on this board"))),
            (_, track, _) => {
                let kind = if track.is_some() { "track" } else { "via" };
                return Err(CommandError::InvalidParams(format!("{id} is a {kind}, which has no `{property}`")));
            }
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
    Ok(json!({"set_property": {"board": board, "property": property, "changes": changes, "dry_run": dry_run}}))
}

impl Session {
    /// Set one property over the listed tracks and vias through the shared copper preparation and
    /// return `{revision, set_property}`. The edit is one undo step; a dry run, an edit that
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
