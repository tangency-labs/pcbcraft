//! Turn and move that keep placement dimensions, in closed form with no solver (Least movement).
//! The parts a native move or turn places stay where it puts them. An edge-to-edge partner of a
//! turned part turns with it about the turned part's origin, so the edges stay parallel. Then, on
//! each axis, the parts placed by driving dimensions follow out from those parts so every
//! driving dimension keeps its measure. A dimension from the board origin cannot follow.
//! A canvas drag instead moves the whole dimension-connected group (`dimension_group`) as one
//! selection, so every dimension inside it keeps its measure.

use super::{
    Kind, Relation, State,
    catalog::{self, Axis, Measure},
    transaction::reason,
};
use crate::{CommandError, Project, board::Footprint, schematic::Point};
use serde_json::json;
use std::collections::{BTreeSet, VecDeque};

/// Make the candidate `next` keep the dimensions `before` has, after a native edit placed the
/// `fixed` parts. Returns the other parts it moved, in ID order. A board without live driving
/// or edge-to-edge dimensions changes nothing. Refuses a part held to the board origin
/// (`held_by_origin`), a dimension between two placed parts that the edit changes
/// (`held_by_dimension`), and a locked follower, each with the dimension named. With the board
/// set to Keep layout, a quarter turn first turns the turned part's group (see `keep_layout`).
pub(crate) fn follow(before: &Project, next: &mut Project, fixed: &BTreeSet<u64>) -> Result<BTreeSet<u64>, CommandError> {
    let Some(relations) = before.board.relations.as_deref() else { return Ok(BTreeSet::new()) };
    let mut rows: Vec<&Relation> = relations.relations.iter().filter(|row| matches!(row.state, State::Ok {})).collect();
    let mut placed = fixed.clone();
    let mut moved = BTreeSet::new();
    if before.board.dimension_follow == super::Follow::KeepLayout {
        super::keep_layout::turn_groups(before, next, &mut rows, &mut placed, &mut moved)?;
    }
    turn_partners(before, next, &rows, &mut placed, &mut moved)?;
    for axis in [Axis::X, Axis::Y] {
        hold_axis(before, next, &rows, axis, &placed, &mut moved)?;
    }
    Ok(moved)
}

impl crate::board::view::BoardView<'_> {
    /// The footprints a drag of `footprints` (view ids such as `footprint-7`) moves as one body:
    /// these and every part tied to them, directly or through other parts, by a live driving or
    /// edge-to-edge placement dimension. Moving them together with `pcb.move_items` keeps every
    /// dimension inside the group; a dimension from the board origin still refuses the move
    /// when the move changes it. A board without such dimensions returns `footprints`. A part a
    /// saved dimension names but the board no longer holds is left out.
    pub fn dimension_group(self, footprints: &BTreeSet<String>) -> BTreeSet<String> {
        let mut group = footprints.clone();
        let Some(relations) = self.project().board.relations.as_deref() else { return group };
        let present: BTreeSet<u64> = self.project().board.footprints().iter().map(|f| f.id).collect();
        let pairs: Vec<[Option<u64>; 2]> = relations
            .relations
            .iter()
            .filter(|row| matches!(row.state, State::Ok {}) && (row.sets().is_some() || row.kind == Kind::Gap))
            .map(ends)
            .collect();
        let mut queue: Vec<u64> = footprints.iter().filter_map(|id| crate::schematic::wiring::parse_id(id, "footprint-")).collect();
        while let Some(id) = queue.pop() {
            for pair in &pairs {
                let other = match *pair {
                    [Some(a), Some(b)] if a == id => b,
                    [Some(a), Some(b)] if b == id => a,
                    _ => continue,
                };
                if present.contains(&other) && group.insert(format!("footprint-{other}")) {
                    queue.push(other);
                }
            }
        }
        group
    }
}

/// The native placement of each pick, `None` for the board origin.
pub(super) fn ends(row: &Relation) -> [Option<u64>; 2] {
    [row.refs[0].footprint().map(|(id, _)| id), row.refs[1].footprint().map(|(id, _)| id)]
}

/// Turn every live edge-to-edge partner of a turned part by the same angle, its origin turned
/// about the turned part's origin, then the partners' own partners. A part that changes side
/// or keeps its rotation turns no partner; a part already placed is never turned again.
fn turn_partners(
    before: &Project,
    next: &mut Project,
    rows: &[&Relation],
    placed: &mut BTreeSet<u64>,
    moved: &mut BTreeSet<u64>,
) -> Result<(), CommandError> {
    let mut queue: Vec<u64> = placed.iter().copied().collect();
    while let Some(id) = queue.pop() {
        let (Some(old), Some(new)) = (catalog::footprint(&before.board, id), catalog::footprint(&next.board, id)) else { continue };
        if old.rotation == new.rotation || old.bottom != new.bottom {
            continue;
        }
        let turn = (new.rotation + 360 - old.rotation) % 360;
        let (from, to) = ((old.x_nm, old.y_nm), (new.x_nm, new.y_nm));
        for row in rows.iter().filter(|row| row.kind == Kind::Gap) {
            let partner = match ends(row) {
                [Some(a), Some(b)] if a == id => b,
                [Some(a), Some(b)] if b == id => a,
                _ => continue,
            };
            if !placed.insert(partner) {
                continue;
            }
            let Some(part) = catalog::footprint(&before.board, partner) else { continue };
            let (dx, dy) = crate::board::rotate(part.x_nm - from.0, part.y_nm - from.1, turn);
            let at = Point { x_nm: to.0 + dx, y_nm: to.1 + dy };
            place(before, next, partner, row, |f| (f.x_nm, f.y_nm, f.rotation) = (at.x_nm, at.y_nm, (part.rotation + turn) % 360))?;
            moved.insert(partner);
            queue.push(partner);
        }
    }
    Ok(())
}

/// Keep every driving dimension on `axis`: walk the axis tree out from the `placed` parts and
/// slide each part reached first through a dimension along the axis until that dimension
/// measures what it measured before the edit. A dimension the walk cannot keep refuses the edit.
fn hold_axis(
    before: &Project,
    next: &mut Project,
    rows: &[&Relation],
    axis: Axis,
    placed: &BTreeSet<u64>,
    moved: &mut BTreeSet<u64>,
) -> Result<(), CommandError> {
    let held: Vec<(&Relation, i64)> =
        rows.iter().filter(|row| row.sets() == Some(axis)).filter_map(|row| projection(before, row).map(|kept| (*row, kept))).collect();
    if held.is_empty() {
        return Ok(());
    }
    let mut reached = placed.clone();
    let mut queue: VecDeque<u64> = placed.iter().copied().collect();
    while let Some(id) = queue.pop_front() {
        for &(row, kept) in &held {
            let [anchor, driven] = ends(row);
            let other = if anchor == Some(id) {
                driven
            } else if driven == Some(id) {
                anchor
            } else {
                continue;
            };
            // The board origin never moves; the check below decides whether it holds.
            let Some(other) = other.filter(|other| !reached.contains(other)) else { continue };
            let Some(now) = projection(next, row) else { continue };
            let shift = if Some(other) == driven { kept - now } else { now - kept };
            if shift != 0 {
                place(before, next, other, row, |f| {
                    let coordinate = if axis == Axis::X { &mut f.x_nm } else { &mut f.y_nm };
                    *coordinate = coordinate.saturating_add(shift);
                })?;
                moved.insert(other);
            }
            reached.insert(other);
            queue.push_back(other);
        }
    }
    for &(row, kept) in &held {
        if projection(next, row).is_some_and(|now| now != kept) {
            return Err(if row.refs[0].footprint().is_none() {
                reason(
                    "held_by_origin",
                    &format!(
                        "Dimension {} holds a part to the board origin, so it cannot follow this edit. Edit or delete the dimension first.",
                        row.id
                    ),
                    json!({"id":row.id}),
                )
            } else {
                reason(
                    "held_by_dimension",
                    &format!("Dimension {} is between parts this edit places apart. Move them together, or edit the dimension first.", row.id),
                    json!({"id":row.id}),
                )
            });
        }
    }
    Ok(())
}

/// The live signed projection of `row` on `project`, or `None` when it does not resolve.
pub(super) fn projection(project: &Project, row: &Relation) -> Option<i64> {
    match catalog::live_measure(&catalog::Resolver::new(project), row)? {
        Measure::Projection { signed_nm, .. } => Some(signed_nm),
        _ => None,
    }
}

/// Change follower `id` on the candidate with `edit`, refusing a locked part or a position out
/// of the coordinate range with dimension `row` named, as a driving edit does.
pub(super) fn place(before: &Project, next: &mut Project, id: u64, row: &Relation, edit: impl FnOnce(&mut Footprint)) -> Result<(), CommandError> {
    crate::board::transform::require_unlocked_placements(before, [catalog::footprint(&before.board, id)])
        .map_err(|error| CommandError::InvalidParams(format!("Dimension {} would move a locked part. {error}", row.id)))?;
    let board = std::sync::Arc::make_mut(&mut next.board);
    let index = board.footprints.binary_search_by_key(&id, |f| f.id).map_err(|_| CommandError::NotFound("unknown footprint ID".into()))?;
    let footprint = &mut board.footprints[index];
    edit(footprint);
    if !footprint.valid() {
        return Err(CommandError::InvalidParams(format!("Dimension {} would move a part outside the coordinate range.", row.id)));
    }
    Ok(())
}
