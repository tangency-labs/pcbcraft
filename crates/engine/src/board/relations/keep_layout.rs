//! Keep layout: a turn of a part by 90, 180 or 270 degrees turns its whole dimension-connected
//! group (the parts tied to it by driving and edge-to-edge dimensions) rigidly with it, and turns
//! the driving dimensions inside the group so each keeps measuring the same pair: horizontal and
//! vertical swap on a quarter turn, and the signed value follows the new direction. A turn by
//! another angle, or one that a dimension from the board origin holds (it would change, or a
//! turned dimension would set the same axis), is refused with the dimension named. A group without a driving dimension is left to Least movement.

use super::{
    Kind, Relation,
    catalog::{self, Axis},
    follow::{ends, place, projection},
    transaction::reason,
};
use crate::{CommandError, Project, schematic::Point};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    sync::Arc,
};

/// Turn the group of each part the edit turned (same side, new rotation) rigidly with that turn,
/// about where the edit put the part, and turn the group's driving dimensions on `next`. Parts
/// the edit placed stay where it put them. The group's parts join `placed` and its rows leave
/// `rows`, so the Least movement pass that follows keeps only the other dimensions. A turn the
/// group's origin dimensions hold (changed, or their axis set again by a turned row) is refused.
pub(super) fn turn_groups(
    before: &Project,
    next: &mut Project,
    rows: &mut Vec<&Relation>,
    placed: &mut BTreeSet<u64>,
    moved: &mut BTreeSet<u64>,
) -> Result<(), CommandError> {
    let mut turned_rows = Vec::new();
    for id in placed.clone() {
        let (Some(old), Some(new)) = (catalog::footprint(&before.board, id), catalog::footprint(&next.board, id)) else { continue };
        if old.rotation == new.rotation || old.bottom != new.bottom {
            continue;
        }
        let (members, links) = group(rows, id);
        let Some(first) = links.iter().find(|row| row.sets().is_some()) else { continue };
        let turn = (new.rotation + 360 - old.rotation) % 360;
        if turn % 90 != 0 {
            return Err(reason(
                "quarter_turns_only",
                &format!(
                    "Keep layout turns dimension {} with its parts only by 90, 180 or 270 degrees. Turn by a quarter turn, or choose Least movement.",
                    first.id
                ),
                json!({"id":first.id}),
            ));
        }
        let held_by_origin = |row: &Relation| {
            reason(
                "held_by_origin",
                &format!("Dimension {} holds this group to the board origin, so the group cannot turn. Edit or delete the dimension first.", row.id),
                json!({"id":row.id}),
            )
        };
        let (from, to) = (Point { x_nm: old.x_nm, y_nm: old.y_nm }, Point { x_nm: new.x_nm, y_nm: new.y_nm });
        let carry = |at: Point| {
            let (dx, dy) = crate::board::rotate(at.x_nm - from.x_nm, at.y_nm - from.y_nm, turn);
            Point { x_nm: to.x_nm + dx, y_nm: to.y_nm + dy }
        };
        for (&member, row) in members.iter().filter(|(member, _)| !placed.contains(member)) {
            let Some(part) = catalog::footprint(&before.board, member) else { continue };
            let at = carry(Point { x_nm: part.x_nm, y_nm: part.y_nm });
            place(before, next, member, row, |f| (f.x_nm, f.y_nm, f.rotation) = (at.x_nm, at.y_nm, (part.rotation + turn) % 360))?;
            moved.insert(member);
        }
        for row in links.iter().filter(|row| row.sets().is_some()) {
            let Some(kept) = projection(before, row) else { continue };
            if ends(row)[0].is_none() {
                // The board origin does not turn: the dimension holds only if the turn keeps it.
                if projection(next, row) != Some(kept) {
                    return Err(held_by_origin(row));
                }
                continue;
            }
            let (turned, sign) = turned(row, turn, carry);
            if projection(next, &turned) != Some(kept * sign) {
                return Err(reason(
                    "held_by_dimension",
                    &format!("Dimension {} is between parts this edit places apart. Move them together, or edit the dimension first.", row.id),
                    json!({"id":row.id}),
                ));
            }
            turned_rows.push(turned);
        }
        // A quarter turn swaps axes: a turned row must not set the axis an origin row sets.
        let origin_held = links.iter().filter(|row| ends(row)[0].is_none() && row.sets().is_some());
        if let Some(row) = origin_held.into_iter().find(|row| turned_rows.iter().any(|t| t.sets() == row.sets() && ends(t)[1] == ends(row)[1])) {
            return Err(held_by_origin(row));
        }
        placed.extend(members.keys());
        rows.retain(|row| !links.iter().any(|link| link.id == row.id));
    }
    if let Some(relations) = Arc::make_mut(&mut next.board).relations.as_mut().filter(|_| !turned_rows.is_empty()) {
        for row in &mut Arc::make_mut(relations).relations {
            if let Some(turned) = turned_rows.iter().find(|turned| turned.id == row.id) {
                *row = turned.clone();
            }
        }
    }
    Ok(())
}

impl crate::board::view::BoardView<'_> {
    /// Whether a turn on this board keeps the layout (Keep layout) instead of Least movement.
    pub fn keeps_layout(self) -> bool {
        self.project().board.dimension_follow == super::Follow::KeepLayout
    }
}

/// The parts tied to `start` through live driving and edge-to-edge rows, each with the row that
/// reached it (`start` itself is not listed), and every such row touching the group, in stored
/// order. The board origin is not a part, so the walk stops there.
fn group<'a>(rows: &[&'a Relation], start: u64) -> (BTreeMap<u64, &'a Relation>, Vec<&'a Relation>) {
    let links = |row: &&&Relation| row.sets().is_some() || row.kind == Kind::Gap;
    let mut members = BTreeMap::new();
    let mut queue = vec![start];
    while let Some(id) = queue.pop() {
        for row in rows.iter().filter(links).filter(|row| ends(row).contains(&Some(id))) {
            for other in ends(row).into_iter().flatten().filter(|&other| other != start) {
                if let Entry::Vacant(slot) = members.entry(other) {
                    slot.insert(*row);
                    queue.push(other);
                }
            }
        }
    }
    let touching =
        rows.iter().filter(links).filter(|row| ends(row).into_iter().flatten().any(|id| id == start || members.contains_key(&id))).copied().collect();
    (members, touching)
}

/// `row` turned by a quarter-turn multiple `turn`: the axis its value lies on after the turn
/// (a horizontal row becomes vertical on a quarter turn), its side multiplied by the turn's
/// sign on that axis, and its label carried with the parts. Returns the row and that sign.
fn turned(row: &Relation, turn: u16, carry: impl Fn(Point) -> Point) -> (Relation, i64) {
    let (x, y) = if row.kind.driving_axis() == Some(Axis::X) { crate::board::rotate(1, 0, turn) } else { crate::board::rotate(0, 1, turn) };
    let (kind, sign) = if x != 0 { (Kind::Horizontal, x) } else { (Kind::Vertical, y) };
    let mut turned = row.clone();
    turned.kind = kind;
    turned.side = row.side.map(|side| if sign < 0 { -side } else { side });
    turned.label = row.label.map(carry);
    (turned, sign)
}
