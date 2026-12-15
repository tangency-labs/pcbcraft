//! Copper moves need edge and containment decisions, not the DRC ambiguity report.
//! Enumerate the profile's edges once and union only closed boundaries that actually meet.
//! The profile is the one authoring checks: on a board whose footprints own outline paths, the
//! authored drawings are resolved with those cutouts and segments before the edges are walked.
//! Every part of that resolution is stepped, so a move never resolves the profile in one call.
use super::{ArcEdge, BoardView, CommandError, Contour, ContourEdge, Outline, OutlineContour, OutlineEdge, Point, Uuid, contour_edges_meet};
use crate::board::{
    cutouts::ProfileSteps,
    drawing::Drawing,
    setup::LayerPurpose,
    teardrop::spatial::{Hit, Index, Search},
};
use std::collections::BTreeSet;

#[cfg(test)]
thread_local! { pub(in crate::board) static STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
// Working-state entries freed by `MoveOutline::release`.
#[cfg(test)]
thread_local! { pub(in crate::board) static RELEASED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[derive(Default)]
pub(in crate::board) struct MoveOutline {
    outline: Outline,
    layers: BTreeSet<Uuid>,
    legacy: Option<Drawing>,
    // Footprint-owned paths are projected one per decision before the edge walk starts.
    owned_layer: Option<Uuid>,
    footprint: usize,
    path: usize,
    owned: Vec<Drawing>,
    resolving: Option<Box<ProfileSteps>>,
    collected: bool,
    // The resolved profile replaces the board's drawings only when a footprint owns a path.
    profile: Option<Vec<Drawing>>,
    drawing: usize,
    point: usize,
    index: Index,
    search: Option<Search>,
    // Tree payload addresses an edge plus its polygon, independent of drawing layer.
    indexed: Vec<(usize, usize)>,
    parent: Vec<usize>,
    size: Vec<usize>,
    roots: Vec<Option<usize>>,
}

impl MoveOutline {
    pub(in crate::board) fn new(view: BoardView<'_>) -> Self {
        // Footprint-owned paths are projected onto the first Board Outline layer, as in authoring.
        let layers: Vec<Uuid> = view.layers().into_iter().filter(|l| l.purpose == LayerPurpose::Outline).map(|l| l.id).collect();
        Self {
            owned_layer: layers.first().copied(),
            layers: layers.into_iter().collect(),
            legacy: view.legacy_outline_drawing(),
            ..Default::default()
        }
    }

    /// Project one footprint-owned path, or pass one footprint that has none left. After the last
    /// footprint, a board with such paths resolves the same profile as authoring, one bounded
    /// [`ProfileSteps`] decision per call: copying the authored drawings, the join and the cutout
    /// placement check are all stepped. A profile that authoring cannot resolve refuses the move.
    fn collect(&mut self, view: BoardView<'_>) -> Result<(), CommandError> {
        let board = &view.project().board;
        let Some(footprint) = board.footprints().get(self.footprint) else {
            match &mut self.resolving {
                Some(steps) => {
                    if let Some(profile) = steps.step(view, &self.layers).map_err(CommandError::InvalidParams)? {
                        self.resolving = None;
                        self.profile = Some(profile);
                        self.collected = true;
                    }
                }
                None if self.owned.is_empty() => self.collected = true,
                None => self.resolving = Some(Box::new(ProfileSteps::new(std::mem::take(&mut self.owned)))),
            }
            return Ok(());
        };
        let path = self
            .owned_layer
            .zip(board.definition_for(footprint))
            .and_then(|(layer, definition)| view.footprint_outline_path(layer, footprint, definition, self.path));
        match path {
            Some(path) => {
                self.owned.push(path);
                self.path += 1;
            }
            None => {
                self.footprint += 1;
                self.path = 0;
            }
        }
        Ok(())
    }

    /// At most sixteen footprint-path, profile, edge, search-node, drawing or component decisions per unit.
    pub(in crate::board) fn step(&mut self, view: BoardView<'_>) -> Result<Option<Outline>, CommandError> {
        for _ in 0..16 {
            #[cfg(test)]
            STEPS.set(STEPS.get() + 1);
            if !self.collected {
                self.collect(view)?;
                continue;
            }
            let drawing = match (&self.profile, &view.project().board.drawings) {
                (Some(profile), _) => profile.get(self.drawing),
                (None, Some(data)) => data.items.get(self.drawing),
                (None, None) => self.legacy.as_ref().filter(|_| self.drawing == 0),
            };
            let Some(drawing) = drawing else {
                let next = self.outline.component.len();
                if next == self.parent.len() {
                    return Ok(Some(std::mem::take(&mut self.outline)));
                }
                let root = self.root(next);
                let component = *self.roots[root].get_or_insert_with(|| {
                    self.outline.component_count += 1;
                    self.outline.component_count - 1
                });
                self.outline.component.push(component);
                continue;
            };
            if !self.layers.contains(&drawing.layer) {
                self.drawing += 1;
                continue;
            }
            self.outline.drawn = true;
            if self.point == 0 && self.search.is_none() && drawing.closed {
                self.parent.push(self.parent.len());
                self.size.push(1);
                self.roots.push(None);
                self.outline.polygons.push(OutlineContour {
                    edges: Vec::with_capacity(drawing.points.len()),
                    bounds: [i64::MAX, i64::MAX, i64::MIN, i64::MIN],
                    curved: !drawing.arcs.is_empty(),
                });
                self.outline.drawings.push(drawing.id);
            }
            let Some(&start) = drawing.points.get(self.point) else {
                self.drawing += 1;
                self.point = 0;
                continue;
            };
            let end = drawing.points[(self.point + 1) % drawing.points.len()];
            let arc = drawing.arcs.binary_search_by_key(&self.point, |arc| arc.edge).ok().map(|idx| ArcEdge {
                center: drawing.arcs[idx].center,
                start,
                end,
                direction: drawing.arcs[idx].direction,
            });
            if !drawing.closed {
                if self.point + 1 < drawing.points.len() {
                    self.outline.edges.push(OutlineEdge { drawing: drawing.id, closed: false, start, end, arc });
                }
                self.point += 1;
                continue;
            }
            let contour_edge = match arc {
                Some(arc) => ContourEdge::Arc(arc),
                None => ContourEdge::Line(start, end),
            };
            let eb = contour_edge.bounds();
            let shape = match arc {
                Some(_) => Contour::capsule(Point { x_nm: eb[0], y_nm: eb[1] }, Point { x_nm: eb[2], y_nm: eb[3] }, 0.),
                None => Contour::capsule(start, end, 0.),
            };
            let Some(search) = &mut self.search else {
                self.search = Some(Search::new(&self.index, &shape, Uuid::nil(), 0.));
                continue;
            };
            let polygon = self.parent.len() - 1;
            match search.next(&self.index)? {
                Hit::Pending => (),
                Hit::Candidate(i) => {
                    let (edge, other) = self.indexed[i];
                    let edge = &self.outline.edges[edge];
                    let other_edge = match edge.arc {
                        Some(arc) => ContourEdge::Arc(arc),
                        None => ContourEdge::Line(edge.start, edge.end),
                    };
                    if other != polygon && contour_edges_meet(contour_edge, other_edge) {
                        self.join(polygon, other);
                    }
                }
                Hit::Done => {
                    self.search = None;
                    let poly = &mut self.outline.polygons[polygon];
                    poly.bounds = [poly.bounds[0].min(eb[0]), poly.bounds[1].min(eb[1]), poly.bounds[2].max(eb[2]), poly.bounds[3].max(eb[3])];
                    poly.edges.push(contour_edge);
                    self.index.insert(&shape, &[Uuid::nil()], self.indexed.len());
                    self.indexed.push((self.outline.edges.len(), polygon));
                    self.outline.edges.push(OutlineEdge { drawing: drawing.id, closed: true, start, end, arc });
                    self.point += 1;
                }
            }
        }
        Ok(None)
    }

    /// Free at most `budget` working-state entries of a builder whose outline was taken: the
    /// edge index's arena nodes or emptied layer trees, then the resolved profile drawings and
    /// any unused footprint paths (one drawing each), then the outline layers, then the edge
    /// payload and union-find lists, whose elements are plain indices (one deallocation each).
    /// Returns the unused budget; a non-zero result means nothing is left but emptied containers,
    /// the legacy rectangle (four points) and a finished profile resolver, which is `None` here.
    pub(in crate::board) fn release(&mut self, budget: usize) -> usize {
        let mut left = self.index.release(budget);
        if let Some(profile) = &mut self.profile {
            while left > 0 && profile.pop().is_some() {
                left -= 1;
            }
        }
        while left > 0 && self.owned.pop().is_some() {
            left -= 1;
        }
        while left > 0 && self.layers.pop_first().is_some() {
            left -= 1;
        }
        if left > 0 && self.indexed.capacity() > 0 {
            self.indexed = Vec::new();
            left -= 1;
        }
        if left > 0 && self.parent.capacity() > 0 {
            self.parent = Vec::new();
            left -= 1;
        }
        if left > 0 && self.size.capacity() > 0 {
            self.size = Vec::new();
            left -= 1;
        }
        if left > 0 && self.roots.capacity() > 0 {
            self.roots = Vec::new();
            left -= 1;
        }
        #[cfg(test)]
        RELEASED.set(RELEASED.get() + budget - left);
        left
    }

    fn root(&self, mut i: usize) -> usize {
        while self.parent[i] != i {
            i = self.parent[i];
        }
        i
    }

    /// Union by size keeps the uncompressed lookup depth logarithmic even for a chain of touches.
    fn join(&mut self, left: usize, right: usize) {
        let (mut a, mut b) = (self.root(left), self.root(right));
        if a != b {
            if self.size[a] < self.size[b] {
                std::mem::swap(&mut a, &mut b);
            }
            self.parent[b] = a;
            self.size[a] += self.size[b];
        }
    }
}
