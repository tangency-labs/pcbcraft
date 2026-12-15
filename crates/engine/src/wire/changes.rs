//! Wire identity changes reported by `schematic.draw_wire`, so a client can chain edits on the
//! wires it created or split without inspecting the whole project.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::{Value, json};

use super::Lineage;
use crate::{CommandError, DRAW_WIRE, Project, Session, schematic::Point};

/// One wire after the edit: its ID and its drawn route from its first to its last endpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WirePiece {
    pub wire: String,
    pub route: Vec<Point>,
}

/// One wire of the sheet before the edit that no longer exists as it was and whose route is now
/// drawn, at least in part, by wires descending from it: pieces cut from it, or a wire that
/// healing merged it into. `into` lists those wires with their current routes. A wire that
/// keeps its ID appears both as `wire` and first in `into`. A piece may be another older wire
/// that absorbed part of this one while keeping its own ID; that wire is also reported, in
/// `changed` or `split`, only when its own endpoints or route change. With healing off, a newly
/// drawn wire is never a piece, even where it overlaps the old route. With healing on, a drawn
/// leg that deduplication keeps in place of an overlapping run of an older wire takes that
/// wire's lineage and is reported as one of its pieces.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WireSplit {
    pub wire: String,
    pub into: Vec<WirePiece>,
}

/// How one edit changed the addressed sheet's wires, each list in ascending wire ID order.
/// `created` holds new wires that descend from no changed older wire, such as the drawn
/// route (less any leg healing kept in place of an older wire's run, see [`WireSplit`]); `split` the older wires now drawn by other wires descending from them; `changed`
/// older wires kept under their ID with a different route or endpoints and no other
/// descendant; and `removed` the IDs of older wires that are gone without a descendant. Wires
/// after the edit are reported with their routes, so a client can pick the piece under its
/// next join point without inspecting the project.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct WireChanges {
    pub created: Vec<WirePiece>,
    pub split: Vec<WireSplit>,
    pub changed: Vec<WirePiece>,
    pub removed: Vec<String>,
}

/// Whether `p` lies on the axis-aligned leg from `a` to `b`, ends included.
#[cfg(test)]
fn on_leg(p: Point, a: Point, b: Point) -> bool {
    (a.x_nm == b.x_nm && p.x_nm == a.x_nm && (a.y_nm.min(b.y_nm)..=a.y_nm.max(b.y_nm)).contains(&p.y_nm))
        || (a.y_nm == b.y_nm && p.y_nm == a.y_nm && (a.x_nm.min(b.x_nm)..=a.x_nm.max(b.x_nm)).contains(&p.x_nm))
}

/// Compare the same sheet before and after one edit. `before` and `after` must be views of one
/// sheet (see `Project::for_sheet`), and `lineage` must come from the edit that turned `before`
/// into `after` (see [`Lineage`]); identities, not geometry, decide what each wire is, so a new
/// wire overlapping an old route is still reported as created unless healing kept it in place
/// of that route's run (see [`WireSplit`]). An older wire whose endpoints
/// and route are unchanged is not reported. Each changed older wire is reported once: in
/// `split` when any other wire after the edit descends from it, in `changed` when it is its
/// own only descendant, and in `removed` when nothing descends from it. Every wire after the
/// edit that is new or changed appears with its current route in `created`, `changed` or some
/// `into`.
pub(crate) fn wire_changes(before: &Project, after: &Project, lineage: &Lineage) -> WireChanges {
    let routes = |project: &Project| -> BTreeMap<u64, _> {
        project.wires.iter().map(|wire| (wire.ordinal(), (wire.endpoints(), project.wire_path(wire)))).collect()
    };
    let (old, new) = (routes(before), routes(after));
    let id = |ordinal: u64| format!("wire-{ordinal}");
    let piece = |ordinal: u64| WirePiece { wire: id(ordinal), route: new.get(&ordinal).map(|(_, route)| route.clone()).unwrap_or_default() };
    let altered: BTreeSet<u64> = old
        .iter()
        .filter(|&(ordinal, (endpoints, route))| !new.get(ordinal).is_some_and(|(ends, path)| ends == endpoints && path == route))
        .map(|(&ordinal, _)| ordinal)
        .collect();
    let mut changes = WireChanges::default();
    // Every wire after the edit, filed under each altered older wire it descends from.
    let mut descendants = BTreeMap::<u64, Vec<u64>>::new();
    for &ordinal in new.keys() {
        let sources: Vec<u64> = lineage.sources(ordinal).into_iter().filter(|source| altered.contains(source)).collect();
        if sources.is_empty() && !old.contains_key(&ordinal) {
            changes.created.push(piece(ordinal));
        }
        for source in sources {
            descendants.entry(source).or_default().push(ordinal);
        }
    }
    for ordinal in altered {
        match descendants.remove(&ordinal).unwrap_or_default().as_slice() {
            [] => changes.removed.push(id(ordinal)),
            [only] if *only == ordinal => changes.changed.push(piece(ordinal)),
            pieces => {
                // The wire keeping this ID comes first, then the others in ascending order.
                let kept = pieces.contains(&ordinal).then_some(ordinal);
                let into = kept.into_iter().chain(pieces.iter().copied().filter(|&p| p != ordinal)).map(piece).collect();
                changes.split.push(WireSplit { wire: id(ordinal), into });
            }
        }
    }
    changes
}

impl Session {
    /// Run `schematic.draw_wire` as [`Self::apply`] does and add `wire_changes` (see
    /// [`wire_changes`]) for the addressed sheet to the reply: the full project inspection when
    /// `inspect` is true, otherwise `{"revision"}`. The sheet is snapshotted before the edit and
    /// the edit's wire lineage is taken from the committed draw; a refused edit returns its
    /// error and changes nothing. `wire_changes` is null only when the sheet cannot be resolved
    /// before or after the edit, which a committed edit rules out.
    pub(crate) fn draw_wire_with_changes(&mut self, params: &Value, inspect: bool) -> Result<Value, CommandError> {
        let sheet = params.get("sheet").and_then(Value::as_str);
        let before = self.project.as_ref().and_then(|project| {
            let target = project.resolve_sheet(sheet).ok()?;
            Some((target, project.for_sheet(target)?))
        });
        self.wire_lineage = None;
        let revision = self.apply(DRAW_WIRE, params)?;
        let lineage = self.wire_lineage.take().unwrap_or_default();
        let changes = before.and_then(|(target, before)| Some(wire_changes(&before, &self.project.as_ref()?.for_sheet(target)?, &lineage)));
        let mut reply = if inspect { self.inspect() } else { json!({"revision": revision}) };
        reply["wire_changes"] = json!(changes);
        Ok(reply)
    }
}

#[cfg(test)]
mod tests;
