//! Planar board material for Board Outlines with circular-arc edges.
//!
//! Only the fill construction works on straight-edged material. Each arc of a closed
//! Board Outline contour, including a cut-out, is replaced by chords between points on the arc,
//! so no flattened edge lies farther than [`OUTLINE_CHORD_ERROR_NM`] from the true curve. The
//! flattened material reports that distance, and its users keep that much more room from the
//! flattened edges, so their clearances still hold from the true arcs. Nothing here changes the
//! document: the flattened material is derived each time it is needed.

use super::{ContourEdge, Outline, OutlineContour, in_contour};
use crate::{
    board::geometry::{ArcEdge, arc_angles, arc_radius},
    schematic::Point,
};
use pcbcraft_geometry::{
    planar::{Edge, Operation, Regions, TOLERANCE_NM},
    substrate::{self, BoardPoint, MAX_OUTLINE_POINTS, OutlinePath},
};

#[cfg(test)]
mod tests;

/// The largest distance, in nanometres, between a flattened curved Board Outline edge and the
/// true arc it replaces, including the rounding of chord ends to whole nanometres.
pub(in crate::board) const OUTLINE_CHORD_ERROR_NM: i64 = 1_000;

/// The part of [`OUTLINE_CHORD_ERROR_NM`] kept for rounding chord ends to whole nanometres
/// (at most half a nanometre on each axis) and for an authored arc end that lies up to 1 nm off
/// the circle through its start, as drawing validation allows.
const ROUNDING_NM: f64 = 2.0;

/// The widest angle one chord may span, so even an arc with a tiny radius keeps several chords.
const MAX_CHORD_ANGLE: f64 = std::f64::consts::FRAC_PI_4;

/// Board material with every curved edge flattened to chords.
pub(in crate::board) struct FlatMaterial {
    /// Material of the board, resolved by the same even-odd nesting as DRC.
    pub(in crate::board) board: Regions,
    /// The largest distance between a flattened edge and the authored outline: zero when every
    /// closed contour is straight, otherwise [`OUTLINE_CHORD_ERROR_NM`]. Flattened material can
    /// lie this far on either side of the true edge, so a clearance measured from the flattened
    /// edges must be this much larger to hold from the authored one.
    pub(in crate::board) chord_error_nm: i64,
}

impl Outline {
    /// Whether any closed outline contour contains a circular-arc edge.
    pub(in crate::board) fn has_curved_contours(&self) -> bool {
        self.polygons.iter().any(|contour| contour.curved)
    }

    /// Whether the Board Outline includes any open path edges.
    pub(in crate::board) fn has_open_edges(&self) -> bool {
        self.edges.iter().any(|edge| !edge.closed)
    }

    /// Whether any closed Board Outline contours meet or cross.
    pub(in crate::board) fn has_ambiguous_contours(&self) -> bool {
        !self.ambiguous.is_empty()
    }

    /// Return any footprint cut-out resolution failure recorded on the outline.
    pub(in crate::board) fn check_cutouts(&self) -> Result<(), String> {
        if let Some((_, _, error)) = &self.cutout_error {
            return Err(error.clone());
        }
        Ok(())
    }

    /// Build exact planar clearance exclusions around every open Board Outline edge, or
    /// `None` when the outline has no open paths.
    ///
    /// # Errors
    /// Refuses non-positive clearance, invalid open arc edges, or geometry the planar kernel
    /// cannot construct or union.
    pub(in crate::board) fn open_edge_exclusions(&self, clearance_nm: i64) -> Result<Option<Regions>, String> {
        let mut exclusions = Vec::new();
        for edge in self.edges.iter().filter(|edge| !edge.closed) {
            if clearance_nm <= 0 {
                return Err("Open Board Outline clearance exclusion requires a positive margin.".into());
            }
            let region = match edge.arc {
                None => Regions::rounded_core(&[[edge.start.x_nm, edge.start.y_nm], [edge.end.x_nm, edge.end.y_nm]], clearance_nm as f64)
                    .map_err(|error| error.to_string())?,
                Some(arc) => {
                    let geometry = crate::board::arc::geometry::ArcGeometry::from_edge(arc)?;
                    crate::board::fill::arcs::exclusion(&geometry, clearance_nm)?
                }
            };
            exclusions.push(region);
        }
        if exclusions.is_empty() {
            return Ok(None);
        }
        Regions::union_all(&exclusions).map(Some).map_err(|error| error.to_string())
    }

    /// Validate `copper` against every open Board Outline edge using the original straight
    /// segments and circular arcs, matching DRC's outline contract. Returns `Ok(true)` when
    /// there are no open edges.
    ///
    /// # Errors
    /// Propagates planar clearance-query failures.
    pub(in crate::board) fn clears_open_edges(&self, copper: &Regions, clearance_nm: i64) -> Result<bool, String> {
        use crate::board::geometry::radial_join;

        let xy = |p: Point| [p.x_nm as f64, p.y_nm as f64];
        for edge in self.edges.iter().filter(|edge| !edge.closed) {
            let violation = match edge.arc {
                None => segment_violates_copper(copper, xy(edge.start), xy(edge.end), clearance_nm)?,
                Some(arc) => {
                    if let Some(((x, y), (u, v))) = radial_join(arc)
                        && segment_violates_copper(copper, [x, y], [u, v], clearance_nm)?
                    {
                        return Ok(false);
                    }
                    let (start, sweep, sign) = arc_angles(arc);
                    arc_violates_copper(copper, xy(arc.center), arc_radius(arc), start, sign * sweep, clearance_nm)?
                }
            };
            if violation {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Validate each connected piece against the original outline's resolved component boundaries
    /// and open Board Outline edges, never the pour polygon. Single-contour components check their
    /// original contour edges directly; multi-contour components whose drawings meet are unioned
    /// exactly first so internal unioned edges do not reject clearance-compliant copper while
    /// every outer and hole boundary of the union is still enforced. Open Board Outline edges are
    /// checked against the same copper to match DRC's outline contract. Since no physical boundary
    /// edge may cross the copper, one on-board witness per piece also excludes copper wholly
    /// outside the board or wholly inside a cut-out.
    pub(in crate::board) fn clears_copper(&self, copper: &Regions, clearance_nm: i64) -> Result<bool, String> {
        use crate::board::geometry::radial_join;

        self.check_cutouts()?;
        let unions = self.resolved_component_unions()?;
        let xy = |p: Point| [p.x_nm as f64, p.y_nm as f64];

        // Check every single-contour component against its original authored edges.
        for (contour, &component) in self.polygons.iter().zip(&self.component) {
            if unions[component].is_some() {
                continue;
            }
            for edge in &contour.edges {
                let violation = match *edge {
                    ContourEdge::Line(a, b) => segment_violates_copper(copper, xy(a), xy(b), clearance_nm)?,
                    ContourEdge::Arc(arc) => {
                        if let Some(((x, y), (u, v))) = radial_join(arc)
                            && segment_violates_copper(copper, [x, y], [u, v], clearance_nm)?
                        {
                            return Ok(false);
                        }
                        let (start, sweep, sign) = arc_angles(arc);
                        arc_violates_copper(copper, xy(arc.center), arc_radius(arc), start, sign * sweep, clearance_nm)?
                    }
                };
                if violation {
                    return Ok(false);
                }
            }
        }

        // Check every multi-contour component against the exact outer and hole boundaries of its
        // union, excluding internal edges swallowed by the union.
        for union in unions.iter().flatten() {
            for boundary in union.boundaries().map_err(|e| e.to_string())? {
                for loop_edges in std::iter::once(&boundary.outer).chain(&boundary.holes) {
                    let count = loop_edges.len();
                    for (index, &edge) in loop_edges.iter().enumerate() {
                        let violation = match edge {
                            Edge::Line { start_nm } => {
                                let (Edge::Line { start_nm: end_nm } | Edge::Arc { start_nm: end_nm, .. }) = loop_edges[(index + 1) % count];
                                segment_violates_copper(copper, start_nm, end_nm, clearance_nm)?
                            }
                            Edge::Arc { start_nm, center_nm, radius_nm, sweep_rad } => {
                                let start = (start_nm[1] - center_nm[1]).atan2(start_nm[0] - center_nm[0]);
                                arc_violates_copper(copper, center_nm, radius_nm, start, sweep_rad, clearance_nm)?
                            }
                        };
                        if violation {
                            return Ok(false);
                        }
                    }
                }
            }
        }

        // Open Board Outline paths still count as clearance edges (see `Outline` and `check_outline`).
        if !self.clears_open_edges(copper, clearance_nm)? {
            return Ok(false);
        }

        // At zero clearance even every vertex can lie on the outline (for example,
        // a diamond inscribed in a circular hole). Classify a strict interior grid
        // point instead. Erosion only proposes a witness; check it against the
        // original island, never against another island or the eroded shape.
        if clearance_nm == 0 {
            for island in copper.islands() {
                let point = interior_witness(&island)?;
                if !self.on_board_resolved(point, unions)? {
                    return Ok(false);
                }
            }
            return Ok(true);
        }
        // Positive integer clearance exceeds the displacement from rounding.
        for boundary in copper.boundaries().map_err(|e| e.to_string())? {
            let (Edge::Line { start_nm } | Edge::Arc { start_nm, .. }) = boundary.outer.first().ok_or("Empty copper boundary")?;
            if !self.on_board_resolved(Point { x_nm: start_nm[0].round() as i64, y_nm: start_nm[1].round() as i64 }, unions)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Resolve the exact original board material without chord flattening or sub-micron fill
    /// insets, preserving true circular arcs, component unions and even-odd cut-out nesting.
    /// Straight-only outlines return the exact material of [`Outline::closed_material`].
    ///
    /// # Errors
    /// Refuses an outline whose footprint cut-outs do not fit it, a self-crossing curved contour,
    /// or contours the planar kernel cannot build.
    pub(in crate::board) fn exact_material(&self) -> Result<Regions, String> {
        if !self.has_curved_contours() {
            let (board, _) = self.closed_material()?;
            return Ok(board);
        }
        self.check_cutouts()?;
        let unions = self.resolved_component_unions()?;
        let mut components = vec![None; self.component_count];
        for (index, union) in unions.iter().enumerate() {
            if let Some(region) = union {
                components[index] = Some(region.clone());
            }
        }
        for (contour, &component) in self.polygons.iter().zip(&self.component) {
            if components[component].is_none() {
                components[component] = Some(exact_contour_material(contour)?);
            }
        }
        let depths = self.component_depths_resolved(unions)?;
        let nested = components
            .into_iter()
            .zip(depths)
            .map(|(material, depth)| Ok((depth, material.unwrap_or_default())))
            .collect::<Result<Vec<_>, String>>()?;
        even_odd(nested)
    }

    /// Resolve the board material like [`Outline::closed_material`], also when closed contours,
    /// including cut-outs, have circular-arc edges. Straight outlines give exactly the board
    /// material of [`Outline::closed_material`] and a chord error of zero. With any curved
    /// contour, each arc is flattened by [`arc_chords`] and the contours are nested by their true
    /// arcs, so a cut-out is removed and a contour inside it is board again.
    ///
    /// # Errors
    /// Refuses an outline whose footprint cut-outs do not fit it, an outline that needs more than
    /// [`MAX_OUTLINE_POINTS`] flattened points, and contours the planar kernel cannot build.
    pub(in crate::board) fn flattened_material(&self, clearance_nm: i64) -> Result<FlatMaterial, String> {
        if !self.has_curved_contours() {
            let (board, _) = self.closed_material()?;
            return Ok(FlatMaterial { board, chord_error_nm: 0 });
        }
        self.check_cutouts()?;
        // Spend the point budget before building anything, so a refusal costs no kernel work.
        let mut budget = MAX_OUTLINE_POINTS;
        // Below the default tolerance use half the budget for chords and half to remove
        // uncertain stock. This also works at zero clearance, where no finite count of
        // inscribed chords alone could keep a circular void clear. Leave 2 nm for the offset.
        let guard = if clearance_nm < OUTLINE_CHORD_ERROR_NM { OUTLINE_CHORD_ERROR_NM / 2 } else { 0 };
        let tolerance = if guard == 0 { OUTLINE_CHORD_ERROR_NM } else { guard - 2 };
        let flattened = self.polygons.iter().map(|contour| flatten(contour, &mut budget, tolerance)).collect::<Result<Vec<_>, _>>()?;
        let mut components = vec![Vec::new(); self.component_count];
        for (points, &component) in flattened.into_iter().zip(&self.component) {
            components[component].push(contour_material(&points)?);
        }
        let unions = self.resolved_component_unions()?;
        let nested = components
            .iter()
            .zip(self.component_depths_resolved(unions)?)
            .map(|(parts, depth)| Ok((depth, Regions::union_all(parts).map_err(|error| error.to_string())?)))
            .collect::<Result<Vec<_>, String>>()?;
        let mut board = even_odd(nested)?;
        if guard > 0 {
            board = board.offset_line_arc(-guard).map_err(|error| error.to_string())?;
        }
        Ok(FlatMaterial { board, chord_error_nm: OUTLINE_CHORD_ERROR_NM })
    }

    /// Lazily build the exact union for each multi-contour component (`None` for single-contour
    /// components). Cached on the outline so repeated island checks pay the union once.
    fn resolved_component_unions(&self) -> Result<&[Option<Regions>], String> {
        self.resolved_unions
            .get_or_init(|| {
                let mut counts = vec![0usize; self.component_count];
                for &component in &self.component {
                    counts[component] += 1;
                }
                let mut grouped = vec![Vec::new(); self.component_count];
                for (contour, &component) in self.polygons.iter().zip(&self.component) {
                    if counts[component] > 1 {
                        grouped[component].push(exact_contour_material(contour)?);
                    }
                }
                grouped
                    .into_iter()
                    .map(|parts| if parts.is_empty() { Ok(None) } else { Regions::union_all(&parts).map(Some).map_err(|error| error.to_string()) })
                    .collect()
            })
            .as_deref()
            .map_err(Clone::clone)
    }

    /// Even-odd parity of the boundary-meeting components containing `point`, using the exact
    /// union for multi-contour components so a point on an internal seam between meeting drawings
    /// stays inside its component.
    fn on_board_resolved(&self, point: Point, unions: &[Option<Regions>]) -> Result<bool, String> {
        let mut around = 0usize;
        for union in unions.iter().flatten() {
            if union.contains([point.x_nm, point.y_nm]).map_err(|e| e.to_string())? == Some(true) {
                around += 1;
            }
        }
        for (contour, &component) in self.polygons.iter().zip(&self.component) {
            if unions[component].is_none() && in_contour(point, contour) {
                around += 1;
            }
        }
        Ok(around % 2 == 1)
    }

    /// The number of other boundary-meeting components around each component, decided with the
    /// true arcs at the first vertex of its first contour. Components never meet one another, so
    /// that one vertex is inside another component exactly when the whole component is.
    fn component_depths_resolved(&self, unions: &[Option<Regions>]) -> Result<Vec<usize>, String> {
        let mut first = vec![None; self.component_count];
        for (contour, &component) in self.polygons.iter().zip(&self.component) {
            if first[component].is_none() {
                first[component] = contour.edges.first().map(|edge| edge.start());
            }
        }
        first
            .iter()
            .enumerate()
            .map(|(index, vertex)| {
                let Some(vertex) = *vertex else { return Ok(0) };
                let mut depth = 0usize;
                for (other, union) in unions.iter().enumerate() {
                    if other != index
                        && let Some(region) = union
                        && region.contains([vertex.x_nm, vertex.y_nm]).map_err(|e| e.to_string())? == Some(true)
                    {
                        depth += 1;
                    }
                }
                for (contour, &component) in self.polygons.iter().zip(&self.component) {
                    if component != index && unions[component].is_none() && in_contour(vertex, contour) {
                        depth += 1;
                    }
                }
                Ok(depth)
            })
            .collect()
    }
}

impl crate::board::view::BoardView<'_> {
    /// The exact planar board material of a Board Outline made of closed drawings, in editor
    /// nanometres. A circular arc stays an arc, a contour inside board is a cut-out and a contour
    /// inside a cut-out is board again. Nothing is flattened and the document does not change.
    ///
    /// # Errors
    /// Refuses a board without a closed Board Outline drawing, footprint cut-outs that do not
    /// fit the outline, an open Board Outline path, contours that cross or touch themselves or
    /// one another, and contours the planar kernel cannot build.
    pub fn exact_outline_material(self) -> Result<Regions, String> {
        let outline = self.outline_edges();
        outline.check_cutouts()?;
        if outline.has_open_edges() {
            return Err("An exact curved board needs closed Board Outline drawings. Join the open paths into closed drawings.".into());
        }
        if outline.polygons.is_empty() {
            return Err("Draw a closed Board Outline before building the exact board material.".into());
        }
        if outline.has_ambiguous_contours() || outline.polygons.iter().any(|contour| !contour.is_simple()) {
            return Err("Board Outline contours cross or touch.".into());
        }
        outline.exact_material()
    }
}

/// Whether a straight edge penetrates `copper` (at zero clearance) or comes closer than
/// `clearance_nm` (within [`crate::board::arc::geometry::CONTACT_TOLERANCE_NM`]).
///
/// # Errors
/// Propagates planar clearance-query failures.
fn segment_violates_copper(copper: &Regions, a: [f64; 2], b: [f64; 2], clearance_nm: i64) -> Result<bool, String> {
    let result = if clearance_nm == 0 {
        copper.segment_penetrates(a, b)
    } else {
        let required = clearance_nm as f64 - crate::board::arc::geometry::CONTACT_TOLERANCE_NM;
        copper.segment_gap_nm(a, b).map(|gap| gap.is_some_and(|distance| distance < required))
    };
    result.map_err(|error| error.to_string())
}

/// Whether a circular arc penetrates `copper` (at zero clearance) or comes closer than
/// `clearance_nm` (within [`crate::board::arc::geometry::CONTACT_TOLERANCE_NM`]).
///
/// # Errors
/// Propagates planar clearance-query failures.
fn arc_violates_copper(copper: &Regions, center: [f64; 2], radius: f64, start: f64, sweep: f64, clearance_nm: i64) -> Result<bool, String> {
    let result = if clearance_nm == 0 {
        copper.arc_penetrates(center, radius, start, sweep)
    } else {
        let required = clearance_nm as f64 - crate::board::arc::geometry::CONTACT_TOLERANCE_NM;
        copper.arc_gap_nm(center, radius, start, sweep).map(|gap| gap.is_some_and(|distance| distance < required))
    };
    result.map_err(|error| error.to_string())
}

/// Build the exact planar region inside one closed contour without approximating its arcs.
///
/// # Errors
/// Refuses a self-crossing curved contour, an invalid arc, or a contour the planar kernel cannot
/// build.
fn exact_contour_material(contour: &OutlineContour) -> Result<Regions, String> {
    if !contour.curved {
        let points: Vec<_> = contour.edges.iter().map(|edge| edge.start()).collect();
        return contour_material(&points);
    }
    if !contour.is_simple() {
        return Err("A curved Board Outline drawing crosses itself.".into());
    }
    let mut edges = Vec::with_capacity(contour.edges.len());
    for &edge in &contour.edges {
        match edge {
            ContourEdge::Line(start, end) => {
                if start != end {
                    edges.push(Edge::Line { start_nm: [start.x_nm as f64, start.y_nm as f64] });
                }
            }
            ContourEdge::Arc(arc) => {
                let (start, sweep, sign) = arc_angles(arc);
                let radius = arc_radius(arc);
                if !start.is_finite() || !sweep.is_finite() || !radius.is_finite() || sweep <= 0.0 || radius <= 0.0 {
                    return Err("The curved Board Outline has an invalid arc.".into());
                }
                edges.push(Edge::Arc {
                    start_nm: [arc.start.x_nm as f64, arc.start.y_nm as f64],
                    center_nm: [arc.center.x_nm as f64, arc.center.y_nm as f64],
                    radius_nm: radius,
                    sweep_rad: sign * sweep,
                });
                if let Some(((x, y), (u, v))) = crate::board::geometry::radial_join(arc)
                    && (u - x).hypot(v - y) > TOLERANCE_NM
                {
                    edges.push(Edge::Line { start_nm: [x, y] });
                }
            }
        }
    }
    Regions::line_arc_loop(&edges).map_err(|error| error.to_string())
}

/// Try the centre first, then move a few grid steps inside concave or hollow copper.
/// Refuse an unresolved island rather than choosing a side of a tangent boundary.
fn interior_witness(island: &Regions) -> Result<Point, String> {
    use pcbcraft_geometry::planar::Edge;

    let check = |[x, y]: [f64; 2]| {
        let point = Point { x_nm: x.round() as i64, y_nm: y.round() as i64 };
        island.contains([point.x_nm, point.y_nm]).map(|inside| (inside == Some(true)).then_some(point)).map_err(|e| e.to_string())
    };
    let [left, top, right, bottom] = island.bounds_nm().ok_or("Empty copper island")?;
    if let Some(point) = check([left.midpoint(right), top.midpoint(bottom)])? {
        return Ok(point);
    }
    let inset = island.offset_line_arc(-4).map_err(|e| format!("Cannot establish an interior copper point: {e}"))?;
    for boundary in inset.boundaries().map_err(|e| e.to_string())? {
        if let Some(Edge::Line { start_nm } | Edge::Arc { start_nm, .. }) = boundary.outer.first()
            && let Some(point) = check(*start_nm)?
        {
            return Ok(point);
        }
    }
    Err("Cannot establish an interior copper point for the zero-clearance Board Outline check.".into())
}

/// Combine component material by even-odd nesting, as [`Outline::closed_material`] does: a
/// component at even depth adds board inside the ones around it and one at odd depth removes it,
/// shallowest first.
///
/// # Errors
/// Returns the planar kernel's message when a union or difference fails.
fn even_odd(mut nested: Vec<(usize, Regions)>) -> Result<Regions, String> {
    if nested.iter().all(|(depth, _)| depth.is_multiple_of(2)) {
        let all: Vec<_> = nested.into_iter().map(|(_, material)| material).collect();
        return Regions::union_all(&all).map_err(|error| error.to_string());
    }
    nested.sort_by_key(|(depth, _)| *depth);
    let mut board = Regions::union_all(&[]).map_err(|error| error.to_string())?;
    for (depth, material) in &nested {
        let operation = if depth.is_multiple_of(2) { Operation::Union } else { Operation::Difference };
        board = board.boolean(material, operation).map_err(|error| error.to_string())?;
    }
    Ok(board)
}

/// The material inside one flattened contour. Contours of up to 256 points, the most a planar
/// polygon takes, are built directly; longer ones go through the substrate outline assembler,
/// which also refuses a contour that crosses or touches itself.
///
/// # Errors
/// Returns the planar kernel's or the outline assembler's message.
fn contour_material(points: &[Point]) -> Result<Regions, String> {
    if points.len() <= 256 {
        return Regions::polygon(&points.iter().map(|point| [point.x_nm, point.y_nm]).collect::<Vec<_>>()).map_err(|error| error.to_string());
    }
    let path = OutlinePath { points: points.iter().map(|point| BoardPoint([point.x_nm, point.y_nm])).collect(), closed: true };
    substrate::planar_outline(&[path]).map_err(|error| error.to_string())
}

/// The vertices of one closed contour with each arc replaced by [`arc_chords`]: every edge's
/// authored start, then the chord ends inside an arc's sweep. Repeated points that rounding can
/// produce are dropped, and the points are taken from `budget`.
///
/// # Errors
/// Refuses a contour that needs more points than remain in `budget`.
fn flatten(contour: &OutlineContour, budget: &mut usize, tolerance: i64) -> Result<Vec<Point>, String> {
    // Even an accurate chord can cross a shallow cut-out's return. Keep the source
    // edge of each segment so only the arcs involved need a finer subdivision.
    let mut counts = vec![1; contour.edges.len()];
    loop {
        let mut segments = Vec::new();
        let mut spent = 0;
        for (index, &edge) in contour.edges.iter().enumerate() {
            let mut start = edge.start();
            let (inside, end) = match edge {
                ContourEdge::Line(_, end) => (Vec::new(), end),
                ContourEdge::Arc(arc) => (arc_chords(arc, tolerance, counts[index])?, arc.end),
            };
            counts[index] = inside.len() + 1;
            spent += counts[index];
            if spent > *budget {
                return Err(too_many_points(tolerance));
            }
            for point in inside.into_iter().chain([end]) {
                if start != point {
                    segments.push((ContourEdge::Line(start, point), index));
                    start = point;
                }
            }
        }
        if !contour.curved || !refine_crossings(&segments, contour, &mut counts)? {
            *budget -= spent;
            return Ok(segments.iter().map(|(edge, _)| edge.start()).collect());
        }
    }
}

/// Double the chord counts of arcs whose chords meet away from a shared corner.
/// Each retry increases the total subdivision count, capped by the outline budget.
///
/// # Errors
/// A crossing between two straight edges cannot be repaired by refining arcs.
fn refine_crossings(segments: &[(ContourEdge, usize)], contour: &OutlineContour, counts: &mut [usize]) -> Result<bool, String> {
    let mut refine = vec![false; counts.len()];
    for (i, &(first, a)) in segments.iter().enumerate() {
        for (j, &(second, b)) in segments.iter().enumerate().skip(i + 1) {
            let conflict = if j == i + 1 {
                super::neighbours_cross(first, second, &[second.start()])
            } else if i == 0 && j + 1 == segments.len() {
                super::neighbours_cross(second, first, &[first.start()])
            } else {
                super::contour_edges_meet(first, second)
            };
            if conflict {
                let mut repairable = false;
                for index in [a, b] {
                    if matches!(contour.edges[index], ContourEdge::Arc(_)) {
                        refine[index] = true;
                        repairable = true;
                    }
                }
                if !repairable {
                    return Err("Straight edges of the Board Outline overlap or cross.".to_string());
                }
            }
        }
    }
    for (count, &split) in counts.iter_mut().zip(&refine) {
        if split {
            *count *= 2;
        }
    }
    Ok(refine.contains(&true))
}

/// The chord ends strictly inside one arc's sweep, in sweep order, on the circle through the
/// arc's start and rounded to whole nanometres. The chords are of equal angle and just narrow
/// enough that, with the rounding, none lies farther than `tolerance` from the arc; none spans
/// more than [`MAX_CHORD_ANGLE`]. An arc spanning one chord has no interior end.
///
/// # Errors
/// Refuses an invalid arc or one that needs more than [`MAX_OUTLINE_POINTS`] chords.
fn arc_chords(arc: ArcEdge, tolerance: i64, minimum: usize) -> Result<Vec<Point>, String> {
    let (start, sweep, sign) = arc_angles(arc);
    let radius = arc_radius(arc);
    if !sweep.is_finite() || !radius.is_finite() || sweep <= 0. || radius <= 0. {
        return Err("The curved Board Outline has an invalid arc.".to_string());
    }
    // A chord spanning angle θ is at most r·(1 − cos(θ/2)) from its arc.
    let sagitta = tolerance as f64 - ROUNDING_NM;
    let widest = if sagitta < radius { (2. * (1. - sagitta / radius).acos()).min(MAX_CHORD_ANGLE) } else { MAX_CHORD_ANGLE };
    let chords = (sweep / widest).ceil();
    if chords.is_nan() || chords > MAX_OUTLINE_POINTS as f64 || minimum > MAX_OUTLINE_POINTS {
        return Err(too_many_points(tolerance));
    }
    let chords = (chords as usize).max(minimum);
    let step = sweep / chords as f64;
    let (x, y) = (arc.center.x_nm as f64, arc.center.y_nm as f64);
    Ok((1..chords)
        .map(|index| {
            let angle = start + sign * step * index as f64;
            Point { x_nm: (x + radius * angle.cos()).round() as i64, y_nm: (y + radius * angle.sin()).round() as i64 }
        })
        .collect())
}

/// The refusal for a curved outline that needs more flattened points than the board allows.
fn too_many_points(tolerance: i64) -> String {
    let limit = if tolerance % 1_000 == 0 { format!("{} µm", tolerance / 1_000) } else { format!("{tolerance} nm") };
    format!("The curved Board Outline needs more than {MAX_OUTLINE_POINTS} points to keep its arcs within {limit}. Use fewer or shorter arcs.")
}
