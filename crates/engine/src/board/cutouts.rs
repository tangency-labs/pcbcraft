//! Footprint-owned openings projected into the Board Outline.

use super::{
    Footprint,
    definition::{FootprintDefinition, MAX_OFFSET_NM},
    drawing::{Drawing, MAX_POINTS, compatibility_id},
    setup::LayerPurpose,
    view::BoardView,
};
use crate::schematic::Point;
use pcbcraft_geometry::substrate::{self, BoardPoint, CutoutSteps, OutlinePath, OutlineSteps};
use std::collections::BTreeSet;
use uuid::Uuid;

const MAX_CUTOUTS: usize = 16;

/// Operations (one vertex copied or converted, or one geometry operation such as an edge pair
/// or containment edge) in one profile decision.
pub(super) const PROFILE_OPS_PER_DECISION: usize = 256;

#[cfg(test)]
thread_local! { pub(in crate::board) static PROFILE_WORK: std::cell::Cell<u64> = const { std::cell::Cell::new(0) }; }

/// Count `ops` profile operations for the work-bound tests.
#[cfg(test)]
fn count_work(ops: usize) {
    PROFILE_WORK.set(PROFILE_WORK.get() + ops as u64);
}

#[cfg(not(test))]
fn count_work(_ops: usize) {}

/// Convert the next slice of at most [`PROFILE_OPS_PER_DECISION`] vertices of `points` into the
/// last path of `into`, starting a new path at the first vertex. `true` once the path is
/// complete; the finished path equals `path(points, closed)`.
fn convert_slice(points: &[Point], closed: bool, vertex: &mut usize, into: &mut Vec<OutlinePath>) -> bool {
    if *vertex == 0 {
        into.push(OutlinePath { points: Vec::with_capacity(points.len()), closed });
    }
    let end = points.len().min(*vertex + PROFILE_OPS_PER_DECISION);
    if let Some(path) = into.last_mut() {
        path.points.extend(points[*vertex..end].iter().map(|p| BoardPoint([p.x_nm, p.y_nm])));
    }
    count_work(end - *vertex);
    let done = end == points.len();
    *vertex = if done { 0 } else { end };
    done
}

pub(super) fn validate(rings: &[Vec<Point>], segments: &[Vec<Point>]) -> Result<(), String> {
    if segments.len() > 256
        || segments.iter().map(Vec::len).sum::<usize>() + rings.iter().map(Vec::len).sum::<usize>() > 4096
        || segments.iter().any(|line| {
            !(2..=MAX_POINTS).contains(&line.len())
                || line.first() == line.last()
                || line.windows(2).any(|ends| ends[0] == ends[1])
                || line.iter().any(|p| !bounded(p))
        })
    {
        return Err("footprint outline segments need bounded open paths of 2–256 vertices".into());
    }
    if rings.is_empty() {
        return Ok(());
    }
    if rings.len() > MAX_CUTOUTS || rings.iter().any(|ring| !(3..=MAX_POINTS).contains(&ring.len()) || ring.iter().any(|p| !bounded(p))) {
        return Err("footprint cutouts need bounded closed contours of 3–256 vertices".into());
    }
    let paths: Vec<_> = rings.iter().map(|ring| path(ring, true)).collect();
    substrate::outline_contours(&paths).map_err(|error| format!("Invalid footprint cutout: {error}"))?;
    Ok(())
}

fn bounded(point: &Point) -> bool {
    (-MAX_OFFSET_NM..=MAX_OFFSET_NM).contains(&point.x_nm) && (-MAX_OFFSET_NM..=MAX_OFFSET_NM).contains(&point.y_nm)
}

fn path(points: &[Point], closed: bool) -> OutlinePath {
    OutlinePath { points: points.iter().map(|p| BoardPoint([p.x_nm, p.y_nm])).collect(), closed }
}

impl BoardView<'_> {
    /// Authored Board Outline paths. Footprint-owned paths are absent from the drawing editor.
    pub(crate) fn authored_outline(self) -> Vec<Drawing> {
        let layers = self.layers();
        self.drawings()
            .into_iter()
            .filter(|drawing| layers.iter().any(|layer| layer.id == drawing.layer && layer.purpose == LayerPurpose::Outline))
            .collect()
    }

    /// Placement IDs (`footprint-<id>`) of footprints that supply Board Outline exterior segments.
    /// Returns empty when the board has no Outline layer.
    pub(crate) fn footprint_exterior_owners(self) -> Vec<String> {
        if !self.layers().iter().any(|layer| layer.purpose == LayerPurpose::Outline) {
            return Vec::new();
        }
        let project = self.project();
        project
            .board
            .footprints()
            .iter()
            .filter(|footprint| project.board.definition_for(footprint).is_some_and(|definition| !definition.outline_segments.is_empty()))
            .map(|footprint| format!("footprint-{}", footprint.id))
            .collect()
    }

    /// Footprint-owned Board Outline paths projected at the current placement.
    pub fn footprint_outline(self) -> impl Iterator<Item = Drawing> {
        let layer = self.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).map(|layer| layer.id);
        let project = self.project();
        project.board.footprints().iter().flat_map(move |footprint| {
            let definition = project.board.definition_for(footprint);
            layer.into_iter().flat_map(move |layer| {
                definition.into_iter().flat_map(move |definition| {
                    let paths = definition.outline_cutouts.len() + definition.outline_segments.len();
                    (0..paths).filter_map(move |index| self.footprint_outline_path(layer, footprint, definition, index))
                })
            })
        })
    }

    /// One footprint-owned Board Outline path at the current placement, so a stepped caller can
    /// project a single path per unit. `index` counts the definition's cutouts first and then
    /// its open segments, the order [`Self::footprint_outline`] yields.
    pub(super) fn footprint_outline_path(
        self,
        layer: Uuid,
        footprint: &Footprint,
        definition: &FootprintDefinition,
        index: usize,
    ) -> Option<Drawing> {
        let (points, closed) = match definition.outline_cutouts.get(index) {
            Some(ring) => (ring, true),
            None => (definition.outline_segments.get(index - definition.outline_cutouts.len())?, false),
        };
        Some(Drawing {
            id: compatibility_id(self.target.board, format!("pcbcraft:footprint-outline:1:{}:{closed}:{index}", footprint.id).as_bytes()),
            layer,
            points: points.iter().map(|&point| footprint.point(point)).collect(),
            closed,
            filled: false,
            stroke_nm: None,
            arcs: Vec::new(),
            text: None,
            code: None,
        })
    }

    /// Validate that projected footprint cutouts cannot become stock islands after a move.
    pub(super) fn check_footprint_cutouts(outline: &[Drawing], cutouts: &[Drawing]) -> Result<(), String> {
        if cutouts.is_empty() {
            return Ok(());
        }
        let stock: Vec<_> = outline.iter().filter(|drawing| drawing.closed).map(|drawing| path(&drawing.points, true)).collect();
        let holes: Vec<_> = cutouts.iter().map(|drawing| path(&drawing.points, true)).collect();
        substrate::validate_outline_cutouts(&stock, &holes).map_err(|error| format!("Invalid footprint cutout placement: {error}"))
    }

    /// Resolve the authored profile and footprint-owned paths without consuming either owner.
    pub(super) fn resolve_profile(self, outline: &mut Vec<Drawing>, owned: &[Drawing]) -> Result<(), String> {
        if !owned.is_empty() && outline.iter().any(|drawing| !drawing.arcs.is_empty()) {
            return Err("Footprint outline paths do not yet support curved Board Outline drawings.".into());
        }
        let (cutouts, segments): (Vec<_>, Vec<_>) = owned.iter().cloned().partition(|drawing| drawing.closed);
        if let Some(first) = segments.first().or_else(|| cutouts.first().filter(|_| outline.iter().any(|drawing| !drawing.closed))) {
            let paths: Vec<_> = outline.iter().chain(&segments).map(|drawing| path(&drawing.points, drawing.closed)).collect();
            let contours = match substrate::outline_contours(&paths) {
                Ok(contours) => Some(contours),
                Err(_) if segments.is_empty() && outline.iter().any(|drawing| drawing.closed) => None,
                Err(error) => return Err(format!("Footprint outline paths do not form a valid Board Outline: {error}")),
            };
            if let Some(contours) = contours {
                *outline = contours
                    .into_iter()
                    .enumerate()
                    .map(|(index, points)| Drawing {
                        points: points.into_iter().map(|BoardPoint([x_nm, y_nm])| Point { x_nm, y_nm }).collect(),
                        ..self.joined_drawing(index, first.layer)
                    })
                    .collect();
            }
        }
        Self::check_footprint_cutouts(outline, &cutouts)?;
        outline.extend(cutouts);
        Ok(())
    }

    /// An empty joined Board Outline contour with the identity `resolve_profile` gives it.
    fn joined_drawing(self, index: usize, layer: Uuid) -> Drawing {
        Drawing {
            id: compatibility_id(self.target.board, format!("pcbcraft:joined-outline:1:{index}").as_bytes()),
            layer,
            points: Vec::new(),
            closed: true,
            filled: false,
            stroke_nm: None,
            arcs: Vec::new(),
            text: None,
            code: None,
        }
    }

    /// Project the complete validated profile for physical outputs.
    pub fn profile_drawings(self) -> Result<Vec<Drawing>, String> {
        let mut outline = self.authored_outline();
        let owned: Vec<_> = self.footprint_outline().collect();
        self.resolve_profile(&mut outline, &owned)?;
        Ok(outline)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Copy,
    Partition,
    JoinPaths,
    Join,
    Joined,
    Release,
    CheckPaths,
    Check,
    Extend,
    Done,
}

/// [`BoardView::resolve_profile`] of the authored Board Outline and the footprint-owned paths,
/// one bounded decision per [`Self::step`]: one drawing of at most `MAX_POINTS` vertices copied,
/// sorted or released, a slice of at most [`PROFILE_OPS_PER_DECISION`] vertices of a drawing or
/// joined contour converted or copied, or at most [`PROFILE_OPS_PER_DECISION`] operations of the
/// join or the cutout placement check. The result and the first error are the ones
/// `resolve_profile` gives. Dropping it cancels.
pub(super) struct ProfileSteps {
    stage: Stage,
    owned: std::vec::IntoIter<Drawing>,
    drawing: usize,
    outline: Vec<Drawing>,
    open: bool,
    closed: bool,
    cutouts: Vec<Drawing>,
    segments: Vec<Drawing>,
    layer: Option<Uuid>,
    paths: Vec<OutlinePath>,
    holes: Vec<OutlinePath>,
    index: usize,
    join: Option<OutlineSteps>,
    contours: Vec<Vec<BoardPoint>>,
    vertex: usize,
    joined: Vec<Drawing>,
    check: Option<CutoutSteps>,
    extend: std::vec::IntoIter<Drawing>,
}

impl ProfileSteps {
    /// `owned` are the footprint-owned paths in [`BoardView::footprint_outline`] order.
    pub(super) fn new(owned: Vec<Drawing>) -> Self {
        Self {
            stage: Stage::Copy,
            owned: owned.into_iter(),
            drawing: 0,
            outline: Vec::new(),
            open: false,
            closed: false,
            cutouts: Vec::new(),
            segments: Vec::new(),
            layer: None,
            paths: Vec::new(),
            holes: Vec::new(),
            index: 0,
            join: None,
            contours: Vec::new(),
            vertex: 0,
            joined: Vec::new(),
            check: None,
            extend: Vec::new().into_iter(),
        }
    }

    /// One decision. `layers` are the Board Outline layers whose drawings are authored outline.
    pub(super) fn step(&mut self, view: BoardView<'_>, layers: &BTreeSet<Uuid>) -> Result<Option<Vec<Drawing>>, String> {
        match self.stage {
            Stage::Copy => {
                // Only Board Outline drawings are copied: other layers may hold filled artwork
                // of more than `MAX_POINTS` vertices.
                let drawing = match &view.project().board.drawings {
                    Some(data) => data.items.get(self.drawing).map(|drawing| layers.contains(&drawing.layer).then(|| drawing.clone())),
                    None => {
                        view.legacy_outline_drawing().filter(|_| self.drawing == 0).map(|drawing| layers.contains(&drawing.layer).then_some(drawing))
                    }
                };
                match drawing {
                    Some(outline) => {
                        if let Some(drawing) = outline {
                            if !self.owned.as_slice().is_empty() && !drawing.arcs.is_empty() {
                                return Err("Footprint outline paths do not yet support curved Board Outline drawings.".into());
                            }
                            count_work(drawing.points.len());
                            self.open |= !drawing.closed;
                            self.closed |= drawing.closed;
                            self.outline.push(drawing);
                        }
                        self.drawing += 1;
                    }
                    None => self.stage = Stage::Partition,
                }
            }
            Stage::Partition => match self.owned.next() {
                Some(drawing) if drawing.closed => self.cutouts.push(drawing),
                Some(drawing) => self.segments.push(drawing),
                None => {
                    let first = self.segments.first().or_else(|| self.cutouts.first().filter(|_| self.open));
                    self.layer = first.map(|drawing| drawing.layer);
                    self.index = 0;
                    self.vertex = 0;
                    self.stage = if self.layer.is_some() { Stage::JoinPaths } else { Stage::CheckPaths };
                }
            },
            Stage::JoinPaths => match self.outline.get(self.index).or_else(|| self.segments.get(self.index - self.outline.len())) {
                Some(drawing) => {
                    if convert_slice(&drawing.points, drawing.closed, &mut self.vertex, &mut self.paths) {
                        self.index += 1;
                    }
                }
                None => {
                    self.join = Some(OutlineSteps::contours(std::mem::take(&mut self.paths)));
                    self.stage = Stage::Join;
                }
            },
            Stage::Join => {
                let Some(join) = &mut self.join else { return Err("outline join disappeared".into()) };
                #[cfg(test)]
                let before = join.work();
                let result = join.step(PROFILE_OPS_PER_DECISION);
                #[cfg(test)]
                PROFILE_WORK.set(PROFILE_WORK.get() + (join.work() - before));
                match result {
                    Ok(false) => (),
                    Ok(true) => {
                        self.contours = join.take_contours();
                        self.join = None;
                        self.index = 0;
                        self.vertex = 0;
                        self.stage = Stage::Joined;
                    }
                    // Authored closed stock with cutouts only: a join failure keeps the drawings.
                    Err(_) if self.segments.is_empty() && self.closed => {
                        self.join = None;
                        self.index = 0;
                        self.vertex = 0;
                        self.stage = Stage::CheckPaths;
                    }
                    Err(error) => return Err(format!("Footprint outline paths do not form a valid Board Outline: {error}")),
                }
            }
            Stage::Joined => {
                let Some(contour) = self.contours.get_mut(self.index) else {
                    self.stage = Stage::Release;
                    return Ok(None);
                };
                if self.vertex == 0 {
                    self.joined.push(view.joined_drawing(self.index, self.layer.unwrap_or_default()));
                }
                let end = contour.len().min(self.vertex + PROFILE_OPS_PER_DECISION);
                if let Some(drawing) = self.joined.last_mut() {
                    drawing.points.extend(contour[self.vertex..end].iter().map(|&BoardPoint([x_nm, y_nm])| Point { x_nm, y_nm }));
                }
                count_work(end - self.vertex);
                if end == contour.len() {
                    // Free each contour once it is copied, so nothing large is dropped at once.
                    *contour = Vec::new();
                    self.index += 1;
                    self.vertex = 0;
                } else {
                    self.vertex = end;
                }
            }
            Stage::Release => {
                // The joined contours replace the authored drawings, released one per decision.
                if self.outline.pop().is_none() {
                    self.outline = std::mem::take(&mut self.joined);
                    self.contours = Vec::new();
                    self.index = 0;
                    self.vertex = 0;
                    self.stage = Stage::CheckPaths;
                }
            }
            Stage::CheckPaths => {
                if self.cutouts.is_empty() {
                    self.extend = Vec::new().into_iter();
                    self.stage = Stage::Extend;
                    return Ok(None);
                }
                // The stock is the outline's closed drawings, then each cutout becomes a hole.
                // A joined contour can have thousands of vertices, so each is converted in slices.
                match self.outline.get(self.index).or_else(|| self.cutouts.get(self.index - self.outline.len())) {
                    Some(drawing) if self.index < self.outline.len() => {
                        if !drawing.closed || convert_slice(&drawing.points, true, &mut self.vertex, &mut self.paths) {
                            self.index += 1;
                        }
                    }
                    Some(drawing) => {
                        if convert_slice(&drawing.points, true, &mut self.vertex, &mut self.holes) {
                            self.index += 1;
                        }
                    }
                    None => {
                        self.check = Some(CutoutSteps::new(std::mem::take(&mut self.paths), std::mem::take(&mut self.holes)));
                        self.stage = Stage::Check;
                    }
                }
            }
            Stage::Check => {
                let Some(check) = &mut self.check else { return Err("cutout check disappeared".into()) };
                #[cfg(test)]
                let before = check.work();
                let result = check.step(PROFILE_OPS_PER_DECISION);
                #[cfg(test)]
                PROFILE_WORK.set(PROFILE_WORK.get() + (check.work() - before));
                if result.map_err(|error| format!("Invalid footprint cutout placement: {error}"))? {
                    self.check = None;
                    self.extend = std::mem::take(&mut self.cutouts).into_iter();
                    self.stage = Stage::Extend;
                }
            }
            Stage::Extend => match self.extend.next() {
                Some(cutout) => self.outline.push(cutout),
                None => {
                    self.stage = Stage::Done;
                    return Ok(Some(std::mem::take(&mut self.outline)));
                }
            },
            Stage::Done => return Err("the profile was already resolved".into()),
        }
        Ok(None)
    }
}
