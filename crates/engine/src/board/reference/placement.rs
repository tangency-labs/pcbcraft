//! Move default footprint references clear of pads, open vias, other references and the board edge.
//!
//! `pcb.tidy_footprint_references` is an explicit, undoable edit. It never runs during placement,
//! so opening or saving an existing project keeps every reference where it was. For each addressed
//! footprint it keeps a reference that is already clear; otherwise it tries the sides of the
//! footprint body as seen on the board (above, below, left, right), keeping the gap that the
//! automatic reference anchor leaves above the pads and outline, and adopts the first clear side.
//! When every side is blocked, the reference stays where it is.
use super::super::{DEFAULT_REFERENCE_OFFSET, drc::Outline, view::FootprintView};
use crate::{CommandError, Project, Session, schematic::Point};
use serde_json::Value;
use std::{collections::BTreeSet, sync::Arc};

#[cfg(test)]
mod tests;

/// Move default reference text of the addressed footprints to the first clear side, in one undo step.
pub const TIDY_REFERENCES: &str = "pcb.tidy_footprint_references";

/// An axis-aligned board box: min x, min y, max x, max y, in nanometers.
type Box2 = [i64; 4];

/// Board sides tried in order after the current position, as seen on the board with Y down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Above,
    Below,
    Left,
    Right,
}

impl Side {
    /// Fixed preference order, so the same board always gives the same choice.
    const ORDER: [Self; 4] = [Self::Above, Self::Below, Self::Left, Self::Right];
}

/// One pad, open via or printed reference that a reference must not cover.
struct Obstacle {
    /// The placement the obstacle belongs to, so a footprint's own reference is not an obstacle.
    /// `None` for a via.
    footprint: Option<String>,
    /// Front (`false`) or back (`true`) side; `None` for a through-hole land on both sides.
    bottom: Option<bool>,
    area: Box2,
    /// A pad or via, which a reference keeps the silkscreen clearance from; otherwise a reference.
    land: bool,
}

/// Whether two boxes share interior area. Touching edges do not count.
fn overlaps(a: Box2, b: Box2) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// Grow a box by `margin` on every side.
fn inflate(area: Box2, margin: i64) -> Box2 {
    [area[0] - margin, area[1] - margin, area[2] + margin, area[3] + margin]
}

/// Bound a set of points, or `None` when there are none.
fn bound(points: impl IntoIterator<Item = Point>) -> Option<Box2> {
    points.into_iter().fold(None, |area: Option<Box2>, p| {
        Some(area.map_or([p.x_nm, p.y_nm, p.x_nm, p.y_nm], |b| [b[0].min(p.x_nm), b[1].min(p.y_nm), b[2].max(p.x_nm), b[3].max(p.y_nm)]))
    })
}

/// Union of two optional boxes.
fn union(a: Option<Box2>, b: Option<Box2>) -> Option<Box2> {
    match (a, b) {
        (Some(a), Some(b)) => Some([a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]),
        (a, b) => a.or(b),
    }
}

/// The inked extent of printed graphics, including half the stroke on every side.
fn ink<'a>(graphics: impl IntoIterator<Item = &'a super::super::view::GraphicView>) -> Option<Box2> {
    graphics.into_iter().fold(None, |area, graphic| {
        let half = (graphic.stroke_nm.unwrap_or(0) + 1) / 2;
        union(area, bound(graphic.points.iter().copied()).map(|b| inflate(b, half)))
    })
}

/// The footprint body a reference sits beside: copper, courtyard, fabrication outline and
/// openings (as alignment measures them) plus the footprint's own non-reference silkscreen.
fn body(footprint: &FootprintView<'_>) -> Box2 {
    let silk =
        footprint.graphics.iter().filter(|graphic| graphic.purpose == super::super::definition::GraphicPurpose::Silkscreen && !graphic.reference);
    union(Some(super::super::transform::bounds(footprint)), ink(silk)).unwrap_or_default()
}

/// The copper extent of every land of one pad across all layers; a center-only marker has none.
fn pad_area(pad: &super::super::view::PadView) -> Option<Box2> {
    bound(pad.copper_lands().flat_map(|land| land.bounds_points())).or_else(|| bound(pad.copper.into_iter().flatten()))
}

/// The vias left open in the solder mask, one obstacle for each face where DRC and fabrication
/// see the opening. A via under solder mask on a face doesn't keep references away from it.
fn open_vias(board: super::super::view::BoardView<'_>) -> impl Iterator<Item = Obstacle> + '_ {
    board.vias().iter().flat_map(move |via| {
        [false, true].into_iter().filter_map(move |bottom| {
            let open = board.via_on_face(via, bottom) && board.via_protection(via).is_some_and(|protection| protection.opens_mask(bottom));
            let area = inflate([via.at.x_nm, via.at.y_nm, via.at.x_nm, via.at.y_nm], (via.diameter_nm + 1) / 2);
            open.then_some(Obstacle { footprint: None, bottom: Some(bottom), area, land: true })
        })
    })
}

/// Undo the footprint's rotation and side mirroring for a board-space displacement, giving the
/// footprint-local displacement that produces it. Quarter turns are exact; other angles round.
fn local_delta(board: Point, rotation: u16, bottom: bool) -> Point {
    let (x, y) = super::super::rotate(board.x_nm, board.y_nm, (360 - rotation % 360) % 360);
    Point { x_nm: if bottom { -x } else { x }, y_nm: y }
}

/// The board displacement that moves `text` beside `body` on `side`, `gap` away, centered on
/// the body along the other axis.
fn side_delta(side: Side, text: Box2, body: Box2, gap: i64) -> Point {
    let center = |a: i64, b: i64| (a + b).div_euclid(2);
    let (x_nm, y_nm) = match side {
        Side::Above => (center(body[0], body[2]) - center(text[0], text[2]), body[1] - gap - text[3]),
        Side::Below => (center(body[0], body[2]) - center(text[0], text[2]), body[3] + gap - text[1]),
        Side::Left => (body[0] - gap - text[2], center(body[1], body[3]) - center(text[1], text[3])),
        Side::Right => (body[2] + gap - text[0], center(body[1], body[3]) - center(text[1], text[3])),
    };
    Point { x_nm, y_nm }
}

/// Whether the open box crosses a straight edge from `a` to `b` (Liang-Barsky clipping).
fn crosses(area: Box2, a: Point, b: Point) -> bool {
    let (x0, y0) = (a.x_nm as f64, a.y_nm as f64);
    let (dx, dy) = ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
    let (mut low, mut high) = (0.0_f64, 1.0_f64);
    for (p, q) in [(-dx, x0 - area[0] as f64), (dx, area[2] as f64 - x0), (-dy, y0 - area[1] as f64), (dy, area[3] as f64 - y0)] {
        if p == 0.0 {
            if q <= 0.0 {
                return false;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                low = low.max(t);
            } else {
                high = high.min(t);
            }
        }
    }
    low < high
}

/// Everything a candidate reference box is tested against.
struct Scene {
    obstacles: Vec<Obstacle>,
    /// Bounding box of the board outline, when the board has one.
    edge_bounds: Option<Box2>,
    /// The resolved Board Outline, as DRC and fabrication see it.
    outline: Outline,
    gap: i64,
}

impl Scene {
    /// Whether a reference of `footprint` on the given side may occupy `area`: inside the board
    /// outline (not in a concave notch or cutout) without crossing it, at least `gap` from every
    /// same-side or through-hole pad (including the footprint's own) and every via open on that
    /// side, and not covering another same-side reference.
    fn clear(&self, footprint: &str, bottom: bool, area: Box2) -> bool {
        if let Some(edge) = self.edge_bounds
            && (area[0] < edge[0] || area[1] < edge[1] || area[2] > edge[2] || area[3] > edge[3])
        {
            return false;
        }
        if self.outline.edges.iter().any(|edge| edge.arc_enters_box(area).unwrap_or_else(|| crosses(area, edge.start, edge.end))) {
            return false;
        }
        // A box that crosses no edge lies wholly on one side of every closed outline, so its
        // center tells whether it sits in a concave notch or a cutout instead of on the board.
        // Open outline paths only block crossings; they never decide which side is inside.
        let center = Point { x_nm: (area[0] + area[2]).div_euclid(2), y_nm: (area[1] + area[3]).div_euclid(2) };
        if !self.outline.polygons.is_empty() && !self.outline.on_board(center) {
            return false;
        }
        !self.obstacles.iter().any(|obstacle| {
            obstacle.bottom.is_none_or(|side| side == bottom)
                && (obstacle.land || obstacle.footprint.as_deref() != Some(footprint))
                && overlaps(area, if obstacle.land { inflate(obstacle.area, self.gap) } else { obstacle.area })
        })
    }
}

impl Session {
    /// Re-place default references of `footprints` clear of pads, open vias, other references and the
    /// board edge, publishing the result as one undo step. See [`tidied`] for the selection rules. An
    /// accepted request that moves nothing creates no undo step.
    pub(crate) fn tidy_footprint_references(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let ids = params["footprints"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|id| id.as_str().and_then(|id| crate::schematic::wiring::parse_id(id, "footprint-")))
            .collect::<Option<BTreeSet<u64>>>()
            .filter(|ids| !ids.is_empty())
            .ok_or_else(|| CommandError::NotFound("unknown footprint ID".into()))?;
        let include_moved = params.get("include_moved").and_then(Value::as_bool).unwrap_or(false);
        if let Some(next) = tidied(project, target, &ids, include_moved)? {
            self.change(next)?;
        }
        Ok(())
    }
}

/// Return the project with the default references of `ids` moved clear, or `None` when none
/// needs to move. References with a saved offset are kept unless `include_moved` is true; hidden
/// and editor-only references are skipped. Footprints are handled in ascending ID order, each
/// seeing the references already moved, so the result does not depend on request order.
///
/// # Errors
/// An unknown or locked footprint, or an unknown board, refuses the whole edit.
fn tidied(
    project: &Project,
    target: super::super::view::BoardTarget,
    ids: &BTreeSet<u64>,
    include_moved: bool,
) -> Result<Option<Project>, CommandError> {
    let board = project.board_view(target).ok_or_else(|| CommandError::NotFound("unknown board ID".into()))?;
    super::super::transform::require_unlocked_placements(project, ids.iter().map(|&id| project.board.placement(id)))?;
    let views: Vec<FootprintView<'_>> = board.footprints().collect();
    // The resolved profile includes footprint-owned cutouts and outline paths, with the closed-board
    // containment rule DRC and fabrication use.
    let outline = board.outline_edges();
    let mut scene = Scene {
        obstacles: Vec::new(),
        edge_bounds: board.outline_bounds().map(|(min, max)| [min.x_nm, min.y_nm, max.x_nm, max.y_nm]),
        outline,
        gap: board.silkscreen().pad_clearance_nm,
    };
    for view in &views {
        for pad in &view.pads {
            if let Some(area) = pad_area(pad) {
                let bottom = (!pad.through_hole).then_some(view.bottom);
                scene.obstacles.push(Obstacle { footprint: Some(view.id.clone()), bottom, area, land: true });
            }
        }
        if let Some(area) = ink(view.graphics.iter().filter(|graphic| graphic.reference)) {
            scene.obstacles.push(Obstacle { footprint: Some(view.id.clone()), bottom: Some(view.bottom), area, land: false });
        }
    }

    scene.obstacles.extend(open_vias(board));

    let mut next = project.clone();
    let mut changed = false;
    for &id in ids {
        let key = format!("footprint-{id}");
        let Some(view) = views.iter().find(|view| view.id == key) else { continue };
        let Some(placement) = project.board.placement(id) else { continue };
        if !view.physical_reference || !view.reference_appearance.visible || (placement.reference_offset.is_some() && !include_moved) {
            continue;
        }
        let current = view.reference_offset;
        let Some(text) = ink(&board.reference_preview(view, current)) else { continue };
        if scene.clear(&view.id, view.bottom, text) {
            continue;
        }
        let body = body(view);
        let chosen = Side::ORDER.into_iter().find_map(|side| {
            let delta = local_delta(side_delta(side, text, body, scene.gap), view.rotation, view.bottom);
            let offset = Point { x_nm: current.x_nm + delta.x_nm, y_nm: current.y_nm + delta.y_nm };
            if offset == current || !super::super::valid_reference_offset(offset) {
                return None;
            }
            let area = ink(&board.reference_preview(view, offset))?;
            scene.clear(&view.id, view.bottom, area).then_some((offset, area))
        });
        let Some((offset, area)) = chosen else { continue };
        let placements = &mut Arc::make_mut(&mut next.board).footprints;
        let index =
            placements.binary_search_by_key(&id, |footprint| footprint.id).map_err(|_| CommandError::NotFound("unknown footprint ID".into()))?;
        placements[index].reference_offset = (offset != DEFAULT_REFERENCE_OFFSET).then_some(offset);
        if !placements[index].valid() {
            return Err(CommandError::InvalidParams("footprint reference offset is outside the local coordinate range".into()));
        }
        for obstacle in scene.obstacles.iter_mut().filter(|obstacle| !obstacle.land && obstacle.footprint.as_deref() == Some(view.id.as_str())) {
            obstacle.area = area;
        }
        changed = true;
    }
    Ok(changed.then_some(next))
}
