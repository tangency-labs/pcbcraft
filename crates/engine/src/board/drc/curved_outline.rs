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
    planar::{Operation, Regions},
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

/// Board material with every curved edge flattened to chords, and the voids enclosed by it.
pub(in crate::board) struct FlatMaterial {
    /// Material of the board, resolved by the same even-odd nesting as DRC.
    pub(in crate::board) board: Regions,
    /// Enclosed voids, such as cut-outs, flattened in the same way.
    pub(in crate::board) voids: Regions,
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

    /// Return any footprint cut-out resolution failure recorded on the outline.
    pub(in crate::board) fn check_cutouts(&self) -> Result<(), String> {
        if let Some((_, _, error)) = &self.cutout_error {
            return Err(error.clone());
        }
        Ok(())
    }

    /// Validate each connected piece against the original outline, never the pour polygon.
    /// Since no physical edge may cross the copper, one on-board witness per piece also
    /// excludes copper wholly outside the board or wholly inside a cut-out.
    pub(in crate::board) fn clears_copper(&self, copper: &Regions, clearance_nm: i64) -> Result<bool, String> {
        use crate::board::{arc::geometry::CONTACT_TOLERANCE_NM, geometry::radial_join};
        use pcbcraft_geometry::planar::Edge;

        self.check_cutouts()?;

        let xy = |p: Point| [p.x_nm as f64, p.y_nm as f64];
        let required = clearance_nm as f64 - CONTACT_TOLERANCE_NM;
        let line = |a, b| {
            if clearance_nm == 0 {
                copper.segment_penetrates(a, b)
            } else {
                copper.segment_gap_nm(a, b).map(|gap| gap.is_some_and(|distance| distance < required))
            }
        };
        for edge in self.polygons.iter().flat_map(|p| &p.edges) {
            let violation = match *edge {
                ContourEdge::Line(a, b) => line(xy(a), xy(b)),
                ContourEdge::Arc(arc) => {
                    if let Some(((x, y), (u, v))) = radial_join(arc)
                        && line([x, y], [u, v]).map_err(|e| e.to_string())?
                    {
                        return Ok(false);
                    }
                    let (start, sweep, sign) = arc_angles(arc);
                    if clearance_nm == 0 {
                        copper.arc_penetrates(xy(arc.center), arc_radius(arc), start, sign * sweep)
                    } else {
                        copper
                            .arc_gap_nm(xy(arc.center), arc_radius(arc), start, sign * sweep)
                            .map(|gap| gap.is_some_and(|distance| distance < required))
                    }
                }
            };
            if violation.map_err(|e| e.to_string())? {
                return Ok(false);
            }
        }
        // At zero clearance even every vertex can lie on the outline (for example,
        // a diamond inscribed in a circular hole). Classify a strict interior grid
        // point instead. Erosion only proposes a witness; check it against the
        // original island, never against another island or the eroded shape.
        if clearance_nm == 0 {
            for island in copper.islands() {
                let point = interior_witness(&island)?;
                if !self.on_board(point) {
                    return Ok(false);
                }
            }
            return Ok(true);
        }
        // Positive integer clearance exceeds the displacement from rounding.
        for boundary in copper.boundaries().map_err(|e| e.to_string())? {
            let (Edge::Line { start_nm } | Edge::Arc { start_nm, .. }) = boundary.outer.first().ok_or("Empty copper boundary")?;
            if !self.on_board(Point { x_nm: start_nm[0].round() as i64, y_nm: start_nm[1].round() as i64 }) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Resolve the board material and its enclosed voids like [`Outline::closed_material`], also
    /// when closed contours, including cut-outs, have circular-arc edges. Straight outlines give
    /// exactly the result of [`Outline::closed_material`] and a chord error of zero. With any
    /// curved contour, each arc is flattened by [`arc_chords`] and the contours are nested by
    /// their true arcs, so a cut-out is a void and a contour inside it is board again.
    ///
    /// # Errors
    /// Refuses an outline whose footprint cut-outs do not fit it, an outline that needs more than
    /// [`MAX_OUTLINE_POINTS`] flattened points, and contours the planar kernel cannot build.
    pub(in crate::board) fn flattened_material(&self, clearance_nm: i64) -> Result<FlatMaterial, String> {
        if !self.has_curved_contours() {
            let (board, voids) = self.closed_material()?;
            return Ok(FlatMaterial { board, voids, chord_error_nm: 0 });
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
        let nested = components
            .iter()
            .zip(self.component_depths())
            .map(|(parts, depth)| Ok((depth, Regions::union_all(parts).map_err(|error| error.to_string())?)))
            .collect::<Result<Vec<_>, String>>()?;
        let (mut board, mut voids) = even_odd(nested)?;
        if guard > 0 {
            board = board.offset_line_arc(-guard).map_err(|error| error.to_string())?;
            if !voids.is_empty() {
                voids = voids.offset_line_arc(guard).map_err(|error| error.to_string())?;
            }
        }
        Ok(FlatMaterial { board, voids, chord_error_nm: OUTLINE_CHORD_ERROR_NM })
    }

    /// The number of other boundary-meeting components around each component, decided with the
    /// true arcs at the first vertex of its first contour. Components never meet one another, so
    /// that one vertex is inside a contour of another component exactly when the whole component
    /// is; a vertex inside several contours of one component counts that component once.
    fn component_depths(&self) -> Vec<usize> {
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
                let Some(vertex) = *vertex else { return 0 };
                let mut around = vec![false; self.component_count];
                for (contour, &component) in self.polygons.iter().zip(&self.component) {
                    if component != index && !around[component] && in_contour(vertex, contour) {
                        around[component] = true;
                    }
                }
                around.iter().filter(|&&inside| inside).count()
            })
            .collect()
    }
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
/// shallowest first. Voids are the material of every component that is not board.
///
/// # Errors
/// Returns the planar kernel's message when a union or difference fails.
fn even_odd(mut nested: Vec<(usize, Regions)>) -> Result<(Regions, Regions), String> {
    let all: Vec<_> = nested.iter().map(|(_, material)| material.clone()).collect();
    let union = Regions::union_all(&all).map_err(|error| error.to_string())?;
    if nested.iter().all(|(depth, _)| depth.is_multiple_of(2)) {
        return Ok((union, Regions::default()));
    }
    nested.sort_by_key(|(depth, _)| *depth);
    let mut board = Regions::union_all(&[]).map_err(|error| error.to_string())?;
    for (depth, material) in &nested {
        let operation = if depth.is_multiple_of(2) { Operation::Union } else { Operation::Difference };
        board = board.boolean(material, operation).map_err(|error| error.to_string())?;
    }
    let voids = union.boolean(&board, Operation::Difference).map_err(|error| error.to_string())?;
    Ok((board, voids))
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
