//! Wire identity changes reported by `schematic.draw_wire`, so a client can chain edits on the
//! wires it created or split without inspecting the whole project.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::{Value, json};

use crate::{CommandError, DRAW_WIRE, Project, Session, schematic::Point};

/// One wire after the edit: its ID and its drawn route from its first to its last endpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WirePiece {
    pub wire: String,
    pub route: Vec<Point>,
}

/// One wire of the sheet before the edit that no longer exists as it was and whose route is now
/// drawn by other wires: `into` lists every wire that lies on the old route. A wire keeping its
/// ID while losing part of its route appears both as `wire` and in `into`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WireSplit {
    pub wire: String,
    pub into: Vec<WirePiece>,
}

/// How one edit changed the addressed sheet's wires, each list in ascending wire ID order.
/// `created` holds new wires that are not pieces of an older one, `split` the older wires now
/// drawn as pieces, `changed` older wires kept under their ID with a different route or
/// endpoints, and `removed` the IDs of older wires that are gone without a piece on their old
/// route. Wires after the edit are reported with their routes, so a client can pick the piece
/// under its next join point without inspecting the project.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct WireChanges {
    pub created: Vec<WirePiece>,
    pub split: Vec<WireSplit>,
    pub changed: Vec<WirePiece>,
    pub removed: Vec<String>,
}

/// Whether `p` lies on the axis-aligned leg from `a` to `b`, ends included.
fn on_leg(p: Point, a: Point, b: Point) -> bool {
    (a.x_nm == b.x_nm && p.x_nm == a.x_nm && (a.y_nm.min(b.y_nm)..=a.y_nm.max(b.y_nm)).contains(&p.y_nm))
        || (a.y_nm == b.y_nm && p.y_nm == a.y_nm && (a.x_nm.min(b.x_nm)..=a.x_nm.max(b.x_nm)).contains(&p.x_nm))
}

/// Whether every corner of `piece` and the middle of each of its legs lie on `route`. Both are
/// orthogonal polylines, so this holds for each piece cut from the route. An empty route, from
/// an endpoint that no longer resolves, contains nothing.
fn lies_on(piece: &[Point], route: &[Point]) -> bool {
    let on_route = |p: Point| route.windows(2).any(|leg| on_leg(p, leg[0], leg[1]));
    !piece.is_empty()
        && piece.iter().all(|&p| on_route(p))
        && piece.windows(2).all(|leg| on_route(Point { x_nm: (leg[0].x_nm + leg[1].x_nm) / 2, y_nm: (leg[0].y_nm + leg[1].y_nm) / 2 }))
}

/// Compare the same sheet before and after one edit. `before` and `after` must be views of one
/// sheet (see `Project::for_sheet`). An older wire whose endpoints and route are unchanged is not
/// reported. A new wire lying on the old route of a changed wire counts as one of its pieces,
/// not as created, so a T-join reports the split wire's old ID and the IDs that replaced it.
pub fn wire_changes(before: &Project, after: &Project) -> WireChanges {
    let routes = |project: &Project| -> BTreeMap<u64, _> {
        project.wires.iter().map(|wire| (wire.ordinal(), (wire.endpoints(), project.wire_path(wire)))).collect()
    };
    let (old, new) = (routes(before), routes(after));
    let id = |ordinal: u64| format!("wire-{ordinal}");
    let piece = |ordinal: u64| WirePiece { wire: id(ordinal), route: new.get(&ordinal).map(|(_, route)| route.clone()).unwrap_or_default() };
    let mut changes = WireChanges::default();
    let mut pieces_of_older = BTreeSet::new();
    for (&ordinal, (endpoints, route)) in &old {
        let kept = new.get(&ordinal);
        if kept.is_some_and(|(ends, path)| ends == endpoints && path == route) {
            continue;
        }
        let pieces: Vec<u64> = new
            .iter()
            .filter(|(candidate, (_, path))| (**candidate == ordinal || !old.contains_key(candidate)) && lies_on(path, route))
            .map(|(&candidate, _)| candidate)
            .collect();
        match (kept.is_some(), pieces.as_slice()) {
            (true, [only]) if *only == ordinal => changes.changed.push(piece(ordinal)),
            (true, []) => changes.changed.push(piece(ordinal)),
            (false, []) => changes.removed.push(id(ordinal)),
            _ => {
                pieces_of_older.extend(pieces.iter().copied());
                changes.split.push(WireSplit { wire: id(ordinal), into: pieces.into_iter().map(piece).collect() });
            }
        }
    }
    changes.created = new.keys().filter(|ordinal| !old.contains_key(ordinal) && !pieces_of_older.contains(ordinal)).map(|&o| piece(o)).collect();
    changes
}

impl Session {
    /// Run `schematic.draw_wire` as [`Self::apply`] does and add `wire_changes` (see
    /// [`wire_changes`]) for the addressed sheet to the reply: the full project inspection when
    /// `inspect` is true, otherwise `{"revision"}`. The sheet is snapshotted before the edit; a
    /// refused edit returns its error and changes nothing. `wire_changes` is null only when the
    /// sheet cannot be resolved before or after the edit, which a committed edit rules out.
    pub(crate) fn draw_wire_with_changes(&mut self, params: &Value, inspect: bool) -> Result<Value, CommandError> {
        let sheet = params.get("sheet").and_then(Value::as_str);
        let before = self.project.as_ref().and_then(|project| {
            let target = project.resolve_sheet(sheet).ok()?;
            Some((target, project.for_sheet(target)?))
        });
        let revision = self.apply(DRAW_WIRE, params)?;
        let changes = before.and_then(|(target, before)| Some(wire_changes(&before, &self.project.as_ref()?.for_sheet(target)?)));
        let mut reply = if inspect { self.inspect() } else { json!({"revision": revision}) };
        reply["wire_changes"] = json!(changes);
        Ok(reply)
    }
}

#[cfg(test)]
mod tests;
