//! Resumable containment and blocking-edge selection for a moved taper.
use super::{
    CommandError, Contour, ContourEdge, Outline, Uuid, arc_horizontal_crossings, edge_order, outline_anchors, point_on_arc, point_on_segment,
    ray_crosses,
};

#[cfg(test)]
thread_local! { pub(in crate::board) static EDGE_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

/// A containment pass per core anchor, then one reduction over the addressable edges.
#[derive(Default)]
pub(in crate::board) struct MoveEdge {
    anchor: usize,
    polygon: usize,
    vertex: usize,
    inside: bool,
    on_boundary: bool,
    around: usize,
    // Smallest containing drawing ID in each component for the current anchor.
    drawings: Vec<Option<Uuid>>,
    innermost: Option<(i64, usize)>,
    outside: bool,
    target: Option<Uuid>,
    edge: usize,
    best: Option<(Uuid, f64, bool)>,
}

/// Stable blocking edge for an on-board or off-board contour.
pub(in crate::board) struct EdgeDecision {
    pub(in crate::board) outside: bool,
    pub(in crate::board) edge: (Uuid, f64, bool),
}

impl MoveEdge {
    /// Reserve space without walking the components or copying a growing lookup table.
    pub(in crate::board) fn new(outline: &Outline) -> Self {
        Self { drawings: Vec::with_capacity(outline.component_count), ..Self::default() }
    }

    /// Visit at most sixteen polygon edges, component decisions or distance candidates.
    pub(in crate::board) fn step(&mut self, outline: &Outline, contour: &Contour) -> Result<Option<EdgeDecision>, CommandError> {
        for _ in 0..16 {
            if let Some(point) = (!self.outside).then(|| outline_anchors(contour).nth(self.anchor)).flatten() {
                if let Some(poly) = outline.polygons.get(self.polygon) {
                    if let Some(&edge) = poly.edges.get(self.vertex) {
                        #[cfg(test)]
                        EDGE_VISITS.set(EDGE_VISITS.get() + 1);
                        match edge {
                            ContourEdge::Line(a, b) => {
                                if poly.curved {
                                    if point_on_segment(point, a, b) {
                                        self.on_boundary = true;
                                    } else {
                                        let dx = i128::from(b.x_nm - a.x_nm);
                                        let dy = i128::from(b.y_nm - a.y_nm);
                                        let px = i128::from(point.x_nm - a.x_nm);
                                        let py = i128::from(point.y_nm - a.y_nm);
                                        if (a.y_nm > point.y_nm) != (b.y_nm > point.y_nm) && (dx * py - dy * px).signum() == dy.signum() {
                                            self.inside = !self.inside;
                                        }
                                    }
                                } else {
                                    self.inside ^= ray_crosses(point, a, b);
                                }
                            }
                            ContourEdge::Arc(arc) => {
                                if point_on_arc(point, arc) {
                                    self.on_boundary = true;
                                } else if arc_horizontal_crossings(point, arc) % 2 == 1 {
                                    self.inside = !self.inside;
                                }
                            }
                        }
                        self.vertex += 1;
                    } else {
                        // Component numbers are assigned densely in polygon order by MoveOutline.
                        let c = outline.component[self.polygon];
                        if c == self.drawings.len() {
                            self.drawings.push(None);
                        }
                        if self.inside && !self.on_boundary {
                            let id = outline.drawings[self.polygon];
                            let slot = &mut self.drawings[c];
                            self.around += usize::from(slot.is_none());
                            *slot = Some(slot.map_or(id, |old| old.min(id)));
                            // Distinct boundary-disjoint components around the same point nest.
                            // Every inner boundary is strictly inside its outer boundary, so its
                            // rightmost x is strictly smaller. Meeting boundaries already share a
                            // component: choose by depth across components and by UUID within one.
                            let rank = (poly.bounds[2], c);
                            self.innermost = Some(self.innermost.map_or(rank, |old| old.min(rank)));
                        }
                        self.polygon += 1;
                        self.vertex = 0;
                        self.inside = false;
                        self.on_boundary = false;
                    }
                } else if self.around.is_multiple_of(2) {
                    self.outside = true;
                    self.target = self.innermost.and_then(|(_, c)| self.drawings[c]);
                } else {
                    self.anchor += 1;
                    self.polygon = 0;
                    self.around = 0;
                    self.innermost = None;
                    self.drawings.clear();
                }
            } else if let Some(edge) = outline.edges.get(self.edge) {
                #[cfg(test)]
                EDGE_VISITS.set(EDGE_VISITS.get() + 1);
                self.edge += 1;
                if (!self.outside || edge.closed) && self.target.is_none_or(|drawing| edge.drawing == drawing) {
                    let (gap, crosses) = edge.measure(contour);
                    let candidate = (edge.drawing, gap, crosses);
                    if self.best.as_ref().is_none_or(|best| edge_order(self.outside, &candidate, best).is_lt()) {
                        self.best = Some(candidate);
                    }
                }
            } else {
                let edge = self.best.ok_or_else(|| CommandError::Unavailable("teardrop outline has no addressable edges".into()))?;
                return Ok(Some(EdgeDecision { outside: self.outside, edge }));
            }
        }
        Ok(None)
    }
}
