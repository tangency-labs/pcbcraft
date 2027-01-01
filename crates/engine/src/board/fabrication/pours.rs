//! Copper pours in the Gerber copper layers. Each island of the engine's current analytic zone
//! fill, the same material DRC checks, becomes one dark-polarity region (`G36`/`G37`,
//! Ucamco Gerber 2026.05 §4.10). Nothing is refilled, offset or flattened here.
//!
//! Contours follow the fill's exact line and circular-arc boundary. Every vertex and every arc
//! centre is rounded once to the file's 1 nm resolution (format 4.6 mm). Arcs use `G75`
//! multi-quadrant circular interpolation (§4.7). They are split at the quarter-turn angles, so
//! no written arc exceeds 90° and every extreme point of a loop is a vertex. A piece whose
//! rounded end points are less than 1 + √2 µm (about 2.41 µm) apart is written with lines:
//! §4.14.2 lets processing move each coordinate by up to 0.5 µm, so each end point by up to
//! √2/2 µm, and an arc whose end points come closer than 1 µm can turn into a nearly full circle.
//! Such lines never fall on the clearance side of the arc: an arc bending around copper becomes
//! its chord, which only removes copper, and an arc bending around a clearance becomes the two
//! tangents at its ends, which meet in the copper.
//!
//! Holes, the clearances around other copper, are joined to their outer contour with
//! horizontal cut-ins: pairs of fully-coincident linear segments (§§4.10.3, 4.10.4.7). A contour
//! where one would be tangent to an arc, which §4.10 forbids, takes all its cut-ins along another
//! axis direction, and when each direction has such a hole, starts those cut-ins a little along
//! their holes. No clear polarity is used, so the image does not depend on the order of
//! objects in the file.
//!
//! Conversion error from the analytic boundary, per written segment: a line is within √2/2 nm
//! (its rounded end points). An arc is within max(|r₁ − r|, |r₂ − r|) + |c′ − c|, where r and c
//! are the analytic radius and centre, c′ the written centre and r₁, r₂ the written start and end
//! radii: the ring that §4.7.2 allows any rendering of the arc to occupy. The written centre is
//! the one of the nine nanometre points around c that minimises this bound, which therefore
//! never exceeds 3√2/2 nm (about 2.1 nm). A short piece written with lines adds the distance of
//! its chord or tangent corner from the arc; a contour whose bound exceeds [`MAX_DEVIATION_NM`]
//! in every cut-in direction is refused rather than written.
//! [`Stats::deviation_nm`] reports the largest bound of one export.

use super::{ApertureFunction, DELETE_APERTURE_FUNCTION, Gerber, object_attributes::RoutedNets, plot::Ink};
use crate::{
    board::{
        drc::Outline,
        fill::{CapturedZoneFill, Fill, ProblemKind},
        origin::Frame,
        view::BoardView,
    },
    schematic::Point,
};
use pcbcraft_geometry::planar::{Boundary, Edge, Operation, Regions};
use std::{
    collections::{BTreeMap, BTreeSet},
    f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2},
    fmt::Write as _,
    sync::Arc,
};
use uuid::Uuid;

/// Largest distance a written segment may lie from the fill's analytic boundary: one fifth of
/// the ±0.5 µm a coordinate may move in processing (§4.14.2). Only a short arc written as a line
/// can come near it; a contour beyond it is refused.
const MAX_DEVIATION_NM: f64 = 100.;

/// Shortest chord written as a circular arc: 1 µm plus the √2 µm by which the §4.14.2
/// perturbation (±0.5 µm per coordinate of each end point) can shorten it (Ucamco Gerber 2026.05).
const MIN_ARC_CHORD_NM: f64 = 1_000. * (1. + std::f64::consts::SQRT_2);

/// A written coordinate pair in output nanometres.
pub(super) type Vertex = (i64, i64);

/// How a written segment reaches the start of the next segment of its contour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Shape {
    Line,
    /// A circular arc about the written `center`; `circle` keeps the analytic centre and radius.
    Arc {
        center: Vertex,
        clockwise: bool,
        circle: ([f64; 2], f64),
    },
}

/// One written segment from `start` to the start of the next segment. `exact` is the analytic
/// start point it was rounded from (equal to `start` for cut-ins).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Segment {
    pub(super) start: Vertex,
    pub(super) exact: [f64; 2],
    pub(super) shape: Shape,
}

impl Segment {
    /// The analytic centre and radius of an arc, and whether it runs clockwise.
    fn arc(&self) -> Option<([f64; 2], f64, bool)> {
        match self.shape {
            Shape::Arc { clockwise, circle: (center, radius), .. } => Some((center, radius, clockwise)),
            Shape::Line => None,
        }
    }
}

/// Measurements of one conversion; the module documentation derives the deviation bound.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Stats {
    /// The largest bound, in nanometres, of any written segment from the analytic boundary.
    pub(super) deviation_nm: f64,
    /// Written contour segments, cut-ins included.
    pub(super) segments: usize,
    /// Written circular arcs.
    pub(super) arcs: usize,
    /// Cut-in pairs joining holes to their contour.
    pub(super) cut_ins: usize,
    /// Where, in output nanometres, a short arc written as lines strays furthest from the fill.
    pub(super) deviation_at: Option<[f64; 2]>,
}

impl Stats {
    /// Record the deviation bound of lines written for a short arc starting at `at`, and where
    /// it lies when it is the largest so far.
    fn deviate(&mut self, nm: f64, at: [f64; 2]) {
        if nm > self.deviation_nm {
            self.deviation_nm = nm;
            self.deviation_at = Some(at);
        }
    }
}

/// Why a contour cannot be written, with a point of the offending feature in output
/// nanometres when the check that failed knows one.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Refusal {
    pub(super) reason: String,
    pub(super) at: Option<[f64; 2]>,
}

impl Refusal {
    /// A refusal located at the output point `at`.
    fn at(reason: impl Into<String>, at: [f64; 2]) -> Self {
        Self { reason: reason.into(), at: Some(at) }
    }
}

impl From<String> for Refusal {
    fn from(reason: String) -> Self {
        Self { reason, at: None }
    }
}

impl From<&str> for Refusal {
    fn from(reason: &str) -> Self {
        reason.to_owned().into()
    }
}

impl From<Refusal> for String {
    fn from(refusal: Refusal) -> Self {
        refusal.reason
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

/// Why one filled island cannot be written as Gerber regions, and a board point (integer
/// nanometres, Y down) of the offending feature. Export and the design check both produce it
/// from [`check_island`], so they apply one rule.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PourRefusal {
    /// Which written-contour rule failed, as a sentence.
    pub(crate) reason: String,
    /// Where the failed check found the feature, or the middle of the island's bounds when
    /// the check has no point, such as a kernel error.
    pub(crate) at: Point,
}

impl PourRefusal {
    /// The location for messages: board coordinates in millimetres to 0.1 µm.
    pub(crate) fn location(&self) -> String {
        format!("({}, {}) mm", super::mm(self.at.x_nm, 4), super::mm(self.at.y_nm, 4))
    }
}

/// Advice to follow a pour refusal, with a leading space: names the zone setting that removes
/// narrow strips and sharp corners while the zone does not use it, and is empty once it does.
pub(crate) fn min_width_advice(min_width_nm: i64) -> &'static str {
    if min_width_nm == 0 {
        " Setting Minimum copper width in the zone's Properties can remove narrow strips and sharp corners like this."
    } else {
        ""
    }
}

/// The board point nearest an analytic board point, saturating at the coordinate range.
fn board_point([x, y]: [f64; 2]) -> Point {
    Point { x_nm: x.round() as i64, y_nm: y.round() as i64 }
}

/// The middle of a region's bounds in board nanometres, or board zero for an empty region.
fn middle(region: &Regions) -> [f64; 2] {
    region.bounds_nm().map_or([0.; 2], |[x0, y0, x1, y1]| [(x0 + x1) / 2., (y0 + y1) / 2.])
}

/// Convert one filled island into one contour for each of its regions, exactly as
/// [`Pours::new`] writes it. A refusal is located where the failed check found the feature,
/// expressed in board coordinates, or at the middle of the island when it has no point.
fn island_contours(region: &Regions, frame: Frame, stats: &mut Stats) -> Result<Vec<Vec<Segment>>, PourRefusal> {
    let refuse =
        |reason: String, at: Option<[f64; 2]>| PourRefusal { reason, at: board_point(at.map_or_else(|| middle(region), |at| frame.to_board_nm(at))) };
    let boundaries = region.boundaries().map_err(|error| refuse(error.to_string(), None))?;
    boundaries.iter().map(|boundary| contour(boundary, frame, stats).map_err(|refusal| refuse(refusal.reason, refusal.at))).collect()
}

/// Check that one filled island can be written to a Gerber copper layer in `frame` without
/// writing anything: the same conversion and refusals as [`Pours::new`], except the board
/// cut-out check, which the fill's edge inset already covers.
pub(crate) fn check_island(region: &Regions, frame: Frame) -> Result<(), PourRefusal> {
    island_contours(region, frame, &mut Stats::default()).map(drop)
}

/// One analytic boundary piece in output coordinates before rounding: its start and, for an
/// arc, its centre, radius and direction.
#[derive(Clone, Copy)]
struct Piece {
    start: [f64; 2],
    arc: Option<([f64; 2], f64, bool)>,
}

/// One filled island of one zone: its net and one closed contour for each of its regions.
pub(super) struct Pour {
    net: Uuid,
    pub(super) contours: Vec<Vec<Segment>>,
    /// The same regions with their holes as separate loops; empty unless asked for.
    areas: Vec<Area>,
}

/// One region as closed loops: the outer loop counter-clockwise and every hole clockwise.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Area {
    pub(super) outer: Vec<Segment>,
    pub(super) holes: Vec<Vec<Segment>>,
}

impl Area {
    /// The loops of `boundary` as [`contour`] writes them, before its cut-ins join the holes.
    /// Refuses a loop that collapses at the output resolution.
    pub(super) fn new(boundary: &Boundary, frame: Frame, stats: &mut Stats) -> Result<Self, Refusal> {
        let outer = oriented(written(&pieces(&boundary.outer, frame), stats)?, true)?;
        let holes = boundary.holes.iter().map(|hole| oriented(written(&pieces(hole, frame), stats)?, false)).collect::<Result<_, _>>()?;
        Ok(Self { outer, holes })
    }
}

/// The pour regions of one export by copper layer, each layer in the fill's zone order.
#[derive(Default)]
pub(super) struct Pours {
    layers: BTreeMap<Uuid, Vec<Pour>>,
    pub(super) stats: Stats,
}

/// The finished fill that fabrication files are written from, live or frozen in a captured run;
/// `None` for a board without zones.
///
/// # Errors
///
/// Refuses removed, pending and failed pours, and a fill that leaves out a zone because its net
/// is unavailable.
pub(super) fn ready_fill(view: BoardView<'_>, zone_fill: CapturedZoneFill) -> Result<Option<Arc<Fill>>, String> {
    if view.zones().is_empty() {
        return Ok(None);
    }
    let filled = match zone_fill {
        CapturedZoneFill::Disabled => {
            return Err("Copper pours are removed. Use Pour copper to fill the zones before generating fabrication outputs.".into());
        }
        CapturedZoneFill::Enabled(filled) => filled,
    };
    let fill = match filled {
        Some(Ok(fill)) if fill.board == view.target => fill,
        Some(Err(message)) => {
            return Err(format!("Copper zones could not be poured: {message} Use Pour copper to try again. No fabrication files were generated."));
        }
        _ => {
            return Err(
                "Copper zones are not poured for the current board yet. Use Pour copper and let it finish before generating fabrication outputs."
                    .into(),
            );
        }
    };
    if let Some(problem) = fill.problems.iter().find(|problem| matches!(problem.kind, ProblemKind::NetUnavailable | ProblemKind::Unavailable)) {
        return Err(format!("A copper zone has no fill: {} No fabrication files were generated.", problem.message));
    }
    Ok(Some(fill))
}

impl Pours {
    /// Convert the board's copper zone fill (live or frozen in a captured run). A board without
    /// zones has no pours. Refuses, without writing anything, when pours were removed, when the
    /// fill for the board is still pending or failed, or when a zone produced no fill because its
    /// net is unavailable: a stale or missing pour is never exported as if it were current. A zone
    /// whose fill cannot be written safely is refused with the description `name` gives from its
    /// net and layer, the zone's UUID, the board location (mm) of the offending feature and the
    /// rule that failed, followed by [`min_width_advice`].
    /// With `areas`, each pour also keeps its regions with separate holes.
    pub(super) fn new(
        view: BoardView<'_>,
        zone_fill: CapturedZoneFill,
        frame: Frame,
        areas: bool,
        name: impl Fn(Uuid, Uuid) -> String,
    ) -> Result<Self, String> {
        let Some(fill) = ready_fill(view, zone_fill)? else { return Ok(Self::default()) };
        let outline_guard = OutlineGuard::new(view)?;
        let mut pours = Self::default();
        for zone in &fill.zones {
            let refuse = |refusal: PourRefusal| {
                format!(
                    "Cannot write the {} (zone {}) to Gerber at {} in board coordinates: {} No fabrication files were generated.",
                    name(zone.net, zone.layer),
                    zone.id,
                    refusal.location(),
                    refusal.reason
                )
            };
            for island in &zone.islands {
                outline_guard.check(&island.region).map_err(refuse)?;
                let contours = island_contours(&island.region, frame, &mut pours.stats).map_err(|mut refusal| {
                    let authored = view.zones().iter().find(|authored| authored.id == zone.id);
                    refusal.reason += authored.map_or("", |authored| min_width_advice(authored.options.min_width_nm));
                    refuse(refusal)
                })?;
                let areas = if areas {
                    let boundaries = island.region.boundaries().map_err(|error| error.to_string())?;
                    boundaries.iter().map(|boundary| Area::new(boundary, frame, &mut Stats::default())).collect::<Result<_, _>>()?
                } else {
                    Vec::new()
                };
                pours.layers.entry(zone.layer).or_default().push(Pour { net: zone.net, contours, areas });
            }
        }
        Ok(pours)
    }

    /// Write this layer's pours, each with the zone net's object attribute.
    pub(super) fn write(&self, gerber: &mut Gerber, layer: Uuid, nets: &RoutedNets, names: &super::NetNames) {
        for pour in self.layers.get(&layer).into_iter().flatten() {
            gerber.object(names.object(nets.zone(pour.net)), |gerber| {
                for area in &pour.areas {
                    gerber.keep(Some(ApertureFunction::Conductor), |_| Ink::Area(area.clone()));
                }
                region(gerber, &pour.contours, ApertureFunction::Conductor);
            });
        }
    }
}

/// Reuse the exact, polarity-independent boundary writer for authored pad material.
pub(super) fn write_material(gerber: &mut Gerber, material: &Regions, function: ApertureFunction) -> Result<(), String> {
    let mut stats = Stats::default();
    let boundaries = material.boundaries().map_err(|error| error.to_string())?;
    for boundary in boundaries {
        let segments = contour(&boundary, gerber.frame, &mut stats)?;
        if gerber.record.is_some() {
            let area = Area::new(&boundary, gerber.frame, &mut stats)?;
            gerber.keep(Some(function), |_| Ink::Area(area));
        }
        region(gerber, &[segments], function);
    }
    Ok(())
}

/// Export's board-outline and cut-out guard for poured islands. Straight-only outlines retain
/// the existing grown-void intersection and also enforce open Board Outline paths; outlines with
/// any curved closed contour check each island directly against the original lines, circular arcs
/// and open edges instead of flattened chords, and refuse crossing/meeting closed outlines whose
/// individual loops cannot be verified by Manufacturing.
enum OutlineGuard {
    Straight { cut_outs: Regions, open_edges: Option<Outline>, clearance_nm: i64 },
    Curved { outline: Outline, clearance_nm: i64 },
}

impl OutlineGuard {
    /// Prepare the board-outline guard for export from the board's current outline and effective
    /// edge-clearance rule.
    ///
    /// # Errors
    /// Propagates unresolved footprint cut-outs and refuses meeting or crossing closed contours on
    /// curved outlines (whose plotted Profile retains crossing loops that Manufacturing cannot
    /// verify), and propagates invalid closed-outline or void-offset geometry for straight-only
    /// outlines.
    fn new(view: BoardView<'_>) -> Result<Self, String> {
        let outline = view.outline_edges();
        let clearance_nm = view.effective_rules().values.edge_clearance_nm;
        if outline.has_curved_contours() {
            outline.check_cutouts()?;
            if outline.has_ambiguous_contours() {
                return Err("Cannot export copper pours on a curved board whose closed Board Outline drawings meet or cross: \
                     the Profile file keeps the individual loops, so Manufacturing cannot reconstruct board stock from it. \
                     Redraw the Board Outline as non-crossing closed loops before exporting. No fabrication files were generated."
                    .into());
            }
            return Ok(Self::Curved { outline, clearance_nm });
        }
        let (_, voids) = outline.closed_material()?;
        let cut_outs = if voids.is_empty() { voids } else { voids.offset(clearance_nm).map_err(|error| error.to_string())? };
        let open_edges = outline.has_open_edges().then_some(outline);
        Ok(Self::Straight { cut_outs, open_edges, clearance_nm })
    }

    /// Verify that `island` stays on the board and keeps the effective edge clearance from every
    /// closed boundary edge, cut-out and open Board Outline path before export writes it to Gerber.
    ///
    /// # Errors
    /// Returns a [`PourRefusal`] located on the offending overlap or island when the island enters
    /// a cut-out, violates the required edge clearance from closed or open outline edges, or
    /// cannot be validated against the outline.
    fn check(&self, island: &Regions) -> Result<(), PourRefusal> {
        let at = |region: &Regions| board_point(middle(region));
        match self {
            Self::Straight { cut_outs, open_edges, clearance_nm } => {
                if !cut_outs.is_empty() {
                    let inside = island
                        .boolean(cut_outs, Operation::Intersection)
                        .map_err(|error| PourRefusal { reason: error.to_string(), at: at(island) })?;
                    if !inside.is_empty() {
                        return Err(PourRefusal {
                            reason: "Its fill reaches a board cut-out or comes closer to it than the edge clearance.".into(),
                            at: at(&inside),
                        });
                    }
                }
                if let Some(outline) = open_edges {
                    let clear = outline.clears_open_edges(island, *clearance_nm).map_err(|reason| PourRefusal { reason, at: at(island) })?;
                    if !clear {
                        return Err(PourRefusal {
                            reason: "Its fill reaches an open Board Outline path or comes closer to it than the edge clearance.".into(),
                            at: at(island),
                        });
                    }
                }
                Ok(())
            }
            Self::Curved { outline, clearance_nm } => {
                let clear = outline.clears_copper(island, *clearance_nm).map_err(|reason| PourRefusal { reason, at: at(island) })?;
                if !clear {
                    return Err(PourRefusal {
                        reason: "Its fill reaches the Board Outline or a board cut-out, or comes closer to it than the edge clearance.".into(),
                        at: at(island),
                    });
                }
                Ok(())
            }
        }
    }
}

/// Round half up, so equal fractions round alike everywhere in the output frame.
fn round(value: f64) -> i64 {
    (value + 0.5).floor() as i64
}

fn vertex([x, y]: [f64; 2]) -> Vertex {
    (round(x), round(y))
}

fn float((x, y): Vertex) -> [f64; 2] {
    [x as f64, y as f64]
}

fn distance(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// Write one region's boundary as a single closed contour: the outer loop counter-clockwise,
/// every hole clockwise and joined to it by a cut-in. Returns why when a loop collapses at the
/// output resolution, a hole cannot be joined or the written boundary would lie more than
/// [`MAX_DEVIATION_NM`] from the fill.
pub(super) fn contour(boundary: &Boundary, frame: Frame, stats: &mut Stats) -> Result<Vec<Segment>, Refusal> {
    let mut own = Stats::default();
    let Area { outer, holes } = Area::new(boundary, frame, &mut own)?;
    let contour = bridge(outer, holes, &mut own)?;
    stats.deviation_nm = stats.deviation_nm.max(own.deviation_nm);
    stats.segments += contour.len();
    stats.arcs += contour.iter().filter(|segment| segment.shape != Shape::Line).count();
    stats.cut_ins += own.cut_ins;
    Ok(contour)
}

/// Express one analytic loop in output coordinates (Y up, so arcs change direction) and split
/// every arc at the quarter-turn angles strictly inside its sweep, in travel order.
fn pieces(edges: &[Edge], frame: Frame) -> Vec<Piece> {
    let mut pieces = Vec::with_capacity(edges.len());
    for edge in edges {
        match *edge {
            Edge::Line { start_nm } => pieces.push(Piece { start: frame.to_output_nm(start_nm), arc: None }),
            Edge::Arc { start_nm, center_nm, radius_nm, sweep_rad } => {
                let (start, center, sweep) = (frame.to_output_nm(start_nm), frame.to_output_nm(center_nm), -sweep_rad);
                let clockwise = sweep < 0.;
                let arc = Some((center, radius_nm, clockwise));
                pieces.push(Piece { start, arc });
                let from = (start[1] - center[1]).atan2(start[0] - center[0]);
                let (low, high) = if clockwise { (from + sweep, from) } else { (from, from + sweep) };
                let quarters = ((low / FRAC_PI_2).floor() as i64 + 1..).take_while(|&k| (k as f64) * FRAC_PI_2 < high);
                let mut splits: Vec<_> = quarters
                    .map(|k| {
                        // Quarter-turn points are exact: centre plus or minus the radius on one axis.
                        let (dx, dy) = [(1., 0.), (0., 1.), (-1., 0.), (0., -1.)][k.rem_euclid(4) as usize];
                        Piece { start: [center[0] + dx * radius_nm, center[1] + dy * radius_nm], arc }
                    })
                    .collect();
                if clockwise {
                    splits.reverse();
                }
                pieces.extend(splits);
            }
        }
    }
    pieces
}

/// Round one loop. Pieces whose end points round together are dropped, and each remaining arc
/// gets its written centre. Refuse collapsed loops and loops that touch themselves after rounding.
fn written(pieces: &[Piece], stats: &mut Stats) -> Result<Vec<Segment>, Refusal> {
    let starts: Vec<_> = pieces.iter().map(|piece| vertex(piece.start)).collect();
    let n = pieces.len();
    let kept: Vec<_> = (0..n).filter(|&i| starts[i] != starts[(i + 1) % n]).collect();
    if kept.len() < 2 {
        let reason = "A copper zone island is too small to write at the 1 nm Gerber resolution.";
        return Err(Refusal { reason: reason.into(), at: pieces.first().map(|piece| piece.start) });
    }
    let mut vertices = BTreeSet::new();
    if let Some(&i) = kept.iter().find(|&&i| !vertices.insert(starts[i])) {
        return Err(Refusal::at("A copper zone boundary touches itself at the 1 nm Gerber resolution.", float(starts[i])));
    }
    Ok(kept
        .iter()
        .enumerate()
        .map(|(j, &i)| {
            let next = kept[(j + 1) % kept.len()];
            let shape = shape(starts[i], starts[next], pieces[i].arc, stats);
            if shape == Shape::Line {
                // A written line only moves by the rounding of its two end points.
                let rounding = distance(float(starts[i]), pieces[i].start).max(distance(float(starts[next]), pieces[next].start));
                stats.deviation_nm = stats.deviation_nm.max(rounding);
            }
            Segment { start: starts[i], exact: pieces[i].start, shape }
        })
        .collect())
}

/// Choose how a written segment from `start` to `end` follows its analytic piece. An arc keeps
/// the circular interpolation, also when [`straighten`] will later write it with lines; its written centre minimises the
/// deviation bound over the nine nanometre points around the analytic centre (ties keep the
/// first in a fixed order, so the choice is deterministic). Records the bound in `stats`.
fn shape(start: Vertex, end: Vertex, arc: Option<([f64; 2], f64, bool)>, stats: &mut Stats) -> Shape {
    let Some((center, radius, clockwise)) = arc else { return Shape::Line };
    let (a, b) = (float(start), float(end));
    let base = vertex(center);
    let mut best = (base, f64::INFINITY);
    for dx in -1..=1 {
        for dy in -1..=1 {
            let candidate = (base.0 + dx, base.1 + dy);
            let c = float(candidate);
            let bound = (distance(a, c) - radius).abs().max((distance(b, c) - radius).abs()) + distance(c, center);
            if bound < best.1 {
                best = (candidate, bound);
            }
        }
    }
    stats.deviation_nm = stats.deviation_nm.max(best.1);
    Shape::Arc { center: best.0, clockwise, circle: (center, radius) }
}

/// Signed area of a written loop: the polygon through its vertices plus, for each arc, the
/// circular segment between its chord and the arc (positive counter-clockwise).
fn area(segments: &[Segment]) -> f64 {
    let n = segments.len();
    (0..n)
        .map(|i| {
            let (a, b) = (float(segments[i].start), float(segments[(i + 1) % n].start));
            let chord = (a[0] * b[1] - a[1] * b[0]) / 2.;
            let Shape::Arc { center, clockwise, .. } = segments[i].shape else { return chord };
            let c = float(center);
            let (u, v) = ([a[0] - c[0], a[1] - c[1]], [b[0] - c[0], b[1] - c[1]]);
            let mut theta = (u[0] * v[1] - u[1] * v[0]).atan2(u[0] * v[0] + u[1] * v[1]).abs();
            if clockwise {
                theta = -theta;
            }
            let r = (distance(a, c) + distance(b, c)) / 2.;
            chord + r * r / 2. * (theta - theta.sin())
        })
        .sum()
}

/// Orient a written loop counter-clockwise for material or clockwise for a hole, so a cut-in
/// keeps the material on one side (§4.10.3). A loop without area is refused.
fn oriented(segments: Vec<Segment>, material: bool) -> Result<Vec<Segment>, Refusal> {
    let area = area(&segments);
    if area == 0. || !area.is_finite() {
        let reason = "A copper zone contour has no area at the 1 nm Gerber resolution.";
        return Err(Refusal { reason: reason.into(), at: segments.first().map(|segment| float(segment.start)) });
    }
    if (area > 0.) == material {
        return Ok(segments);
    }
    let n = segments.len();
    Ok((0..n)
        .rev()
        .map(|i| {
            let next = segments[(i + 1) % n];
            let shape = match segments[i].shape {
                Shape::Arc { center, clockwise, circle } => Shape::Arc { center, clockwise: !clockwise, circle },
                Shape::Line => Shape::Line,
            };
            Segment { start: next.start, exact: next.exact, shape }
        })
        .collect())
}

/// Where a cut-in from a hole meets another loop.
enum Hit {
    /// At the start of the segment with this index.
    Vertex(usize),
    /// Inside the segment with this index, at this analytic X on the cut-in's line.
    Inside(usize, f64),
}

/// A hole joined to a segment of another loop: the cut-in leaves the segment at `h`, `along`
/// its travel from its start, and runs to the hole's rightmost vertex.
struct Join {
    segment: usize,
    along: f64,
    h: Vertex,
    exact: [f64; 2],
    hole: usize,
}

/// A cut-in closer to tangent than this, measured as the offset of its end from the arc
/// centre's line across the cut-in, could become tangent when the §4.14.2 perturbation moves the
/// end and the centre by up to 0.5 µm each across it.
const MIN_TANGENT_OFFSET_NM: i64 = 1_000;

/// The four ray directions cut-ins may take, as maps of the output frame in which the ray runs
/// in +X: unchanged, mirrored in X (rays in −X), mirrored about the diagonal (rays in +Y) and
/// turned a quarter clockwise (rays in −Y). A mirror reverses the direction of every arc.
#[derive(Clone, Copy)]
enum Turn {
    Same,
    MirrorX,
    Diagonal,
    Quarter,
}

impl Turn {
    const ALL: [Self; 4] = [Self::Same, Self::MirrorX, Self::Diagonal, Self::Quarter];

    /// Map a point into this frame, or back out of it with `back`.
    fn map<T: Copy + std::ops::Neg<Output = T>>(self, [x, y]: [T; 2], back: bool) -> [T; 2] {
        match (self, back) {
            (Self::Same, _) => [x, y],
            (Self::MirrorX, _) => [-x, y],
            (Self::Diagonal, _) => [y, x],
            (Self::Quarter, false) => [-y, x],
            (Self::Quarter, true) => [y, -x],
        }
    }

    fn segment(self, segment: &Segment, back: bool) -> Segment {
        let vertex = |(x, y): Vertex| {
            let [x, y] = self.map([x, y], back);
            (x, y)
        };
        let shape = match segment.shape {
            Shape::Line => Shape::Line,
            Shape::Arc { center, clockwise, circle: (c, r) } => Shape::Arc {
                center: vertex(center),
                clockwise: clockwise != matches!(self, Self::MirrorX | Self::Diagonal),
                circle: (self.map(c, back), r),
            },
        };
        Segment { start: vertex(segment.start), exact: self.map(segment.exact, back), shape }
    }
}

/// Join every hole to the outer contour with cut-ins all in one direction and write the short
/// arcs with lines. The next direction is tried when one would leave a cut-in tangent to an arc,
/// too close to its own hole, too close to another edge, a line beyond [`MAX_DEVIATION_NM`], or
/// lines that enclose no copper;
/// each candidate keeps its own measurements until it passes. When no direction works for every
/// hole at once, the directions are tried again with the cut-ins of the awkward holes moved along
/// their holes (see [`slide`]), so one hole in a plane of hundreds does not decide. Refuses with
/// the first direction's reason, located in the output frame, when none works.
fn bridge(outer: Vec<Segment>, holes: Vec<Vec<Segment>>, stats: &mut Stats) -> Result<Vec<Segment>, Refusal> {
    let mut loops = vec![outer];
    loops.extend(holes);
    let turns = if loops.len() == 1 { &Turn::ALL[..1] } else { &Turn::ALL[..] };
    let mut first = None;
    let passes = if loops.len() == 1 { &[false][..] } else { &[false, true][..] };
    for (sliding, &turn) in passes.iter().flat_map(|&sliding| turns.iter().map(move |turn| (sliding, turn))) {
        let turned = loops.iter().map(|segments| segments.iter().map(|segment| turn.segment(segment, false)).collect()).collect();
        let mut trial = Stats::default();
        let turned_back = |refusal: Refusal| Refusal { at: refusal.at.map(|at| turn.map(at, true)), ..refusal };
        let candidate = bridge_in(turned, sliding, &mut trial).map_err(turned_back).and_then(|contour| {
            let contour = straighten(contour.iter().map(|segment| turn.segment(segment, true)).collect(), &mut trial);
            // Short arcs written as their chords can leave lines that retrace each other.
            if area(&contour) <= 0. {
                let reason = "Once its short arcs are written as lines, the contour encloses no copper.";
                return Err(Refusal { reason: reason.into(), at: contour.first().map(|segment| float(segment.start)) });
            }
            if trial.deviation_nm > MAX_DEVIATION_NM {
                let reason = format!(
                    "A short arc written as lines would lie {:.0} nm from the fill, more than the {MAX_DEVIATION_NM:.0} nm tolerance.",
                    trial.deviation_nm
                );
                return Err(Refusal { reason, at: trial.deviation_at });
            }
            Ok(contour)
        });
        match candidate {
            Ok(contour) => {
                stats.deviation_nm = stats.deviation_nm.max(trial.deviation_nm);
                stats.cut_ins += trial.cut_ins;
                return Ok(contour);
            }
            Err(reason) => {
                first.get_or_insert(reason);
            }
        }
    }
    Err(first.unwrap_or_default())
}

/// The distance from its circle of a short arc's chord (counter-clockwise, copper on the
/// centre's side) or of the corner where its end tangents meet (clockwise), from its half sweep.
fn short_bend(radius: f64, half: f64, clockwise: bool) -> f64 {
    if clockwise { radius * (1. / half.cos() - 1.) } else { radius * (1. - half.cos()) }
}

/// Write every arc whose chord is under [`MIN_ARC_CHORD_NM`] with lines that never enter the
/// clearance side. The contour has copper on its left, so a counter-clockwise arc has its centre
/// in the copper and its chord only removes copper: it becomes that one line. A clockwise arc
/// bends around a clearance, where its chord would add copper, so it becomes the two tangents at
/// its ends; they meet in the copper, and their corner is rounded away from the centre. A bend
/// within the rounding of a vertex is one line either way. Records each distance in `stats`.
fn straighten(contour: Vec<Segment>, stats: &mut Stats) -> Vec<Segment> {
    let n = contour.len();
    let mut out = Vec::with_capacity(n);
    for (i, &segment) in contour.iter().enumerate() {
        let Shape::Arc { clockwise, circle: (c, r), .. } = segment.shape else {
            out.push(segment);
            continue;
        };
        let (a, b) = (float(segment.start), float(contour[(i + 1) % n].start));
        if distance(a, b) >= MIN_ARC_CHORD_NM {
            out.push(segment);
            continue;
        }
        let half = (distance(a, b) / (2. * r)).min(1.).asin();
        let line = Segment { shape: Shape::Line, ..segment };
        out.push(line);
        if !clockwise || short_bend(r, half, true) <= FRAC_1_SQRT_2 {
            stats.deviate(short_bend(r, half, clockwise) + FRAC_1_SQRT_2, a);
            continue;
        }
        let middle = [a[0] + b[0] - 2. * c[0], a[1] + b[1] - 2. * c[1]];
        let reach = r / half.cos() / middle[0].hypot(middle[1]);
        let ideal = [c[0] + middle[0] * reach, c[1] + middle[1] * reach];
        let (x, y) = (ideal[0].floor() as i64, ideal[1].floor() as i64);
        let corner = [(x, y), (x, y + 1), (x + 1, y), (x + 1, y + 1)]
            .into_iter()
            .fold((x, y), |best, candidate| if distance(float(candidate), c) > distance(float(best), c) { candidate } else { best });
        stats.deviate(distance(float(corner), c) - r + FRAC_1_SQRT_2, a);
        out.push(Segment { start: corner, exact: float(corner), shape: Shape::Line });
    }
    out
}

/// Whether a horizontal cut-in ending at `at` would be tangent to `segment` there, within the
/// perturbation: an arc's tangent at `at` is horizontal when `at` is above or below its centre.
fn grazes(segment: &Segment, at: Vertex) -> bool {
    matches!(segment.shape, Shape::Arc { center, .. } if (at.0 - center.0).abs() < MIN_TANGENT_OFFSET_NM)
}

/// Whether a horizontal cut-in ending at `at`, on the segment `k` or at its start, would be
/// tangent there to the segment or, at its start, to the one before it.
fn grazed(segments: &[Segment], k: usize, at: Vertex) -> bool {
    let n = segments.len();
    grazes(&segments[k], at) || (at == segments[k].start && grazes(&segments[(k + n - 1) % n], at))
}

/// Where a cut-in on the line at `y` ends for `hit`: the segment, the written end and the
/// analytic one. An end that rounds to a vertex of the segment is that vertex.
fn landing(segments: &[Segment], hit: Hit, y: i64) -> (usize, Vertex, [f64; 2]) {
    let n = segments.len();
    match hit {
        Hit::Vertex(k) => (k, segments[k].start, segments[k].exact),
        Hit::Inside(k, x) => match (round(x), y) {
            h if h == segments[k].start => (k, h, segments[k].exact),
            h if h == segments[(k + 1) % n].start => ((k + 1) % n, h, segments[(k + 1) % n].exact),
            h => (k, h, [x, y as f64]),
        },
    }
}

/// How far up or down, in nanometres, a cut-in may start from its hole's rightmost vertex when
/// it cannot start there, nearest first. The first step already clears [`MIN_SEPARATION_NM`].
const SLIDES_NM: [i64; 7] = [4_000, 8_000, 16_000, 32_000, 64_000, 128_000, 256_000];

/// Give each hole whose cut-in would be refused another start beside its rightmost vertex: a new
/// vertex inside one of its segments, where the cut-in is not tangent to an arc and passes no
/// vertex too closely. `entries` then names that vertex. A hole without such a place keeps its
/// start, and the checks of [`bridge_in`] refuse it. Shifted cut-ins still run only to loops that
/// reach further right than their hole, so the joins stay a tree.
fn slide(loops: &mut [Vec<Segment>], entries: &mut [usize], stats: &mut Stats) {
    let bands = Bands::new(loops);
    let mut moved = Vec::new();
    for hole in 1..loops.len() {
        let segments = &loops[hole];
        let v = segments[entries[hole]].start;
        if clear(loops, &bands, entries, (hole, entries[hole]), v) {
            continue;
        }
        let place = SLIDES_NM.iter().flat_map(|&step| [v.1 + step, v.1 - step]).find_map(|y| {
            let (k, x) = (0..segments.len()).filter_map(|k| meets(segments, k, y).map(|x| (k, x))).max_by(|a, b| a.1.total_cmp(&b.1))?;
            let p = (round(x), y);
            clear(loops, &bands, entries, (hole, k), p).then_some((k, p, [x, y as f64]))
        });
        moved.extend(place.map(|place| (hole, place)));
    }
    for (hole, (k, p, exact)) in moved {
        let segments = &mut loops[hole];
        let (start, end, arc) = (segments[k].start, segments[(k + 1) % segments.len()].start, segments[k].arc());
        segments[k].shape = shape(start, p, arc, stats);
        segments.insert(k + 1, Segment { start: p, exact, shape: shape(p, end, arc, stats) });
        entries[hole] = k + 1;
    }
}

/// Whether a cut-in from `p`, on or at the start of the hole's segment `from` (loop, index),
/// reaches a loop that extends further right than the hole, is tangent to no arc at its ends and
/// keeps [`MIN_SEPARATION_NM`] from every vertex it does not end at. Pieces of a quadrant or less
/// that come closer between their vertices would meet the cut-in, so vertices are enough.
fn clear(loops: &[Vec<Segment>], bands: &Bands, entries: &[usize], from: (usize, usize), p: Vertex) -> bool {
    let rightmost = |l: usize| loops[l][entries[l]].start.0;
    // Rounding may put `p` just left of its own segment, which is not where the cut-in ends.
    let others = bands.crossing(p.1).filter(|&&at| at != from);
    let Ok((l, hit)) = nearest(loops, others, p) else { return false };
    let (segment, h, _) = landing(&loops[l], hit, p.1);
    if h.0 <= p.0 || l == from.0 || (l != 0 && rightmost(l) <= rightmost(from.0)) {
        return false;
    }
    if grazed(&loops[l], segment, h) || grazed(&loops[from.0], from.1, p) {
        return false;
    }
    let reach = MIN_SEPARATION_NM.ceil() as i64;
    bands.between(p.1 - reach, p.1 + reach).all(|&(l, k)| {
        let at = loops[l][k].start;
        at == p || at == h || (at.1 - p.1).abs() > reach || at.0 < p.0 - reach || at.0 > h.0 + reach
    })
}

/// Join every hole of `loops` (the outer loop first) to the outer contour. A cut-in runs from the
/// hole's rightmost vertex in +X to the first segment it meets. That segment is on the outer loop
/// or on a hole whose rightmost vertex lies further right, since no other loop reaches the ray;
/// so taking holes from the largest X down, cut-ins never cross holes or each other. Rays are
/// answered from horizontal bands of segments and the contour is assembled in one pass, so the
/// work grows with the number of segments, not with holes times segments, for loops spread over
/// the region. Refuses a cut-in tangent to an arc at either end (§4.10) and a contour with
/// pieces that do not meet but come within 1 µm of each other (§4.14.2). Each refusal is located
/// at the cut-in end or pieces concerned, in the frame of `loops`. With `sliding`, cut-ins that
/// would be refused start beside their hole's rightmost vertex instead where that helps.
fn bridge_in(mut loops: Vec<Vec<Segment>>, sliding: bool, stats: &mut Stats) -> Result<Vec<Segment>, Refusal> {
    let mut entries: Vec<usize> = loops
        .iter()
        .enumerate()
        .map(|(l, segments)| match l {
            0 => 0,
            _ => segments.iter().enumerate().max_by_key(|(_, segment)| (segment.start.0, std::cmp::Reverse(segment.start.1))).map_or(0, |(k, _)| k),
        })
        .collect();
    if sliding {
        slide(&mut loops, &mut entries, stats);
    }
    let bands = Bands::new(&loops);
    let mut order: Vec<usize> = (1..loops.len()).collect();
    order.sort_by_key(|&l| {
        let v = loops[l][entries[l]].start;
        (std::cmp::Reverse(v.0), v.1)
    });
    let mut joins: Vec<Vec<Join>> = loops.iter().map(|_| Vec::new()).collect();
    for hole in order {
        let v = loops[hole][entries[hole]].start;
        let (l, hit) = nearest(&loops, bands.crossing(v.1), v).map_err(|reason| Refusal::at(reason, float(v)))?;
        let segments = &loops[l];
        let (segment, h, exact) = landing(segments, hit, v.1);
        if h.0 <= v.0 {
            return Err(Refusal::at("A copper zone hole is too close to its boundary to join at the 1 nm Gerber resolution.", float(v)));
        }
        let grazed_h = grazed(segments, segment, h);
        if grazed_h || grazed(&loops[hole], entries[hole], v) {
            let reason = "A copper zone hole cannot be joined to its boundary without a cut-in tangent to a circular edge.";
            return Err(Refusal::at(reason, float(if grazed_h { h } else { v })));
        }
        let along = distance(float(segments[segment].start), float(h));
        joins[l].push(Join { segment, along, h, exact, hole });
    }
    for (l, list) in joins.iter_mut().enumerate() {
        let (n, entry) = (loops[l].len(), entries[l]);
        // A quarter-turn arc's chord grows along its travel, so `along` orders points on any segment.
        list.sort_by(|a, b| ((a.segment + n - entry) % n).cmp(&((b.segment + n - entry) % n)).then(a.along.total_cmp(&b.along)));
    }
    let cut_ins = joins.iter().enumerate().flat_map(|(l, list)| list.iter().map(move |join| (l, join)));
    separated(&loops, cut_ins.map(|(l, join)| (join.h, loops[join.hole][entries[join.hole]].start, (l, join.segment))))?;
    stats.cut_ins += loops.len() - 1;
    Ok(assemble(&loops, &entries, &joins, stats))
}

/// Closest distance between pieces of a contour that do not meet: the 1 µm that §4.14.2 requires
/// between points and segments that are not coincident, plus √2 µm, because processing may move
/// each coordinate of both pieces by 0.5 µm, so each piece by up to √2/2 µm towards the other.
const MIN_SEPARATION_NM: f64 = 1_000. * (1. + std::f64::consts::SQRT_2);

/// One straight or circular piece of a contour for the separation check: its end points, its
/// circle (centre, radius, clockwise) when it is an arc, how far the written piece may stray from
/// that circle (the §4.7.2 fuzz of an arc, or the lines [`straighten`] writes for a short one),
/// and what it belongs to.
struct Part {
    a: Vertex,
    b: Vertex,
    arc: Option<([f64; 2], f64, bool)>,
    fuzz: f64,
    owner: Owner,
    /// Travel directions at `a` and at `b`.
    heading: [[f64; 2]; 2],
}

/// A loop segment (loop, index), or a cut-in landing inside the loop segment (loop, index).
#[derive(Clone, Copy, PartialEq)]
enum Owner {
    Loop(usize, usize),
    Cut(usize, usize),
}

/// Check that pieces which do not meet stay [`MIN_SEPARATION_NM`] apart, so no allowed
/// perturbation brings them within 1 µm (§4.14.2). Exempt are pieces that meet: those sharing an
/// end point, a cut-in with the segment it lands inside, and two segments of one loop that the
/// loop joins through less than the threshold while turning by at most a right angle, so the
/// boundary runs on instead of folding back (a corner made of sub-micrometre fill edges, not a
/// notch or a strip). Candidate pairs come from a sweep over X-sorted bounding boxes, which bound
/// every quadrant-sized arc, widened by the largest threshold any pair can have. A refusal is
/// located at the closest point found between the two pieces, or at the folded corner.
fn separated(loops: &[Vec<Segment>], cut_ins: impl Iterator<Item = (Vertex, Vertex, (usize, usize))>) -> Result<(), Refusal> {
    let mut parts = Vec::new();
    let mut along = Vec::with_capacity(loops.len());
    for (l, segments) in loops.iter().enumerate() {
        let n = segments.len();
        let first = parts.len();
        let mut prefix = vec![0.];
        for k in 0..n {
            let (a, b) = (segments[k].start, segments[(k + 1) % n].start);
            let (arc, fuzz) = match segments[k].shape {
                Shape::Arc { center, clockwise, circle: (_, radius) } => {
                    let (c, ra, rb) = (float(center), distance(float(a), float(center)), distance(float(b), float(center)));
                    let chord = distance(float(a), float(b));
                    let bend = if chord < MIN_ARC_CHORD_NM { short_bend(radius, (chord / (2. * radius)).min(1.).asin(), true) + 1. } else { 0. };
                    (Some((c, (ra + rb) / 2., clockwise)), (ra - rb).abs() + bend)
                }
                Shape::Line => (None, 0.),
            };
            let heading = |at: Vertex| match arc {
                Some((c, _, clockwise)) => {
                    let (dx, dy) = (at.0 as f64 - c[0], at.1 as f64 - c[1]);
                    if clockwise { [dy, -dx] } else { [-dy, dx] }
                }
                None => [(b.0 - a.0) as f64, (b.1 - a.1) as f64],
            };
            parts.push(Part { a, b, arc, fuzz, owner: Owner::Loop(l, k), heading: [heading(a), heading(b)] });
            prefix.push(prefix[k] + distance(float(a), float(b)));
        }
        along.push(prefix);
        folds(&parts[first..])?;
    }
    parts.extend(cut_ins.map(|(h, v, landing)| {
        let heading = [(h.0 - v.0) as f64, (h.1 - v.1) as f64];
        Part { a: v, b: h, arc: None, fuzz: 0., owner: Owner::Cut(landing.0, landing.1), heading: [heading; 2] }
    }));
    let boxes: Vec<_> =
        parts.iter().map(|part| [part.a.0.min(part.b.0), part.a.1.min(part.b.1), part.a.0.max(part.b.0), part.a.1.max(part.b.1)]).collect();
    let widest = parts.iter().map(|part| part.fuzz).fold(0., f64::max);
    let reach = (MIN_SEPARATION_NM + 2. * widest).ceil() as i64 + 1;
    let mut order: Vec<usize> = (0..parts.len()).collect();
    order.sort_by_key(|&i| boxes[i][0]);
    for (at, &i) in order.iter().enumerate() {
        for &j in order[at + 1..].iter().take_while(|&&j| boxes[j][0] <= boxes[i][2] + reach) {
            if boxes[j][1] > boxes[i][3] + reach || boxes[i][1] > boxes[j][3] + reach || meet(&parts[i], &parts[j], &along) {
                continue;
            }
            let (gap, at) = gap(&parts[i], &parts[j]);
            if gap < MIN_SEPARATION_NM + parts[i].fuzz + parts[j].fuzz {
                let reason = format!(
                    "Two of its edges that do not meet are {} nm apart. Gerber §4.14.2 lets processing move each coordinate by 0.5 µm and still requires 1 µm between them, so they need {} nm.",
                    crate::board::gap_text::whole_nm(gap),
                    crate::board::gap_text::whole_nm_up(MIN_SEPARATION_NM + parts[i].fuzz + parts[j].fuzz)
                );
                return Err(Refusal::at(reason, at));
            }
        }
    }
    Ok(())
}

/// Check the corners of one loop of three or more pieces. Pieces that share a corner are not
/// compared by [`separated`], yet where the loop turns back by more than a right angle the
/// allowed perturbation could fold them onto each other, as in a triangle a few hundred
/// nanometres high. Moving each end by up to √2/2 µm (plus its fuzz) turns a piece of length L
/// by up to asin(√2 µm / L); after both pieces turn toward each other by that much, the corner
/// must stay open and keep the far end of the shorter piece 1 µm from the other one. A refusal is
/// located at the corner.
fn folds(parts: &[Part]) -> Result<(), Refusal> {
    let n = parts.len();
    if n < 3 {
        return Ok(());
    }
    let turn = |part: &Part, length: f64| ((1_000. * std::f64::consts::SQRT_2 + 2. * part.fuzz) / length).min(1.).asin();
    for k in 0..n {
        let (p, q) = (&parts[(k + n - 1) % n], &parts[k]);
        let ([x, y], [u, v]) = (p.heading[1], q.heading[0]);
        let dot = x * u + y * v;
        if dot >= 0. {
            continue;
        }
        let corner = (-dot / (x.hypot(y) * u.hypot(v))).clamp(-1., 1.).acos();
        let (lp, lq) = (distance(float(p.a), float(p.b)), distance(float(q.a), float(q.b)));
        let open = corner - turn(p, lp) - turn(q, lq);
        if open <= 0. || lp.min(lq) * open.sin() < 1_000. {
            let reason = format!(
                "Two of its edges meet at a {:.1}° corner. Gerber §4.14.2 lets processing move each coordinate by 0.5 µm, which could fold them onto each other.",
                corner.to_degrees()
            );
            return Err(Refusal::at(reason, float(q.a)));
        }
    }
    Ok(())
}

/// Whether two pieces meet, so their distance is not checked (see [`separated`]).
fn meet(p: &Part, q: &Part, along: &[Vec<f64>]) -> bool {
    // Loops touch only through cut-ins: pieces of two loops that merely round to one point are
    // still measured.
    let other_loops = matches!((p.owner, q.owner), (Owner::Loop(l, _), Owner::Loop(m, _)) if l != m);
    if !other_loops && [p.a, p.b].iter().any(|end| *end == q.a || *end == q.b) {
        return true;
    }
    match (p.owner, q.owner) {
        (Owner::Loop(l, k), Owner::Cut(m, j)) | (Owner::Cut(m, j), Owner::Loop(l, k)) => (l, k) == (m, j),
        (Owner::Loop(l, i), Owner::Loop(m, j)) if l == m => {
            let (prefix, (first, second)) = (&along[l], if i < j { (p, q) } else { (q, p) });
            let (i, j) = (i.min(j), i.max(j));
            let total = prefix[prefix.len() - 1];
            // The loop runs from the first to the second through the segments between them, and
            // from the second around to the first through the rest.
            let runs_on = |from: &Part, to: &Part, between: f64| {
                let ([x, y], [u, v]) = (from.heading[1], to.heading[0]);
                between < MIN_SEPARATION_NM && x * u + y * v >= 0.
            };
            runs_on(first, second, prefix[j] - prefix[i + 1]) || runs_on(second, first, total - prefix[j + 1] + prefix[i])
        }
        _ => false,
    }
}

/// Whether `p` lies within the sweep of the arc from `a` to `b` about `c` (at most a half turn).
fn within(p: [f64; 2], c: [f64; 2], a: Vertex, b: Vertex, clockwise: bool) -> bool {
    let (u, v, w) = ([a.0 as f64 - c[0], a.1 as f64 - c[1]], [b.0 as f64 - c[0], b.1 as f64 - c[1]], [p[0] - c[0], p[1] - c[1]]);
    let (from, to) = (u[0] * w[1] - u[1] * w[0], w[0] * v[1] - w[1] * v[0]);
    if clockwise { from <= 0. && to <= 0. } else { from >= 0. && to >= 0. }
}

/// Distance from a point to a piece.
fn reach_to(p: [f64; 2], part: &Part) -> f64 {
    let (a, b) = (float(part.a), float(part.b));
    match part.arc {
        Some((c, r, clockwise)) if within(p, c, part.a, part.b, clockwise) => (distance(p, c) - r).abs(),
        Some(_) => distance(p, a).min(distance(p, b)),
        None => {
            let d = [b[0] - a[0], b[1] - a[1]];
            let t = (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / (d[0] * d[0] + d[1] * d[1])).clamp(0., 1.);
            distance(p, [a[0] + t * d[0], a[1] + t * d[1]])
        }
    }
}

/// Whether two pieces cross or touch: exact orientation tests for two lines, circle
/// intersections checked against each sweep otherwise.
fn crossing(p: &Part, q: &Part) -> bool {
    let orient =
        |a: Vertex, b: Vertex, c: Vertex| (i128::from(b.0 - a.0) * i128::from(c.1 - a.1) - i128::from(b.1 - a.1) * i128::from(c.0 - a.0)).signum();
    let on_line = |part: &Part, x: [f64; 2]| {
        let (a, b) = (float(part.a), float(part.b));
        let t = ((x[0] - a[0]) * (b[0] - a[0]) + (x[1] - a[1]) * (b[1] - a[1])) / ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2));
        (0. ..=1.).contains(&t)
    };
    let on = |part: &Part, x: [f64; 2]| match part.arc {
        Some((c, _, clockwise)) => within(x, c, part.a, part.b, clockwise),
        None => on_line(part, x),
    };
    match (p.arc, q.arc) {
        (None, None) => {
            let (d1, d2, d3, d4) = (orient(q.a, q.b, p.a), orient(q.a, q.b, p.b), orient(p.a, p.b, q.a), orient(p.a, p.b, q.b));
            d1 * d2 < 0 && d3 * d4 < 0
        }
        (Some((c, r, _)), None) | (None, Some((c, r, _))) => {
            let line = if p.arc.is_none() { p } else { q };
            let (a, b) = (float(line.a), float(line.b));
            let (d, f) = ([b[0] - a[0], b[1] - a[1]], [a[0] - c[0], a[1] - c[1]]);
            let (qa, qb, qc) = (d[0] * d[0] + d[1] * d[1], 2. * (f[0] * d[0] + f[1] * d[1]), f[0] * f[0] + f[1] * f[1] - r * r);
            let disc = qb * qb - 4. * qa * qc;
            disc >= 0.
                && [-1., 1.].iter().any(|sign| {
                    let t = (-qb + sign * disc.sqrt()) / (2. * qa);
                    (0. ..=1.).contains(&t) && on(p, [a[0] + t * d[0], a[1] + t * d[1]]) && on(q, [a[0] + t * d[0], a[1] + t * d[1]])
                })
        }
        (Some((c1, r1, _)), Some((c2, r2, _))) => {
            let d = distance(c1, c2);
            if d == 0. || d > r1 + r2 || d < (r1 - r2).abs() {
                return false;
            }
            let x = (d * d + r1 * r1 - r2 * r2) / (2. * d);
            let y = (r1 * r1 - x * x).max(0.).sqrt();
            let (ux, uy) = ((c2[0] - c1[0]) / d, (c2[1] - c1[1]) / d);
            [-1., 1.].iter().any(|sign| {
                let point = [c1[0] + x * ux - sign * y * uy, c1[1] + x * uy + sign * y * ux];
                on(p, point) && on(q, point)
            })
        }
    }
}

/// Shortest distance between two pieces and a point of one of them where it is found: zero when
/// they cross, otherwise the least of the end point distances and, for arcs, of the arc points
/// facing the other piece (along the line's normal, or along the line between the two centres).
/// Crossing pieces are located at the candidate point nearest the other piece.
fn gap(p: &Part, q: &Part) -> (f64, [f64; 2]) {
    let crossed = crossing(p, q);
    let mut best = (f64::INFINITY, float(p.a));
    for (point, other) in [(p.a, q), (p.b, q), (q.a, p), (q.b, p)] {
        let reach = reach_to(float(point), other);
        if reach < best.0 {
            best = (reach, float(point));
        }
    }
    for (arc, other) in [(p, q), (q, p)] {
        let Some((c, r, clockwise)) = arc.arc else { continue };
        let toward = match other.arc {
            Some((o, ..)) => [o[0] - c[0], o[1] - c[1]],
            None => [-(float(other.b)[1] - float(other.a)[1]), float(other.b)[0] - float(other.a)[0]],
        };
        let length = toward[0].hypot(toward[1]);
        if length == 0. {
            continue;
        }
        for sign in [-1., 1.] {
            let point = [c[0] + sign * r * toward[0] / length, c[1] + sign * r * toward[1] / length];
            if within(point, c, arc.a, arc.b, clockwise) {
                let reach = reach_to(point, other);
                if reach < best.0 {
                    best = (reach, point);
                }
            }
        }
    }
    if crossed { (0., best.1) } else { best }
}

/// Walk the loops from the outer one, each from its entry vertex, entering every joined hole
/// where its cut-in leaves the segment and returning along the coincident cut-in. An explicit
/// stack keeps deeply chained holes off the call stack.
fn assemble(loops: &[Vec<Segment>], entries: &[usize], joins: &[Vec<Join>], stats: &mut Stats) -> Vec<Segment> {
    struct Walk {
        l: usize,
        step: usize,
        next: usize,
        at: Option<(Vertex, [f64; 2])>,
    }
    let cut = |start: Vertex| Segment { start, exact: float(start), shape: Shape::Line };
    let mut out = Vec::with_capacity(loops.iter().map(Vec::len).sum::<usize>() + 2 * loops.len());
    let mut stack = vec![Walk { l: 0, step: 0, next: 0, at: None }];
    while let Some(walk) = stack.last_mut() {
        let segments = &loops[walk.l];
        let n = segments.len();
        if walk.step == n {
            let done = walk.l;
            stack.pop();
            if done != 0 {
                out.push(cut(loops[done][entries[done]].start));
            }
            continue;
        }
        let k = (entries[walk.l] + walk.step) % n;
        let (p, exact) = walk.at.unwrap_or((segments[k].start, segments[k].exact));
        if let Some(join) = joins[walk.l].get(walk.next).filter(|join| join.segment == k) {
            if join.h != p {
                out.push(Segment { start: p, exact, shape: shape(p, join.h, segments[k].arc(), stats) });
            }
            walk.at = Some((join.h, join.exact));
            walk.next += 1;
            out.push(cut(join.h));
            stack.push(Walk { l: join.hole, step: 0, next: 0, at: None });
            continue;
        }
        let shape = match walk.at {
            None => segments[k].shape,
            Some(_) => shape(p, segments[(k + 1) % n].start, segments[k].arc(), stats),
        };
        out.push(Segment { start: p, exact, shape });
        walk.at = None;
        walk.step += 1;
    }
    out
}

/// Most bands one segment is copied into before it moves to the list every ray checks.
const BAND_COPIES: usize = 16;

/// Segments sorted into horizontal bands by the Y range they span, so a horizontal ray only
/// looks at the segments of its own band. Written segments are straight or within one quadrant,
/// so their end points bound their Y range. A segment spanning more than [`BAND_COPIES`] bands
/// is kept once in `long` instead, which every ray also looks at, so the index stays linear in
/// its segments while ordinary arcs, a few bands tall, stay out of every ray's way.
struct Bands {
    low: i64,
    height: i64,
    bands: Vec<Vec<(usize, usize)>>,
    long: Vec<(usize, usize)>,
}

impl Bands {
    fn new(loops: &[Vec<Segment>]) -> Self {
        let ys = loops.iter().flatten().map(|segment| segment.start.1);
        let (low, high) = (ys.clone().min().unwrap_or(0), ys.max().unwrap_or(0));
        let total: usize = loops.iter().map(Vec::len).sum();
        let count = (total / 8).clamp(1, 1 << 16) as i64;
        let height = ((high - low) / count + 1).max(1);
        let (mut bands, mut long) = (vec![Vec::new(); ((high - low) / height + 1) as usize], Vec::new());
        for (l, segments) in loops.iter().enumerate() {
            let n = segments.len();
            for k in 0..n {
                let (a, b) = (segments[k].start.1, segments[(k + 1) % n].start.1);
                let (first, last) = (((a.min(b) - low) / height) as usize, ((a.max(b) - low) / height) as usize);
                if last - first >= BAND_COPIES {
                    long.push((l, k));
                    continue;
                }
                for band in &mut bands[first..=last] {
                    band.push((l, k));
                }
            }
        }
        Self { low, height, bands, long }
    }

    /// The segments whose Y range may reach into `low..=high`; one may be listed twice.
    fn between(&self, low: i64, high: i64) -> impl Iterator<Item = &(usize, usize)> {
        let band = |y: i64| ((y - self.low).max(0) / self.height) as usize;
        let (first, last) = (band(low).min(self.bands.len()), (band(high) + 1).min(self.bands.len()));
        self.bands[first..last.max(first)].iter().flatten().chain(&self.long)
    }

    /// The segments whose Y range may contain `y`.
    fn crossing(&self, y: i64) -> impl Iterator<Item = &(usize, usize)> {
        let band = usize::try_from((y - self.low) / self.height).ok().and_then(|band| self.bands.get(band));
        band.map_or(&[][..], Vec::as_slice).iter().chain(&self.long)
    }
}

/// The analytic X at which the segment `k` crosses the horizontal line at `y` between its ends.
/// A segment that only touches the line with an end does not cross it.
fn meets(segments: &[Segment], k: usize, y: i64) -> Option<f64> {
    let n = segments.len();
    let (a, b) = (segments[k].start, segments[(k + 1) % n].start);
    if a.1 == y || b.1 == y || (a.1 < y) == (b.1 < y) {
        return None;
    }
    let (low, high) = (a.0.min(b.0) as f64, a.0.max(b.0) as f64);
    let x = match segments[k].shape {
        Shape::Line => {
            let (p, q) = (segments[k].exact, segments[(k + 1) % n].exact);
            if p[1] == q[1] { a.0 as f64 } else { p[0] + (y as f64 - p[1]) * (q[0] - p[0]) / (q[1] - p[1]) }
        }
        Shape::Arc { circle: (center, radius), .. } => {
            let reach = (radius * radius - (y as f64 - center[1]).powi(2)).max(0.).sqrt();
            if (a.0 + b.0) as f64 >= 2. * center[0] { center[0] + reach } else { center[0] - reach }
        }
    };
    Some(x.clamp(low, high))
}

/// Find the first of `candidates` a horizontal ray from `v` in +X meets, preferring an existing
/// vertex at the same X. Written segments are straight or within one quadrant of their circle,
/// so each meets the ray's line at most once (a horizontal line on it is met at its nearer end).
fn nearest<'a>(loops: &[Vec<Segment>], candidates: impl Iterator<Item = &'a (usize, usize)>, v: Vertex) -> Result<(usize, Hit), &'static str> {
    let mut best: Option<(f64, usize, Hit)> = None;
    let mut offer = |x: f64, l: usize, hit: Hit| {
        if x > v.0 as f64
            && best.as_ref().is_none_or(|(bx, _, current)| x < *bx || (x == *bx && matches!((current, &hit), (Hit::Inside(..), Hit::Vertex(_)))))
        {
            best = Some((x, l, hit));
        }
    };
    for &(l, k) in candidates {
        let segments = &loops[l];
        let a = segments[k].start;
        if a.1 == v.1 {
            offer(a.0 as f64, l, Hit::Vertex(k));
        }
        if let Some(x) = meets(segments, k, v.1) {
            offer(x, l, Hit::Inside(k, x));
        }
    }
    best.map(|(_, l, hit)| (l, hit)).ok_or("A copper zone hole could not be joined to its boundary.")
}

/// Place the island's output-frame contours as one region per copy, tagged as conductor
/// copper (§5.6.10). `G75` precedes the region when it has arcs, because only D01, D02 and G01–G03
/// may appear inside one (§4.10.2); linear mode is restored before it ends.
fn region(gerber: &mut Gerber, contours: &[Vec<Segment>], function: ApertureFunction) {
    let body = &mut gerber.body;
    let frame = gerber.frame;
    let zero = frame.to_output(Point { x_nm: 0, y_nm: 0 });
    for copy in &gerber.copies {
        // Pours are already snapped to output axes. Undo the frame exactly before placement.
        let place = |(x, y): Vertex| {
            let p = frame.to_output(copy.point(Point { x_nm: x - zero.x_nm, y_nm: zero.y_nm - y }));
            (p.x_nm, p.y_nm)
        };
        if contours.iter().flatten().any(|segment| segment.shape != Shape::Line) {
            body.push_str("G75*\n");
        }
        function.set(body);
        body.push_str("G36*\n");
        let mut mode = "G01*";
        for contour in contours {
            let Some(first) = contour.first() else { continue };
            let (x, y) = place(first.start);
            let _ = writeln!(body, "X{x}Y{y}D02*");
            for (i, segment) in contour.iter().enumerate() {
                let (x, y) = place(contour[(i + 1) % contour.len()].start);
                let wanted = match segment.shape {
                    Shape::Line => "G01*",
                    Shape::Arc { clockwise: true, .. } => "G02*",
                    Shape::Arc { clockwise: false, .. } => "G03*",
                };
                if wanted != mode {
                    let _ = writeln!(body, "{wanted}");
                    mode = wanted;
                }
                match segment.shape {
                    Shape::Line => {
                        let _ = writeln!(body, "X{x}Y{y}D01*");
                    }
                    Shape::Arc { center, .. } => {
                        let (cx, cy) = place(center);
                        let (sx, sy) = place(segment.start);
                        let _ = writeln!(body, "X{x}Y{y}I{}J{}D01*", cx - sx, cy - sy);
                    }
                }
            }
        }
        if mode != "G01*" {
            body.push_str("G01*\n");
        }
        body.push_str("G37*\n");
        body.push_str(DELETE_APERTURE_FUNCTION);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcbcraft_geometry::planar::{Operation, Regions};

    const MM: i64 = 1_000_000;

    /// Distinct nonconsecutive vertices can snap to the same Gerber coordinate.
    #[test]
    fn a_boundary_that_touches_itself_after_rounding_is_refused() {
        let boundary = Boundary {
            outer: [[-10000., -10000.], [-10000., 10000.], [0., 0.4], [10000., 10000.], [10000., -10000.], [0., -0.4]]
                .into_iter()
                .map(|start_nm| Edge::Line { start_nm })
                .collect(),
            holes: Vec::new(),
        };
        let result = contour(&boundary, Frame::BOARD_ZERO, &mut Stats::default());
        assert!(result.is_err(), "export accepted a contour whose nonconsecutive edges touch: {result:?}");
    }

    fn rect(x: i64, y: i64, w: i64, h: i64) -> Regions {
        Regions::polygon(&[[x, y], [x + w, y], [x + w, y + h], [x, y + h]].map(|p| p.map(|v| v * MM / 10))).unwrap()
    }

    /// Cut the holes from a 10 mm square and write its single region.
    fn written_board(holes: &[Regions]) -> (Vec<Segment>, Stats, f64) {
        let mut material = rect(0, 0, 100, 100);
        for hole in holes {
            material = material.boolean(hole, Operation::Difference).unwrap();
        }
        let boundaries = material.boundaries().unwrap();
        assert_eq!(boundaries.len(), 1);
        let mut stats = Stats::default();
        let contour = contour(&boundaries[0], Frame::BOARD_ZERO, &mut stats).unwrap();
        (contour, stats, material.area().unwrap().value_nm2)
    }

    /// Straight segments of a contour between consecutive vertices.
    fn lines(contour: &[Segment]) -> Vec<(Vertex, Vertex)> {
        (0..contour.len()).map(|i| (contour[i].start, contour[(i + 1) % contour.len()].start)).collect()
    }

    fn turn(a: Vertex, b: Vertex, c: Vertex) -> i128 {
        i128::from(b.0 - a.0) * i128::from(c.1 - a.1) - i128::from(b.1 - a.1) * i128::from(c.0 - a.0)
    }

    /// Holes are joined by horizontal cut-ins made of two fully-coincident segments, and the
    /// contour has no other crossing or overlap, also when a cut-in runs into another hole's
    /// vertex along that hole's edge and when two holes share their rightmost X.
    #[test]
    fn holes_join_with_horizontal_fully_coincident_cut_ins() {
        let holes = [rect(10, 10, 20, 20), rect(10, 40, 20, 10), rect(50, 40, 10, 10), rect(70, 70, 15, 5), rect(15, 70, 10, 10)];
        let (contour, stats, area) = written_board(&holes);
        assert_eq!(stats.cut_ins, holes.len());
        assert_eq!(stats.arcs, 0);
        let lines = lines(&contour);
        assert!(lines.iter().all(|(a, b)| a != b), "no zero-length segment");
        let twins: Vec<_> = (0..lines.len()).filter(|&i| lines.iter().any(|&(a, b)| (b, a) == lines[i])).collect();
        assert_eq!(twins.len(), 2 * holes.len(), "each cut-in is a pair of fully-coincident segments");
        assert!(twins.iter().all(|&i| lines[i].0.1 == lines[i].1.1), "cut-ins are horizontal");
        for i in 0..lines.len() {
            for j in i + 2..lines.len() {
                if i == 0 && j == lines.len() - 1 {
                    continue;
                }
                let ((a, b), (c, d)) = (lines[i], lines[j]);
                let proper = turn(a, b, c).signum() * turn(a, b, d).signum() < 0 && turn(c, d, a).signum() * turn(c, d, b).signum() < 0;
                assert!(!proper, "segments {i} and {j} cross");
                if turn(a, b, c) == 0 && turn(a, b, d) == 0 && (a, b) != (d, c) {
                    let axis = |p: Vertex| if a.0 == b.0 { p.1 } else { p.0 };
                    let overlap = axis(a).max(axis(b)).min(axis(c).max(axis(d))) - axis(a).min(axis(b)).max(axis(c).min(axis(d)));
                    assert!(overlap <= 0, "collinear segments {i} and {j} overlap");
                }
            }
        }
        assert!((super::area(&contour) - area).abs() < 1., "the cut-ins add no area: {} against {area}", super::area(&contour));
    }

    /// A hole whose rightmost, leftmost, top and bottom corners each face the extreme of a round
    /// hole is still joined: its cut-in starts beside the corner, and the written area is kept.
    #[test]
    fn a_hole_facing_round_holes_on_every_side_is_joined_beside_its_corner() {
        // Each corner of the diamond is level with the top of one circle, where a cut-in would be
        // tangent to it.
        let diamond = Regions::polygon(&[[5 * MM, 4 * MM], [6 * MM, 5 * MM], [5 * MM, 6 * MM], [4 * MM, 5 * MM]]).unwrap();
        let round = |x: i64, y: i64| Regions::circle([x, y], 500_000).unwrap();
        let holes = [diamond, round(8 * MM, 4_500_000), round(2 * MM, 5_500_000), round(5_500_000, 8 * MM), round(4_500_000, 2 * MM)];
        let (contour, stats, area) = written_board(&holes);
        assert_eq!(stats.cut_ins, holes.len());
        assert!((super::area(&contour) - area).abs() < 10_000., "{} against {area}", super::area(&contour));
        let lines = lines(&contour);
        let twins = lines.iter().filter(|&&(a, b)| lines.contains(&(b, a))).count();
        assert_eq!(twins, 2 * holes.len(), "each cut-in is a pair of fully-coincident segments");
    }

    /// The thermal gap around a pad is joined when a spoke is as wide as the pad's flat side, so
    /// each piece of the gap has a corner where its outer arc starts. The default spoke on the
    /// built-in 0402 footprint does that, and each direction is tangent at one of the corners.
    #[test]
    fn a_thermal_gap_whose_spokes_end_where_its_arcs_start_is_joined() {
        let at = |x: i64, y: i64| [5 * MM + x * 10_000, 5 * MM + y * 10_000];
        let square = |w: i64, h: i64| Regions::polygon(&[at(-w, -h), at(w, -h), at(w, h), at(-w, h)]).unwrap();
        let pad = square(15, 15).offset_line_arc(150_000).unwrap();
        let mut gap = pad.offset_line_arc(250_000).unwrap().boolean(&pad, Operation::Difference).unwrap();
        for spoke in [square(100, 15), square(15, 100)] {
            gap = gap.boolean(&spoke, Operation::Difference).unwrap();
        }
        let (contour, stats, area) = written_board(&[gap]);
        assert_eq!(stats.cut_ins, 4);
        assert!((super::area(&contour) - area).abs() < 10_000., "{} against {area}", super::area(&contour));
    }

    /// A circular clearance stays four exact quarter arcs within the documented bound; its
    /// rightmost point is a vertex, so the cut-in starts there.
    #[test]
    fn circular_holes_keep_exact_quarter_arcs() {
        let hole = Regions::circle([3_333_333, 6_666_667], 2_000_001).unwrap();
        let (contour, stats, area) = written_board(&[hole]);
        assert_eq!((stats.arcs, stats.cut_ins), (4, 1));
        assert!(stats.deviation_nm <= 3. * std::f64::consts::FRAC_1_SQRT_2, "{}", stats.deviation_nm);
        assert!(contour.iter().any(|segment| segment.start == (4_333_334, -6_666_667)), "the rightmost point, in output axes, is a vertex");
        assert!((super::area(&contour) - area).abs() < 2. * 7_000_000., "{} against {area}", super::area(&contour));
    }

    /// A closed contour of one arc from `start` to `end` and the line back, with its short arcs
    /// written as lines.
    fn bent(start: Vertex, end: Vertex, arc: ([f64; 2], f64, bool)) -> (Vec<Segment>, Stats) {
        let mut stats = Stats::default();
        let shape = shape(start, end, Some(arc), &mut stats);
        let contour = vec![Segment { start, exact: float(start), shape }, Segment { start: end, exact: float(end), shape: Shape::Line }];
        (straighten(contour, &mut stats), stats)
    }

    /// Arcs under the minimum chord around copper are their chord, within the bound, and a loop
    /// that rounds away entirely is refused rather than written empty.
    #[test]
    fn short_arcs_become_lines_and_collapsed_loops_are_refused() {
        let arc = ([0., 0.], 100_000., false);
        let (lines, stats) = bent((100_000, 0), (99_999, 447), arc);
        assert!(lines.len() == 2 && lines.iter().all(|segment| segment.shape == Shape::Line), "{lines:?}");
        assert!(stats.deviation_nm < 1.8, "{}", stats.deviation_nm);
        assert!(matches!(bent((100_000, 0), (99_500, 9_987), arc).0[0].shape, Shape::Arc { .. }));
        let tiny = [Piece { start: [0.2, 0.1], arc: None }, Piece { start: [0.4, 0.3], arc: None }, Piece { start: [0.1, 0.4], arc: None }];
        assert!(written(&tiny, &mut Stats::default()).is_err());
    }

    /// An arc is written only when its end points stay at least 1 µm apart after each moves by
    /// the ±0.5 µm per coordinate that §4.14.2 allows. A 1131 nm chord can close to 1 nm and
    /// flip a quarter arc into a nearly full circle, so it is lines; a 2.5 µm chord stays an arc.
    #[test]
    fn arcs_keep_their_end_points_apart_under_the_allowed_perturbation() {
        let arc = ([0., 0.], 71_100f64.hypot(70_300.), false);
        assert!(bent((71_100, 70_300), (70_300, 71_100), arc).0.iter().all(|segment| segment.shape == Shape::Line));
        assert!(matches!(bent((72_000, 69_368), (70_232, 71_134), arc).0[0].shape, Shape::Arc { .. }));
    }

    /// A clearance whose round edge ends 2 µm past the top of its circle: the 2 µm piece is too
    /// short for an arc, and its chord would put copper about 5 nm inside the clearance. It is
    /// written as the two tangents at its ends instead, which keep every written point outside
    /// the circle, and the pour's other lines near the circle stay outside it too.
    #[test]
    fn short_arcs_never_add_copper_to_a_clearance() {
        let (c, r) = ([5 * MM, 5 * MM], 100_000);
        let side = Regions::polygon(&[
            [c[0] - 302_000, c[1] - 150_000],
            [c[0] - 2_000, c[1] - 150_000],
            [c[0] - 2_000, c[1] + 150_000],
            [c[0] - 302_000, c[1] + 150_000],
        ]);
        let hole = Regions::circle(c, 2 * r).unwrap().boolean(&side.unwrap(), Operation::Union).unwrap();
        let (contour, _, _) = written_board(&[hole]);
        let center = Frame::BOARD_ZERO.to_output_nm([c[0] as f64, c[1] as f64]);
        let lines = lines(&contour);
        let near: Vec<_> = (0..contour.len())
            .filter(|&i| contour[i].shape == Shape::Line)
            .map(|i| lines[i])
            .filter(|&(a, b)| [a, b].iter().all(|&p| (distance(float(p), center) - r as f64).abs() < 3_000.))
            .collect();
        assert!(near.len() >= 2, "the short piece is written with lines: {near:?}");
        for (a, b) in near {
            let middle = [(a.0 + b.0) as f64 / 2., (a.1 + b.1) as f64 / 2.];
            assert!(distance(middle, center) >= r as f64 - 1., "the line {a:?}-{b:?} enters the clearance");
        }
    }

    /// A line beyond the documented tolerance is refused: copper with 1.5 µm corner radii has
    /// corner arcs too short to write, and their chords cut 439 nm into the corners.
    #[test]
    fn a_line_beyond_the_tolerance_is_refused() {
        let material = Regions::rounded_core(&[[4 * MM, 4 * MM], [5 * MM, 4 * MM], [5 * MM, 5 * MM], [4 * MM, 5 * MM]], 1_500.).unwrap();
        let boundaries = material.boundaries().unwrap();
        let error = contour(&boundaries[0], Frame::BOARD_ZERO, &mut Stats::default()).unwrap_err();
        assert!(error.reason.contains("100 nm"), "{error}");
    }

    /// Pieces that do not meet must be 1 + √2 µm apart: processing may move both by √2/2 µm
    /// towards each other and §4.14.2 still requires 1 µm. This holds for straight edges, arcs and
    /// a diagonal strip, whose 1131 nm width closes with each coordinate moved under 0.5 µm.
    #[test]
    fn segments_closer_than_the_separation_are_refused() {
        let square = |x: i64| Regions::polygon(&[[x, 2 * MM], [x + MM, 2 * MM], [x + MM, 4 * MM], [x, 4 * MM]]).unwrap();
        let disc = |x: i64| Regions::circle([x + MM / 2, 3 * MM], MM).unwrap();
        // Right triangles whose long sides face each other across x + y = 5 mm + gap.
        let wedge = |x: i64| {
            let d = x - 3 * MM;
            let points = if x == 2 * MM {
                [[2 * MM, 2 * MM], [3 * MM, 2 * MM], [2 * MM, 3 * MM]]
            } else {
                [[2 * MM + d, 3 * MM + d], [3 * MM + d, 2 * MM + d], [3 * MM + d, 3 * MM + d]]
            };
            Regions::polygon(&points).unwrap()
        };
        type Hole<'a> = &'a dyn Fn(i64) -> Regions;
        let cases: [(Hole, i64, bool); 8] = [
            (&square, 500, false),
            (&square, 2_000, false),
            (&square, 2_500, true),
            (&disc, 500, false),
            (&disc, 2_500, true),
            (&wedge, 800, false),
            (&wedge, 1_600, false),
            (&wedge, 3_000, true),
        ];
        for (hole, gap, ok) in cases {
            let material = rect(0, 0, 100, 100)
                .boolean(&hole(2 * MM), Operation::Difference)
                .unwrap()
                .boolean(&hole(3 * MM + gap), Operation::Difference)
                .unwrap();
            let boundaries = material.boundaries().unwrap();
            let result = contour(&boundaries[0], Frame::BOARD_ZERO, &mut Stats::default());
            assert_eq!(result.is_ok(), ok, "gap {gap}: {:?}", result.err());
            if let Err(error) = result {
                assert!(error.reason.contains("1 µm"), "{error}");
            }
        }
    }

    /// A notch whose sides converge on a 500 nm floor: the sides do not meet, and moving the floor
    /// ends 300 nm towards each other makes them cross, so the contour is refused although the
    /// floor joins them.
    #[test]
    fn notch_sides_joined_by_a_short_floor_are_refused() {
        let notch = Regions::polygon(&[
            [5 * MM + 2_000, 10 * MM + 1_000],
            [5 * MM - 2_000, 10 * MM + 1_000],
            [5 * MM - 250, 10 * MM - 7_000],
            [5 * MM + 250, 10 * MM - 7_000],
        ])
        .unwrap();
        let material = rect(0, 0, 100, 100).boolean(&notch, Operation::Difference).unwrap();
        let boundaries = material.boundaries().unwrap();
        let error = contour(&boundaries[0], Frame::BOARD_ZERO, &mut Stats::default()).unwrap_err();
        assert!(error.reason.contains("1 µm"), "{error}");
    }

    /// The separation sweep reaches every pair the check can refuse: arcs whose end points lie
    /// 8 nm off their circle have a threshold about 16 nm above the bare separation, and their
    /// bounding boxes 2420 nm apart must still be compared.
    #[test]
    fn the_separation_sweep_reaches_arcs_with_fuzz() {
        let arc_loop = |mirror: i64, x: i64| {
            let point = |p: Vertex| (x + mirror * p.0, p.1);
            let (start, end, corner) = (point((100_005, 0)), point((70_720, 70_720)), point((0, 70_720)));
            let center = point((0, 0));
            let circle = ([center.0 as f64, center.1 as f64], 100_005.);
            vec![
                Segment { start, exact: float(start), shape: Shape::Arc { center, clockwise: mirror < 0, circle } },
                Segment { start: end, exact: float(end), shape: Shape::Line },
                Segment { start: corner, exact: float(corner), shape: Shape::Line },
            ]
        };
        let loops = [arc_loop(1, 0), arc_loop(-1, 2 * 100_005 + 2_420)];
        let error = separated(&loops, std::iter::empty()).unwrap_err();
        assert!(error.reason.contains("1 µm"), "{error}");
    }

    /// A cap whose short arc becomes its chord would be written as two reversed lines that
    /// enclose nothing; it is refused, while a quarter-turn cap keeps its arc and is written.
    #[test]
    fn a_contour_left_without_copper_by_its_short_arcs_is_refused() {
        let cap = |end: Vertex| {
            let mut stats = Stats::default();
            let start = (10_100, 0);
            let arc = shape(start, end, Some(([0., 0.], 10_100., false)), &mut stats);
            let contour = vec![Segment { start, exact: float(start), shape: arc }, Segment { start: end, exact: float(end), shape: Shape::Line }];
            bridge(contour, Vec::new(), &mut stats)
        };
        let error = cap((9_900, 2_000)).unwrap_err();
        assert!(error.reason.contains("no copper"), "{error}");
        assert!(cap((0, 10_100)).is_ok());
    }

    /// A triangle 500 nm high has every edge sharing a vertex, yet moving its apex by the
    /// allowed 0.5 µm folds it flat; it is refused, while one 5 µm high is kept.
    #[test]
    fn edges_that_could_fold_onto_each_other_are_refused() {
        let triangle = |height: i64| {
            let corners = [(0, 0), (20_000, 0), (10_000, height)];
            vec![corners.map(|start| Segment { start, exact: float(start), shape: Shape::Line }).to_vec()]
        };
        let error = separated(&triangle(500), std::iter::empty()).unwrap_err();
        assert!(error.reason.contains("fold"), "{error}");
        assert!(separated(&triangle(5_000), std::iter::empty()).is_ok());
    }

    /// Two holes whose boundaries round to one written vertex: pieces of different loops that
    /// only share a rounded point are still measured, so the loops are refused; holes 3 µm apart
    /// pass. (The fill kernel leaves no material at all for holes a few nanometres apart, so the
    /// loops are built by hand.)
    #[test]
    fn loops_that_share_only_a_rounded_point_are_refused() {
        let square = |x: i64, y: i64, w: i64, hole: bool| {
            let mut corners = vec![(x, y), (x + w, y), (x + w, y + w), (x, y + w)];
            if hole {
                corners.reverse();
            }
            corners.into_iter().map(|start| Segment { start, exact: float(start), shape: Shape::Line }).collect::<Vec<_>>()
        };
        let loops = |gap: i64| [square(0, 0, 100_000, false), square(10_000, 10_000, 10_000, true), square(20_000 + gap, 20_000 + gap, 10_000, true)];
        let error = separated(&loops(0), std::iter::empty()).unwrap_err();
        assert!(error.reason.contains("1 µm"), "{error}");
        assert!(separated(&loops(3_000), std::iter::empty()).is_ok());
    }

    /// The +X cut-in from the left hole would split the right hole's arc 1.9 µm from its top,
    /// too close to write safely; the holes are joined along another axis instead, within the
    /// tolerance.
    #[test]
    fn a_direction_whose_split_is_unsafe_gives_way_to_another() {
        let holes = [Regions::circle([5 * MM, 5 * MM], 6_000).unwrap(), Regions::circle([5 * MM - 20_000, 5 * MM - 2_400], 6_000).unwrap()];
        let (_, stats, _) = written_board(&holes);
        assert_eq!(stats.cut_ins, 2);
        assert!(stats.deviation_nm <= MAX_DEVIATION_NM, "{}", stats.deviation_nm);
    }

    /// A cut-in never meets a circular segment tangentially (§4.10.3). The +X ray from the left
    /// hole's rightmost point touches the right hole at the bottom of its circle, and the −X ray
    /// from the right hole touches the left one at its top, so the holes are joined another way.
    #[test]
    fn cut_ins_never_touch_an_arc_tangentially() {
        let holes = [Regions::circle([2 * MM, 4 * MM], 2 * MM).unwrap(), Regions::circle([5 * MM, 3 * MM], 2 * MM).unwrap()];
        let (contour, stats, area) = written_board(&holes);
        assert_eq!(stats.cut_ins, 2);
        let lines = lines(&contour);
        for &(a, b) in lines.iter().filter(|&&(a, b)| lines.contains(&(b, a))) {
            let direction = [(b.0 - a.0) as f64, (b.1 - a.1) as f64];
            let length = direction[0].hypot(direction[1]);
            for (i, segment) in contour.iter().enumerate() {
                let Shape::Arc { center, .. } = segment.shape else { continue };
                for end in [segment.start, contour[(i + 1) % contour.len()].start] {
                    if end == a || end == b {
                        let radial = [(end.0 - center.0) as f64, (end.1 - center.1) as f64];
                        let along = (radial[0] * direction[0] + radial[1] * direction[1]).abs() / length;
                        assert!(along > 1_000., "the cut-in {a:?}-{b:?} is tangent to the arc about {center:?}");
                    }
                }
            }
        }
        assert!((super::area(&contour) - area).abs() < 4. * 7_000_000., "{} against {area}", super::area(&contour));
    }

    /// Long edges are kept once, not copied into every band they span: 200 tall holes give at
    /// most two band entries per segment.
    #[test]
    fn bands_hold_each_long_edge_once() {
        let square = |x: i64, y: i64, w: i64, h: i64| {
            [(x, y), (x + w, y), (x + w, y + h), (x, y + h)].map(|start| Segment { start, exact: float(start), shape: Shape::Line }).to_vec()
        };
        let mut loops = vec![square(0, 0, 1_000 * MM, 100 * MM)];
        loops.extend((0..200).map(|i| square((i * 5 + 1) * MM, MM, MM, 98 * MM)));
        let total: usize = loops.iter().map(Vec::len).sum();
        let bands = Bands::new(&loops);
        let entries = bands.bands.iter().map(Vec::len).sum::<usize>() + bands.long.len();
        assert!(entries <= 2 * total, "{entries} band entries for {total} segments");
        assert_eq!(
            bands.crossing(50 * MM).filter(|&&(l, k)| loops[l][k].start.0 == loops[l][(k + 1) % 4].start.0).count(),
            402,
            "every vertical edge"
        );
    }
}
