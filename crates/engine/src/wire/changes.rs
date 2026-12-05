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
/// drawn by other wires: `into` lists every new wire that lies wholly on the old route. A wire
/// that keeps its ID appears both as `wire` and first in `into`, with its current route, which
/// may be shorter than the old route or extend beyond it.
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
#[cfg(test)]
fn on_leg(p: Point, a: Point, b: Point) -> bool {
    (a.x_nm == b.x_nm && p.x_nm == a.x_nm && (a.y_nm.min(b.y_nm)..=a.y_nm.max(b.y_nm)).contains(&p.y_nm))
        || (a.y_nm == b.y_nm && p.y_nm == a.y_nm && (a.x_nm.min(b.x_nm)..=a.x_nm.max(b.x_nm)).contains(&p.x_nm))
}

/// Whether the whole leg from `a` to `b` is covered by the collinear legs of `route`. The
/// covering intervals are merged in order, so a route that leaves the line and comes back
/// leaves a gap and the leg is not covered. A leg that is neither horizontal nor vertical is
/// never covered, because routes are orthogonal.
fn leg_covered(a: Point, b: Point, route: &[Point]) -> bool {
    let horizontal = a.y_nm == b.y_nm;
    if !horizontal && a.x_nm != b.x_nm {
        return false;
    }
    // A point as (the line it is on, its position along that line).
    let split = |p: Point| if horizontal { (p.y_nm, p.x_nm) } else { (p.x_nm, p.y_nm) };
    let ((line, from), (_, to)) = (split(a), split(b));
    let (lo, hi) = (from.min(to), from.max(to));
    let mut spans: Vec<(i64, i64)> = route
        .windows(2)
        .filter_map(|leg| {
            let ((l0, s0), (l1, s1)) = (split(leg[0]), split(leg[1]));
            (l0 == line && l1 == line).then_some((s0.min(s1), s0.max(s1)))
        })
        .collect();
    spans.sort_unstable();
    let mut reached = None;
    for (start, end) in spans {
        match reached {
            None if start <= lo && end >= lo => reached = Some(end),
            Some(far) if start <= far => reached = Some(far.max(end)),
            _ => {}
        }
    }
    reached.is_some_and(|far| far >= hi)
}

/// Whether every leg of `piece` is wholly covered by `route` (see [`leg_covered`]). Both are
/// orthogonal polylines, so this holds for each piece cut from the route. An empty route, from
/// an endpoint that no longer resolves, contains nothing, and neither does a one-point piece.
fn lies_on(piece: &[Point], route: &[Point]) -> bool {
    piece.len() >= 2 && piece.windows(2).all(|leg| leg_covered(leg[0], leg[1], route))
}

/// Compare the same sheet before and after one edit. `before` and `after` must be views of one
/// sheet (see `Project::for_sheet`). An older wire whose endpoints and route are unchanged is not
/// reported. A new wire lying wholly on the old route of a changed wire counts as one of its
/// pieces, not as created, so a T-join reports the split wire's old ID and the IDs that
/// replaced it. Every new wire and every changed wire that still exists is reported with its
/// current route: a changed wire keeping its ID is listed first in its own `into` when new
/// pieces lie on its old route, and in `changed` when none do.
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
        // New wires on the old route are its pieces. When there are any, a wire keeping this ID
        // is listed with them, with its current route, even when healing extended it past the
        // old route; otherwise it is reported in `changed`.
        let added: Vec<u64> = new
            .iter()
            .filter(|(candidate, (_, path))| !old.contains_key(candidate) && lies_on(path, route))
            .map(|(&candidate, _)| candidate)
            .collect();
        match (kept.is_some(), added.is_empty()) {
            (true, true) => changes.changed.push(piece(ordinal)),
            (false, true) => changes.removed.push(id(ordinal)),
            (kept, false) => {
                pieces_of_older.extend(added.iter().copied());
                let into = kept.then_some(ordinal).into_iter().chain(added).map(piece).collect();
                changes.split.push(WireSplit { wire: id(ordinal), into });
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
