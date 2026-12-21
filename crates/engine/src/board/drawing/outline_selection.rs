//! Build and validate a manufacturing outline from selected graphics before publishing it.
use super::{Drawing, DrawingArc, Drawings, MAX_ITEMS};
use crate::{
    CommandError, Session,
    board::{
        arc::{Direction, squared_distance},
        setup::LayerPurpose,
        view::BoardView,
    },
    schematic::Point,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// One joined boundary, retaining circular edges by zero-based index.
struct Loop {
    points: Vec<Point>,
    arcs: Vec<DrawingArc>,
}

fn coordinates(p: Point) -> (i64, i64) {
    (p.x_nm, p.y_nm)
}

impl Loop {
    /// Append an open path, excluding the joining vertex. Reversing a path reverses arc
    /// direction and maps its local edge index before adding the existing path length.
    fn append(&mut self, source: &Drawing, reverse: bool) {
        let offset = self.points.len() - 1;
        let last_edge = source.points.len() - 2;
        if reverse {
            self.points.extend(source.points.iter().rev().skip(1));
            self.arcs.extend(source.arcs.iter().rev().map(|arc| DrawingArc {
                edge: offset + last_edge - arc.edge,
                center: arc.center,
                direction: match arc.direction {
                    Direction::Clockwise => Direction::Counterclockwise,
                    Direction::Counterclockwise => Direction::Clockwise,
                },
            }));
        } else {
            self.points.extend(source.points.iter().skip(1));
            self.arcs.extend(source.arcs.iter().map(|arc| DrawingArc { edge: offset + arc.edge, ..*arc }));
        }
    }
}

/// Join open graphics at exactly equal endpoints. Degree one identifies a gap; degree
/// greater than two identifies a branch. Closed single graphics need no joining.
fn chain_loops(sources: &[&Drawing]) -> Result<Vec<Loop>, String> {
    let (closed, open): (Vec<_>, Vec<_>) = sources.iter().copied().partition(|source| source.closed);
    let clone_loop = |source: &Drawing| Loop { points: source.points.clone(), arcs: source.arcs.clone() };
    let mut loops: Vec<_> = closed.into_iter().map(clone_loop).collect();
    let mut ends: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (index, source) in open.iter().enumerate() {
        let [first, last] = [source.points[0], source.points[source.points.len() - 1]];
        for (last, point) in [(false, first), (true, last)] {
            ends.entry(coordinates(point)).or_default().push((index, last));
        }
    }
    if let Some((&at, _)) = ends.iter().find(|(_, meeting)| meeting.len() > 2) {
        return Err(format!("the selected graphics branch at {at:?}: each end must meet exactly one other end"));
    }
    let gaps: Vec<_> = ends.iter().filter(|(_, meeting)| meeting.len() == 1).map(|(at, _)| format!("{at:?}")).collect();
    if !gaps.is_empty() {
        return Err(format!("the selected graphics do not close: unjoined ends at {}", gaps.join(", ")));
    }
    let mut used = vec![false; open.len()];
    while let Some(start) = used.iter().position(|done| !done) {
        // An unequal-radius arc follows its start circle and joins radially at the end.
        // Choose a traversal for the entire ring before reversing any source paths.
        let mut chain = Vec::new();
        let mut flip = None;
        let mut current = (start, true);
        loop {
            let (index, forward) = current;
            let source = open[index];
            used[index] = true;
            let reverse = !forward;
            chain.push((source, reverse));
            if let Some(arc) = source
                .arcs
                .iter()
                .find(|arc| squared_distance(arc.center, source.points[arc.edge]) != squared_distance(arc.center, source.points[arc.edge + 1]))
            {
                if flip.is_some_and(|required| required != reverse) {
                    let at = coordinates(source.points[arc.edge]);
                    return Err(format!("cannot preserve conflicting unequal-radius arc directions at {at:?}"));
                }
                flip = Some(reverse);
            }
            let at = coordinates(source.points[if forward { source.points.len() - 1 } else { 0 }]);
            let Some(&(next, reverse)) = ends.get(&at).and_then(|meeting| meeting.iter().find(|&&end| end != current)) else {
                return Err(format!("the selected graphics do not close at {at:?}"));
            };
            if next == start {
                break;
            }
            current = (next, !reverse);
        }
        let flip = flip.unwrap_or(false);
        if flip {
            chain.reverse();
        }
        let mut ring = Loop { points: vec![open[start].points[0]], arcs: Vec::new() };
        for (source, reverse) in chain {
            ring.append(source, reverse ^ flip);
        }
        // The final edge already uses this end's predecessor as its arc index, if curved.
        ring.points.pop();
        if ring.points.len() == 2 && ring.arcs.is_empty() {
            let reason = format!("outline loop {} crosses or overlaps itself at edges 1 and 2", loops.len() + 1);
            return Err(super::super::drc::outline_contact(reason, ring.points[0], ring.points[1]));
        }
        loops.push(ring);
    }
    Ok(loops)
}

/// Resolve the candidate's complete physical profile, the one Gerber, IPC-2581 and 3D outputs
/// use, before anything is published: the new board-owned outline together with the existing
/// footprint-owned Board Outline paths. A refusal names the error and where the first
/// footprint path that fails on its own (or else the first footprint path) starts.
fn check_physical_profile(candidate: BoardView<'_>) -> Result<(), String> {
    let Err(error) = candidate.profile_drawings() else { return Ok(()) };
    let authored = candidate.authored_outline();
    let owned: Vec<_> = candidate.footprint_outline().collect();
    let alone_fails = |path: &&Drawing| candidate.resolve_profile(&mut authored.clone(), std::slice::from_ref(*path)).is_err();
    let located = owned.iter().filter(|path| path.closed).find(alone_fails).or(owned.first());
    let at =
        located.and_then(|path| path.points.first()).map_or_else(String::new, |p| format!("; footprint-owned outline path at {:?}", coordinates(*p)));
    Err(format!("the new Board Outline and the footprint-owned outline paths do not form a valid board profile: {error}{at}"))
}

impl Session {
    /// Replace all Board Outline graphics in one undo step, leaving the selected graphics
    /// intact. Dry runs perform the same validation without publishing a change.
    pub(crate) fn set_outline_from_drawings(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let invalid = |error: serde_json::Error| CommandError::InvalidParams(error.to_string());
        let ids: Vec<Uuid> = serde_json::from_value(params["drawings"].clone()).map_err(invalid)?;
        if ids.is_empty() || ids.len() > MAX_ITEMS || ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
            return Err(CommandError::InvalidParams("select 1–512 distinct graphics".into()));
        }
        let layers = view.layers();
        let purpose = |id: Uuid| layers.iter().find(|layer| layer.id == id).map(|layer| layer.purpose);
        let mut data = Drawings::capture(view);
        let mut sources = Vec::new();
        for id in &ids {
            let source =
                data.items.iter().find(|item| item.id == *id).ok_or_else(|| CommandError::NotFound(format!("unknown board drawing {id}")))?;
            if matches!(purpose(source.layer), Some(LayerPurpose::Outline | LayerPurpose::Copper)) {
                return Err(CommandError::InvalidParams("select graphics on a non-copper layer other than Board Outline".into()));
            }
            if source.text.is_some() || source.code.is_some() {
                return Err(CommandError::InvalidParams("board text and codes cannot be used to form a Board Outline".into()));
            }
            sources.push(source);
        }
        let stroke_nm = sources[0].stroke_nm;
        let loops = chain_loops(&sources).map_err(CommandError::InvalidParams)?;
        // Gerber recipes select closed contours by layer UUID, not by layer purpose alone.
        let chosen = if let Some(layer) = params.get("layer") {
            Some(serde_json::from_value::<Uuid>(layer.clone()).map_err(invalid)?)
        } else {
            let mut existing = data.items.iter().filter(|item| item.closed && purpose(item.layer) == Some(LayerPurpose::Outline));
            let first = existing.next().map(|item| item.layer);
            if existing.any(|item| Some(item.layer) != first) {
                return Err(CommandError::InvalidParams(
                    "closed outlines span multiple Board Outline layers; specify layer and check the Gerber recipe before replacing them".into(),
                ));
            }
            first
        };
        let record = layers
            .iter()
            .find(|record| record.purpose == LayerPurpose::Outline && chosen.is_none_or(|id| record.id == id))
            .ok_or_else(|| CommandError::InvalidParams("layer must be a Board Outline layer".into()))?;
        let layer = record.id;
        if !view.setup().is_some_and(|setup| setup.layers().iter().any(|existing| existing.id == layer))
            && !data.layers.iter().any(|existing| existing.id == layer)
        {
            data.layers.push(record.clone());
        }
        let replaced: Vec<_> = data.items.iter().filter(|item| purpose(item.layer) == Some(LayerPurpose::Outline)).map(|item| item.id).collect();
        data.items.retain(|item| !replaced.contains(&item.id));
        let mut outlines = Vec::with_capacity(loops.len());
        for ring in loops {
            let drawing = Drawing {
                id: crate::fresh_id()?,
                layer,
                points: ring.points,
                closed: true,
                filled: false,
                stroke_nm,
                text: None,
                code: None,
                arcs: ring.arcs,
            };
            drawing.validate().map_err(CommandError::InvalidParams)?;
            outlines.push(drawing);
        }
        super::super::drc::validate_selected_outline(&outlines).map_err(CommandError::InvalidParams)?;
        let dry_run = params["dry_run"].as_bool().unwrap_or(false);
        let loops: Vec<_> = outlines.iter().map(|drawing| &drawing.points).collect();
        let arcs: Vec<_> = outlines.iter().map(|drawing| &drawing.arcs).collect();
        let report = json!({"board":target.board,"layer":layer,"loops":loops,"arcs":arcs,"replaced":replaced,"dry_run":dry_run});
        data.items.extend(outlines);
        data.validate(project).map_err(CommandError::InvalidParams)?;
        let mut next = project.clone();
        let board = Arc::make_mut(&mut next.board);
        board.outline = None;
        board.drawings = Some(data);
        let candidate = next.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        check_physical_profile(candidate).map_err(CommandError::InvalidParams)?;
        let prepared = self.prepare_change(next)?;
        if !dry_run {
            self.publish(prepared);
        }
        Ok(json!({"revision":self.revision(),"outline_from_drawings":report}))
    }
}
