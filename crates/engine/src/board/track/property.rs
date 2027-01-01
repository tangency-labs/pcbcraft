//! `pcb.set_property`: one property set to one value over tracks and vias selected by `ids` or a
//! board object `query`.
//!
//! The edit joins the shared copper preparation, so preview and apply run the same revision, lock,
//! geometry, short and relation checks as the commands that change one kind of copper.
use super::*;
use crate::board::query::{self, ObjectKind};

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

#[derive(Clone, Copy)]
enum TypedValue {
    Size(i64),
    Flag(bool),
}

/// Resolve `width_nm` on straight tracks, `diameter_nm` or `drill_nm` on vias, and `locked` on either.
/// `None` means no supplied index supports the property and value type, not that the value is unchanged.
fn resolve_edit(property: &str, typed: TypedValue, track: Option<usize>, via: Option<usize>) -> Option<Edit> {
    match (property, typed, track, via) {
        ("width_nm", TypedValue::Size(nm), Some(i), _) => Some(Edit::Width(i, nm)),
        ("diameter_nm", TypedValue::Size(nm), _, Some(i)) => Some(Edit::Diameter(i, nm)),
        ("drill_nm", TypedValue::Size(nm), _, Some(i)) => Some(Edit::Drill(i, nm)),
        ("locked", TypedValue::Flag(locked), Some(i), _) => Some(Edit::TrackLock(i, locked)),
        ("locked", TypedValue::Flag(locked), _, Some(i)) => Some(Edit::ViaLock(i, locked)),
        _ => None,
    }
}

/// Map syntax and binding failures to `InvalidParams`, preserving byte offsets. A missing board
/// is `NotFound`; unsupported geometry or active teardrops make the query `Unavailable`.
fn query_error(error: query::Error) -> CommandError {
    use query::Error;
    match error {
        Error::Syntax(_) | Error::UnknownValue { .. } | Error::AmbiguousValue { .. } | Error::UnsupportedPredicate { .. } => {
            CommandError::InvalidParams(error.to_string())
        }
        Error::UnknownBoard => CommandError::NotFound(error.to_string()),
        Error::UnsupportedGeometry | Error::UnsupportedTeardrops => CommandError::Unavailable(error.to_string()),
    }
}

/// Reject the whole selection as `InvalidParams`, counting only incompatible matches by kind
/// and suggesting a `kind` filter for the requested property.
fn unsupported_kinds_error(property: &str, tracks: usize, arcs: usize, vias: usize) -> CommandError {
    let mut parts = Vec::new();
    for (count, singular, plural) in [(tracks, "track", "tracks"), (arcs, "arc", "arcs"), (vias, "via", "vias")] {
        if count > 0 {
            parts.push(format!("{count} {}", if count == 1 { singular } else { plural }));
        }
    }
    let matched = match parts.as_slice() {
        [one] => one.clone(),
        [first, second] => format!("{first} and {second}"),
        _ => parts.join(", "),
    };
    let (applies_to, hint) = match property {
        "width_nm" => ("straight tracks", "add kind = \"track\""),
        "diameter_nm" | "drill_nm" => ("vias", "add kind = \"via\""),
        "locked" => ("straight tracks and vias", "add kind != \"arc\""),
        _ => ("supported copper objects", "filter by kind"),
    };
    CommandError::InvalidParams(format!("the query matched {matched}; `{property}` applies only to {applies_to} — {hint}"))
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
    let typed = match property.as_str() {
        "width_nm" | "diameter_nm" | "drill_nm" => {
            let nm = value.as_i64().ok_or_else(|| CommandError::InvalidParams(format!("`{property}` takes an integer number of nanometers")))?;
            TypedValue::Size(nm)
        }
        "locked" => TypedValue::Flag(value.as_bool().ok_or_else(|| CommandError::InvalidParams("`locked` takes true or false".into()))?),
        _ => return Err(CommandError::InvalidParams("`property` must be width_nm, diameter_nm, drill_nm or locked".into())),
    };
    let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
    let (has_ids, has_query) = (params.get("ids").is_some(), params.get("query").is_some());
    if has_ids == has_query {
        return Err(CommandError::InvalidParams("`pcb.set_property` needs either `ids` or `query`, not both".into()));
    }
    let edits = if has_ids {
        let mut seen = BTreeSet::new();
        let ids: Vec<Uuid> = param(params, "ids")?;
        let mut edits = Vec::with_capacity(ids.len());
        for id in ids {
            if !seen.insert(id) {
                return Err(CommandError::InvalidParams(format!("{id} is listed more than once")));
            }
            let track = tracks.binary_search_by_key(&id, |track| track.id).ok();
            let via = vias.binary_search_by_key(&id, |via| via.id).ok();
            let edit = match resolve_edit(&property, typed, track, via) {
                Some(edit) => edit,
                None if track.is_none() && via.is_none() => {
                    return Err(CommandError::NotFound(format!("{id} is not a straight track or via on this board")));
                }
                None => {
                    let kind = if track.is_some() { "track" } else { "via" };
                    return Err(CommandError::InvalidParams(format!("{id} is a {kind}, which has no `{property}`")));
                }
            };
            edits.push((id, edit));
        }
        edits
    } else {
        let text: String = param(params, "query")?;
        let matches = query::evaluate(project, target, &text).map_err(query_error)?;
        let (mut unsupported_tracks, mut unsupported_arcs, mut unsupported_vias) = (0usize, 0usize, 0usize);
        let mut edits = Vec::with_capacity(matches.len());
        for matched in matches {
            match matched.kind {
                ObjectKind::Track => {
                    let index = tracks
                        .binary_search_by_key(&matched.id, |track| track.id)
                        .map_err(|_| CommandError::Unavailable("matched track missing from board".into()))?;
                    if let Some(edit) = resolve_edit(&property, typed, Some(index), None) {
                        edits.push((matched.id, edit));
                    } else {
                        unsupported_tracks += 1;
                    }
                }
                ObjectKind::Via => {
                    let index = vias
                        .binary_search_by_key(&matched.id, |via| via.id)
                        .map_err(|_| CommandError::Unavailable("matched via missing from board".into()))?;
                    if let Some(edit) = resolve_edit(&property, typed, None, Some(index)) {
                        edits.push((matched.id, edit));
                    } else {
                        unsupported_vias += 1;
                    }
                }
                ObjectKind::Arc => unsupported_arcs += 1,
            }
        }
        if unsupported_tracks > 0 || unsupported_arcs > 0 || unsupported_vias > 0 {
            return Err(unsupported_kinds_error(&property, unsupported_tracks, unsupported_arcs, unsupported_vias));
        }
        edits
    };
    let matched = edits.len();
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
    let dry_run = params["dry_run"].as_bool() == Some(true);
    let changed = changes.len();
    Ok(json!({
        "set_property": {"board": target.board, "property": property, "changes": changes, "dry_run": dry_run},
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
