//! Place one footprint next to a named pad of another footprint, from intent rather than
//! coordinates. The position comes from the anchor footprint's courtyard and the moved part's
//! courtyard at its requested orientation, so the two courtyards keep the requested gap; the
//! spot is refused when it overlaps another courtyard, enters a footprint rule area or leaves
//! the board. The accepted move goes through the ordinary footprint transform, so locks,
//! dragged track ends, net-joining refusals and the single Undo step are shared with it.
use super::{
    drc::placement::{copper_bounds, courtyard_bounds},
    transform::PlannedMove,
    view::FootprintView,
};
use crate::{CommandError, Project, Session, schematic::Point};
use serde_json::{Value, json};
use std::sync::Arc;

/// Move one footprint next to a pad of another footprint, in one undo step.
pub const PLACE_NEAR_PAD: &str = "pcb.place_near_pad";

/// The directions `pcb.place_near_pad` accepts, as MCP clients name them.
pub const DIRECTIONS: [&str; 5] = ["auto", "left", "right", "above", "below"];

/// Where the moved part goes relative to the anchor, as seen from the top with Y pointing down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Direction {
    Left,
    Right,
    Above,
    Below,
}

impl Direction {
    /// Every concrete direction, in the order `auto` breaks distance ties.
    const ALL: [Self; 4] = [Self::Left, Self::Right, Self::Above, Self::Below];

    /// The direction's MCP name.
    const fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Above => "above",
            Self::Below => "below",
        }
    }
}

/// The candidate directions a request names: one for a concrete direction, all four for `auto`
/// or an omitted direction. Refuses any other name.
fn requested(params: &Value) -> Result<Vec<Direction>, CommandError> {
    match params.get("direction").and_then(Value::as_str).unwrap_or("auto") {
        "auto" => Ok(Direction::ALL.to_vec()),
        name => Direction::ALL
            .into_iter()
            .find(|direction| direction.name() == name)
            .map(|direction| vec![direction])
            .ok_or_else(|| CommandError::InvalidParams("direction must be auto, left, right, above or below".into())),
    }
}

/// `[min_x, min_y, max_x, max_y]` of a placement's courtyard, or of its effective pad copper
/// (per-layer overrides and pad-owned artwork included; pad centers for center-only markers)
/// when it has no courtyard; `None` for a footprint with neither.
fn extents(footprint: &FootprintView<'_>) -> Option<[i64; 4]> {
    courtyard_bounds(footprint).or_else(|| copper_bounds(footprint))
}

/// The anchor, read from the board as it stands: the pad center and the anchor
/// footprint's courtyard (or copper) bounds the moved part must stay clear of.
struct Anchor {
    footprint: String,
    pad: String,
    center: Point,
    bounds: [i64; 4],
}

/// The moved part measured at its requested orientation and side, relative to its origin:
/// courtyard (or copper) bounds, and the offset of the pad that shares the anchor pad's net
/// membership.
struct Moved {
    bounds: [i64; 4],
    aligned_pad: Option<(String, Point)>,
}

/// The position a direction gives: the moved part's courtyard edge sits `gap` beyond the
/// anchor's bounds on that side, with the aligned pad (or the origin) level with the anchor pad
/// across it. Saturates, leaving out-of-range positions to the transform's validation.
fn position(direction: Direction, anchor: &Anchor, moved: &Moved, gap: i64) -> Point {
    let [ax0, ay0, ax1, ay1] = anchor.bounds;
    let [mx0, my0, mx1, my1] = moved.bounds;
    let align = moved.aligned_pad.as_ref().map_or(Point { x_nm: 0, y_nm: 0 }, |(_, offset)| *offset);
    let across_x = anchor.center.x_nm.saturating_sub(align.x_nm);
    let across_y = anchor.center.y_nm.saturating_sub(align.y_nm);
    match direction {
        Direction::Left => Point { x_nm: ax0.saturating_sub(gap).saturating_sub(mx1), y_nm: across_y },
        Direction::Right => Point { x_nm: ax1.saturating_add(gap).saturating_sub(mx0), y_nm: across_y },
        Direction::Above => Point { x_nm: across_x, y_nm: ay0.saturating_sub(gap).saturating_sub(my1) },
        Direction::Below => Point { x_nm: across_x, y_nm: ay1.saturating_add(gap).saturating_sub(my0) },
    }
}

/// Squared distance from the anchor pad to the moved part's aligned pad (or origin) at `at`,
/// which orders `auto` candidates nearest first.
fn reach(anchor: &Anchor, moved: &Moved, at: Point) -> i128 {
    let align = moved.aligned_pad.as_ref().map_or(Point { x_nm: 0, y_nm: 0 }, |(_, offset)| *offset);
    let dx = i128::from(at.x_nm) + i128::from(align.x_nm) - i128::from(anchor.center.x_nm);
    let dy = i128::from(at.y_nm) + i128::from(align.y_nm) - i128::from(anchor.center.y_nm);
    dx * dx + dy * dy
}

/// A planned placement: the planned footprint move (its candidate project, or `None` when the
/// part already sits there, the moved footprint and the track ends that follow its pads), and the
/// placement report the command answers with.
pub(crate) type Plan = (PlannedMove, Value);

impl Session {
    /// Plan `pcb.place_near_pad` without publishing it. Resolves the anchor pad and measures the
    /// moved part at the requested `rotation` and `side` (omitted keeps its own), then tries the
    /// requested direction, or for `auto` every direction nearest first, and takes the first
    /// spot whose courtyard conflicts with nothing (see `BoardView::placement_conflicts`).
    ///
    /// # Errors
    /// A stale revision, unknown footprint, board or pad, the anchor being the moved part, or a
    /// locked moved part refuse first. When every tried spot is blocked, `Unavailable` names
    /// each direction and why it failed. The session is never changed.
    pub(crate) fn placed_near_pad(&self, params: &Value) -> Result<Plan, CommandError> {
        self.check_revision(params)?;
        let directions = requested(params)?;
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let id = params["footprint"].as_str().unwrap_or_default();
        let anchor_id = params["anchor_footprint"].as_str().unwrap_or_default();
        if id == anchor_id {
            return Err(CommandError::InvalidParams("a footprint cannot be placed next to its own pad".into()));
        }
        let current = view.placement(id).ok_or_else(|| CommandError::NotFound(format!("unknown footprint {id}")))?;
        super::transform::require_unlocked_placements(project, [Some(current)])?;
        let anchor_view = view.footprint(anchor_id).ok_or_else(|| CommandError::NotFound(format!("unknown anchor footprint {anchor_id}")))?;
        let pad_number = params["anchor_pad"].as_str().unwrap_or_default();
        let pad = anchor_view
            .pads
            .iter()
            .find(|pad| pad.number == pad_number)
            .ok_or_else(|| CommandError::NotFound(format!("{} has no pad {pad_number}", label(&anchor_view))))?;
        let anchor = Anchor {
            footprint: label(&anchor_view),
            pad: pad.number.clone(),
            center: pad.center,
            bounds: extents(&anchor_view).unwrap_or([pad.center.x_nm, pad.center.y_nm, pad.center.x_nm, pad.center.y_nm]),
        };
        let rotation = params.get("rotation").and_then(Value::as_u64).map_or(current.rotation, |degrees| degrees as u16);
        let bottom = match params.get("side").and_then(Value::as_str) {
            None => current.bottom,
            Some("front") => false,
            Some("back") => true,
            Some(_) => return Err(CommandError::InvalidParams("side must be front or back".to_owned())),
        };
        // Match by the snapshot's membership identity: separate nets can share a display name
        // such as `Unconnected`.
        let aligned = pad
            .net_membership
            .and_then(|membership| view.footprint(id)?.pads.iter().position(|candidate| candidate.net_membership == Some(membership)));
        let moved = measure(project, current.id, rotation, bottom, aligned)?;
        let gap = params.get("gap_nm").and_then(Value::as_i64).unwrap_or(0);
        let mut candidates: Vec<_> = directions.into_iter().map(|direction| (direction, position(direction, &anchor, &moved, gap))).collect();
        candidates.sort_by_key(|(_, at)| reach(&anchor, &moved, *at));
        let mut refusals = Vec::new();
        for (direction, at) in candidates {
            let mut transform = json!({
                "footprint": id, "x_nm": at.x_nm, "y_nm": at.y_nm, "rotation": rotation,
                "side": if bottom { "back" } else { "front" }, "expected_revision": params["expected_revision"],
            });
            if let Some(board) = params.get("board") {
                transform["board"] = board.clone();
            }
            let planned = match self.transformed_footprint(&transform) {
                Ok(planned) => planned,
                Err(error @ (CommandError::StaleRevision { .. } | CommandError::NotFound(_) | CommandError::Unavailable(_))) => return Err(error),
                Err(CommandError::CopperCollision { blockers }) => {
                    refusals.push(format!(
                        "{}: dragged copper would collide with {}",
                        direction.name(),
                        blockers.into_iter().collect::<Vec<_>>().join(", ")
                    ));
                    continue;
                }
                Err(error) => {
                    refusals.push(format!("{}: {error}", direction.name()));
                    continue;
                }
            };
            let reasons = match &planned.next {
                Some(next) => next.board_view(target).map(|view| view.placement_conflicts(id)).unwrap_or_default(),
                None => view.placement_conflicts(id),
            };
            if !reasons.is_empty() {
                refusals.push(format!("{}: {}", direction.name(), reasons.join("; ")));
                continue;
            }
            let report = json!({
                "footprint": id,
                "x_nm": at.x_nm,
                "y_nm": at.y_nm,
                "rotation": rotation,
                "side": if bottom { "back" } else { "front" },
                "direction": direction.name(),
                "gap_nm": gap,
                "anchor": {"footprint": anchor_id, "pad": anchor.pad},
                "aligned_pad": moved.aligned_pad.as_ref().map(|(number, _)| number),
            });
            return Ok((planned, report));
        }
        Err(CommandError::Unavailable(format!("No free spot next to {} pad {}. {}.", anchor.footprint, anchor.pad, refusals.join(". "))))
    }
}

/// How a footprint names itself in a message: its reference and stable ID, or the ID alone.
pub(super) fn label(footprint: &FootprintView<'_>) -> String {
    if footprint.reference.is_empty() { footprint.id.clone() } else { format!("{} ({})", footprint.reference, footprint.id) }
}

/// Measure placement `id` turned to `rotation` on the given side, in a disposable copy of the
/// project, relative to its origin. `aligned` is the index, in the part's pad order, of the pad
/// that shares the anchor pad's net membership; `None` leaves no aligned pad, so the caller
/// aligns the origin. Bounds come from the courtyard, else the effective pad copper.
fn measure(project: &Project, id: u64, rotation: u16, bottom: bool, aligned: Option<usize>) -> Result<Moved, CommandError> {
    let mut probe = project.clone();
    let board = Arc::make_mut(&mut probe.board);
    let index = board.footprints.binary_search_by_key(&id, |f| f.id).map_err(|_| CommandError::NotFound("unknown footprint ID".into()))?;
    let footprint = &mut board.footprints[index];
    (footprint.rotation, footprint.bottom) = (rotation % 360, bottom);
    let target = probe.board_target().ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
    let view = probe.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
    let moved = view.footprint(&format!("footprint-{id}")).ok_or_else(|| CommandError::NotFound("unknown footprint ID".into()))?;
    let origin = moved.position;
    let relative = |p: Point| Point { x_nm: p.x_nm - origin.x_nm, y_nm: p.y_nm - origin.y_nm };
    let bounds = extents(&moved).map_or([0; 4], |[a, b, c, d]| {
        let (low, high) = (relative(Point { x_nm: a, y_nm: b }), relative(Point { x_nm: c, y_nm: d }));
        [low.x_nm, low.y_nm, high.x_nm, high.y_nm]
    });
    let aligned_pad = aligned.and_then(|index| moved.pads.get(index)).map(|pad| (pad.number.clone(), relative(pad.center)));
    Ok(Moved { bounds, aligned_pad })
}

#[cfg(test)]
mod tests;
