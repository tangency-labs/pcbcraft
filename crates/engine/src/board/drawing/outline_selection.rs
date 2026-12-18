//! Build and validate a manufacturing outline from selected graphics before publishing it.
use super::{Drawing, DrawingArc, Drawings, MAX_ITEMS};
use crate::{
    CommandError, Session,
    board::{arc::Direction, setup::LayerPurpose},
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
        let mut ring = clone_loop(open[start]);
        let mut current = (start, true);
        used[start] = true;
        loop {
            let at = coordinates(ring.points[ring.points.len() - 1]);
            let Some(&(next, reverse)) = ends.get(&at).and_then(|meeting| meeting.iter().find(|&&end| end != current)) else {
                return Err(format!("the selected graphics do not close at {at:?}"));
            };
            if next == start {
                break;
            }
            used[next] = true;
            ring.append(open[next], reverse);
            current = (next, !reverse);
        }
        // The final edge already uses this end's predecessor as its arc index, if curved.
        ring.points.pop();
        loops.push(ring);
    }
    Ok(loops)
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
        let chosen = params.get("layer").cloned().map(serde_json::from_value::<Uuid>).transpose().map_err(invalid)?;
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
        let prepared = self.prepare_change(next)?;
        if !dry_run {
            self.publish(prepared);
        }
        Ok(json!({"revision":self.revision(),"outline_from_drawings":report}))
    }
}
