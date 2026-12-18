//! Geometric support under one straight trace from retained zone fill only.
//! This does not predict electrical return quality.

use super::{Fill, IslandComponent, cuts};
use crate::{
    board::{arc::geometry::CONTACT_TOLERANCE_NM, geometry::Contour, track::Track},
    schematic::Point,
};
use pcbcraft_geometry::{
    GeometryError,
    planar::{Operation, Regions, SegmentBoundaryDistance, SegmentBoundaryWitness},
};
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use uuid::Uuid;

// Each stage has its own scan and indivisible Boolean limits; the report is separately bounded.
const MAX_SCANNED_ISLANDS: usize = 4_096;
const MAX_PROOF_BOOLEANS: usize = 96;
const MAX_EVIDENCE_BOOLEANS: usize = 32;
const MAX_EDGE_MARGIN_ISLANDS: usize = 32;
// Bound total islands visited (including foreign-net islands) in the edge-margin stage.
const MAX_EDGE_MARGIN_VISITED_ISLANDS: usize = 16_384;
// Up to 32 window clips, 31 pairwise unions, and 1 widened-capsule subtraction.
const MAX_EDGE_MARGIN_BOOLEANS: usize = 64;
const MAX_EDGE_MARGIN_BOUNDARY_EDGES: usize = 16_384;
const MAX_FINDINGS: usize = 64;
const MAX_COMPONENTS: usize = 32;

/// The retained material and projected shape used to calculate this evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    /// Analytic full-width straight track with round end caps against current zone-fill only.
    ProjectedTrackCapsuleZoneFill,
    /// The same projection on a layer with no authored zones; no fill generation is needed.
    ProjectedTrackCapsuleNoAuthoredZones,
}

/// Whether the complete projected track is supported by the selected matching-net material.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// No deficit in the checked analytic difference. This does not require one connected group.
    Covered,
    /// The difference contains positive-area material without the required material.
    Uncovered,
    /// The work limit prevented evaluating the entire projection; no provisional findings are reported.
    Incomplete,
}

/// Why a portion of the projection lacks proven matching material, or why a connected region
/// within the requested edge margin around it lacks expected-net zone fill.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FindingKind {
    /// Part of the complete deficit, which can include other-net fill as well as voids.
    MissingExpected,
    /// Other-net fill in the deficit, identified by the actual net and authored zone IDs.
    WrongNet { net: Uuid, zone: Uuid },
    /// Deficit with no retained zone-fill material. Other conductors are not evaluated here.
    NoZoneFill,
    /// Track edge (including round end caps) is closer than the requested minimum to the
    /// nearest outer or void boundary of the united expected-net zone fill at this deficit site.
    InsufficientEdgeMargin { measured_nm: i64, minimum_nm: i64, centerline_offset_nm: i64, centerline_point: Point, boundary_point: Point },
}

/// Result of an optional request-local minimum edge-margin check against united expected-net fill.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum EdgeMargin {
    /// The track edge stays at least `minimum_nm` inside the united expected-net copper boundary.
    Pass { minimum_nm: i64 },
    /// The track edge is strictly closer than `minimum_nm` to an outer or void boundary;
    /// up to `MAX_FINDINGS` `insufficient_edge_margin` findings carry each affected region's
    /// bounds and that region's own nearest witness (or a single witness-box finding if the
    /// deficit collapses below kernel tolerance; `evidence_truncated` marks omitted regions).
    BelowMinimum { minimum_nm: i64, measured_nm: i64, centerline_offset_nm: i64, centerline_point: Point, boundary_point: Point },
    /// Coverage had a deficit, so edge margin is not reported as passing.
    CoverageGap { minimum_nm: i64 },
    /// A work bound prevented completing the edge-margin measurement; coverage remains valid.
    Incomplete { minimum_nm: i64, reason: String },
    /// A geometry refusal prevented completing the edge-margin measurement; coverage remains valid.
    Unavailable { minimum_nm: i64, reason: String },
}

/// One connected piece of the relevant analytic difference or intersection.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Finding {
    #[serde(flatten)]
    pub kind: FindingKind,
    /// Conservative board-coordinate envelope of the affected region (for `InsufficientEdgeMargin`,
    /// each connected piece of the widened margin envelope outside united copper, or the nearest
    /// witness box if that difference collapses below kernel tolerance), not an exact contour or
    /// a centerline length.
    pub bounds_nm: [f64; 4],
}

/// One distinct fill-graph component intersecting the projection in matching-net zone material.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MatchingComponent {
    pub component: IslandComponent,
    /// The zone of one representative overlap, not a list of every contributing zone.
    pub zone: Uuid,
    /// Conservative bounds of the representative overlap in board nanometres.
    pub bounds_nm: [f64; 4],
}

/// Evidence for one checked track/layer/net tuple on one caller-validated source.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Coverage {
    pub method: Method,
    pub state: State,
    pub projected_bounds_nm: [f64; 4],
    pub findings: Vec<Finding>,
    pub matching: Vec<MatchingComponent>,
    /// Advisory work or presentation limits omitted witnesses or components; the state describes proof completion.
    pub evidence_truncated: bool,
    /// Present only when the request supplied `minimum_edge_margin_nm`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edge_margin: Option<EdgeMargin>,
}

/// Inspect the full straight-track capsule on a known reference layer, and optionally check
/// its minimum edge margin when `minimum_edge_margin_nm` is `Some`. The caller must supply
/// the authored track, layer and persistent net from the same current source as `fill`, not a
/// stale or unfilled board. Cancellation is sampled between kernel operations and returns no
/// partial classification.
///
/// Coverage and edge-margin outcomes are tracked separately: only the expected-net coverage
/// subtraction can produce `State::Incomplete`, advisory work limits set `evidence_truncated`,
/// and coverage geometry or provenance errors return `Err`. Once coverage proves
/// `State::Covered`, margin work limits and kernel size limits yield `EdgeMargin::Incomplete`.
/// An unavailable boundary or failed margin measurement can yield `EdgeMargin::Unavailable`.
/// Both outcomes preserve `State::Covered`. Cancellation or missing bounds on a candidate
/// fill island instead return `Err` for the whole row.
pub(in crate::board) fn analyze_cancellable(
    fill: &Fill,
    track: &Track,
    reference_layer: Uuid,
    expected_net: Uuid,
    minimum_edge_margin_nm: Option<i64>,
    canceled: Option<&AtomicBool>,
) -> Result<Coverage, String> {
    analyze_islands(on_layer(fill, reference_layer), track, expected_net, minimum_edge_margin_nm, canceled)
}

/// A retained native fill island with its original whole-fill graph coordinates.
#[derive(Clone, Copy)]
struct ZoneIsland<'a> {
    zone: Uuid,
    net: Uuid,
    region: &'a Regions,
    fill: &'a Fill,
    zone_index: usize,
    island_index: usize,
}

impl ZoneIsland<'_> {
    /// A conservative envelope may reject a candidate, but can never prove support.
    fn candidate(self, search: [f64; 4]) -> Checked<Option<[f64; 4]>> {
        let envelope = bounds(self.region)?;
        Ok(near(envelope, search).then_some(envelope))
    }

    /// An absent graph entry is inconsistent fill when a matching witness needs it.
    fn required_component(self) -> Checked<IslandComponent> {
        self.fill
            .island_component(self.zone_index, self.island_index)
            .ok_or_else(|| Stop::Unavailable("Reference fill island has no completed graph component.".into()))
    }
}

/// Run the coverage proof, advisory evidence passes, and optional edge-margin check over one
/// layer's islands in a fixed order. Islands outside the projection still spend scan units in
/// the relevant net pass.
///
/// When `minimum_edge_margin_nm` is supplied, an incomplete coverage proof reports
/// `EdgeMargin::Incomplete`, any coverage deficit reports `EdgeMargin::CoverageGap`, and
/// `edge_margin_evidence` runs only after coverage proves `State::Covered`. Edge-margin work
/// limits, kernel size-limit refusals, and geometry errors stay local to `report.edge_margin`
/// (`Incomplete` or `Unavailable`) so the proved coverage state stays intact, whereas
/// cancellation and malformed island envelopes still fail the row with `Err`.
fn analyze_islands<'a>(
    islands: impl Iterator<Item = ZoneIsland<'a>> + Clone,
    track: &Track,
    expected_net: Uuid,
    minimum_edge_margin_nm: Option<i64>,
    canceled: Option<&AtomicBool>,
) -> Result<Coverage, String> {
    let mut budget = Budget::new(MAX_PROOF_BOOLEANS, canceled);
    let (projected, mut report) = project(track, &budget, Method::ProjectedTrackCapsuleZoneFill)?;
    let (missing, witnesses) = match prove(islands.clone(), expected_net, &projected, report.projected_bounds_nm, &mut budget) {
        Ok(proof) => proof,
        Err(Stop::WorkLimit) => {
            budget.sample().map_err(Stop::message)?;
            if let Some(minimum_nm) = minimum_edge_margin_nm {
                report.edge_margin = Some(EdgeMargin::Incomplete {
                    minimum_nm,
                    reason: "Coverage proof reached its work limit before edge margin could be checked.".into(),
                });
            }
            return Ok(report);
        }
        Err(error) => return Err(error.message()),
    };
    report.state = if missing.is_empty() { State::Covered } else { State::Uncovered };
    append_findings(&mut report, &budget, FindingKind::MissingExpected, &missing).map_err(Stop::message)?;
    let matching = matching_evidence(islands.clone(), expected_net, &projected, witnesses, &mut report, canceled);
    report.evidence_truncated |= advisory_truncated(matching)?;
    if !missing.is_empty() && report.findings.len() < MAX_FINDINGS {
        let attribution = deficit_evidence(islands.clone(), expected_net, &missing, &mut report, canceled);
        report.evidence_truncated |= advisory_truncated(attribution)?;
    } else if !missing.is_empty() {
        report.evidence_truncated = true;
    }
    if let Some(minimum_nm) = minimum_edge_margin_nm {
        report.edge_margin = Some(if !missing.is_empty() {
            EdgeMargin::CoverageGap { minimum_nm }
        } else {
            edge_margin_evidence(islands, expected_net, track, minimum_nm, &mut report, canceled)?
        });
    }
    budget.sample().map_err(Stop::message)?;
    Ok(report)
}

/// Classify the full projection as lacking zone fill. Only call this after the addressed
/// snapshot proves there are no authored zones on the selected layer, not after a failed pour.
pub(crate) fn analyze_no_authored_zones(track: &Track, minimum_edge_margin_nm: Option<i64>, canceled: &AtomicBool) -> Result<Coverage, String> {
    let budget = Budget::new(0, Some(canceled));
    let (projected, mut report) = project(track, &budget, Method::ProjectedTrackCapsuleNoAuthoredZones)?;
    for kind in [FindingKind::MissingExpected, FindingKind::NoZoneFill] {
        append_findings(&mut report, &budget, kind, &projected).map_err(Stop::message)?;
    }
    if let Some(minimum_nm) = minimum_edge_margin_nm {
        report.edge_margin = Some(EdgeMargin::CoverageGap { minimum_nm });
    }
    budget.sample().map_err(Stop::message)?;
    report.state = State::Uncovered;
    Ok(report)
}

/// Both evidence paths project the same validated, full-width analytic capsule.
fn project(track: &Track, budget: &Budget<'_>, method: Method) -> Result<(Regions, Coverage), String> {
    budget.sample().map_err(Stop::message)?;
    track.validate()?;
    let contour = Contour::segment(track.start, track.end, track.width_nm).map_err(|e| e.to_string())?;
    let projected = super::region(&contour, 0).map_err(|error| format!("Could not project the straight track capsule: {error}"))?;
    let projected_bounds_nm = bounds(&projected).map_err(Stop::message)?;
    Ok((
        projected,
        Coverage {
            method,
            state: State::Incomplete,
            projected_bounds_nm,
            findings: Vec::new(),
            matching: Vec::new(),
            evidence_truncated: false,
            edge_margin: None,
        },
    ))
}

enum Stop {
    WorkLimit,
    Canceled,
    SizeLimit(String),
    Unavailable(String),
}

type Checked<T> = Result<T, Stop>;

impl Stop {
    /// Keep geometry failures and cancellation separate from the report's bounded-work state.
    fn message(self) -> String {
        match self {
            Self::Canceled => "Reference copper coverage canceled.".into(),
            Self::SizeLimit(message) | Self::Unavailable(message) => message,
            Self::WorkLimit => "Reference copper coverage exceeded its work bound.".into(),
        }
    }
}

struct Budget<'a> {
    remaining_candidates: usize,
    remaining_booleans: usize,
    canceled: Option<&'a AtomicBool>,
}

impl<'a> Budget<'a> {
    /// Start an independent stage of bounded geometry work.
    fn new(remaining_booleans: usize, canceled: Option<&'a AtomicBool>) -> Self {
        Self { remaining_candidates: MAX_SCANNED_ISLANDS, remaining_booleans, canceled }
    }

    /// Sample every visited island before skipping the other net class. Only the selected
    /// class spends this stage's scan units, including islands outside its geometry envelope.
    fn scan(&mut self, relevant_net: bool) -> Checked<bool> {
        self.sample()?;
        if relevant_net {
            self.remaining_candidates = self.remaining_candidates.checked_sub(1).ok_or(Stop::WorkLimit)?;
        }
        Ok(relevant_net)
    }

    /// Check cancellation independently of whether any candidate or exact operation was needed.
    fn sample(&self) -> Checked<()> {
        if self.canceled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Err(Stop::Canceled);
        }
        Ok(())
    }

    /// Charge one checked Boolean over analytic profiles independently of cached fill topology.
    fn boolean(&mut self, a: &Regions, b: &Regions, op: Operation) -> Checked<Regions> {
        self.sample()?;
        self.remaining_booleans = self.remaining_booleans.checked_sub(1).ok_or(Stop::WorkLimit)?;
        a.boolean_from_profiles(b, op).map_err(|error| classify_geometry_error(op, error))
    }
}

/// Separate kernel size-limit refusals from other geometry failures so edge-margin work can
/// report them as `Incomplete` rather than `Unavailable`.
fn classify_geometry_error(op: Operation, error: GeometryError) -> Stop {
    let message = format!("Reference copper coverage {op:?}: {error}");
    if error.is_size_limit() { Stop::SizeLimit(message) } else { Stop::Unavailable(message) }
}

/// An empty material result is valid for a Boolean, but never for a region expected to exist.
fn bounds(region: &Regions) -> Checked<[f64; 4]> {
    region.bounds_nm().ok_or_else(|| Stop::Unavailable("Reference coverage material has no bounds.".into()))
}

/// Bounds only prioritize a possible one-island proof; they never certify coverage.
fn encloses(outer: [f64; 4], inner: [f64; 4]) -> bool {
    outer[0] <= inner[0] && outer[1] <= inner[1] && outer[2] >= inner[2] && outer[3] >= inner[3]
}

/// Use the same numerical reserve as the fill's conservative bounds checks.
fn near(a: [f64; 4], b: [f64; 4]) -> bool {
    cuts::near(a, b, cuts::BOUND_RESERVE_NM)
}

/// Visit only the selected layer, retaining original fill indexes and order.
fn on_layer(fill: &Fill, layer: Uuid) -> impl Iterator<Item = ZoneIsland<'_>> + Clone {
    fill.zones.iter().enumerate().filter(move |(_, zone)| zone.layer == layer).flat_map(move |(zone_index, zone)| {
        zone.islands.iter().enumerate().map(move |(island_index, island)| ZoneIsland {
            zone: zone.id,
            net: zone.net,
            region: &island.region,
            fill,
            zone_index,
            island_index,
        })
    })
}

/// An exact difference against expected material determines coverage; component and foreign
/// work cannot spend this budget. Try islands that might cover the projection outright before
/// smaller ones, irrespective of authored priority/UUID order. Once the residual is empty,
/// later matching material cannot change the answer. Retain a full-projection witness only
/// when one subtraction proved it, to avoid clipping the identical overlap again.
fn prove<'a>(
    islands: impl Iterator<Item = ZoneIsland<'a>>,
    net: Uuid,
    projected: &Regions,
    projected_bounds: [f64; 4],
    budget: &mut Budget<'_>,
) -> Checked<(Regions, Option<MatchingComponent>)> {
    let mut deferred = Vec::new();
    let mut missing = projected.clone();
    let mut missing_bounds = projected_bounds;
    for island in islands {
        if !budget.scan(island.net == net)? {
            continue;
        }
        let Some(envelope) = island.candidate(missing_bounds)? else { continue };
        if !encloses(envelope, projected_bounds) {
            deferred.push((island.region, envelope));
            continue;
        }
        let next = budget.boolean(&missing, island.region, Operation::Difference)?;
        if next.is_empty() {
            let witness = if &missing == projected {
                Some(MatchingComponent { zone: island.zone, component: island.required_component()?, bounds_nm: projected_bounds })
            } else {
                None
            };
            return Ok((next, witness));
        }
        missing = next;
        missing_bounds = bounds(&missing)?;
    }
    for (region, envelope) in deferred {
        budget.sample()?;
        if near(envelope, missing_bounds) {
            missing = budget.boolean(&missing, region, Operation::Difference)?;
            if missing.is_empty() {
                break;
            }
            missing_bounds = bounds(&missing)?;
        }
    }
    Ok((missing, None))
}

/// Record one exact representative overlap per component. Skip further intersections in a
/// witnessed group; sharing a net alone does not make two islands one component.
fn matching_evidence<'a>(
    islands: impl Iterator<Item = ZoneIsland<'a>>,
    net: Uuid,
    projected: &Regions,
    witness: Option<MatchingComponent>,
    report: &mut Coverage,
    canceled: Option<&AtomicBool>,
) -> Checked<()> {
    report.matching.extend(witness);
    let mut budget = Budget::new(MAX_EVIDENCE_BOOLEANS, canceled);
    for island in islands {
        if !budget.scan(island.net == net)? {
            continue;
        }
        if island.candidate(report.projected_bounds_nm)?.is_none() {
            continue;
        }
        let component = island.required_component()?;
        if report.matching.iter().any(|group| group.component == component) {
            continue;
        }
        let overlap = budget.boolean(projected, island.region, Operation::Intersection)?;
        if !overlap.is_empty() {
            if report.matching.len() == MAX_COMPONENTS {
                return Err(Stop::WorkLimit);
            }
            report.matching.push(MatchingComponent { zone: island.zone, component, bounds_nm: bounds(&overlap)? });
        }
    }
    Ok(())
}

/// Attribute the proved deficit to actual other-net zones. Only claim absent zone fill after
/// subtracting every relevant foreign island; a partially processed residual is not a void.
fn deficit_evidence<'a>(
    islands: impl Iterator<Item = ZoneIsland<'a>>,
    net: Uuid,
    missing: &Regions,
    report: &mut Coverage,
    canceled: Option<&AtomicBool>,
) -> Checked<()> {
    let mut budget = Budget::new(MAX_EVIDENCE_BOOLEANS, canceled);
    let missing_bounds = bounds(missing)?;
    let mut voids = missing.clone();
    for island in islands {
        if !budget.scan(island.net != net)? {
            continue;
        }
        if island.candidate(missing_bounds)?.is_none() {
            continue;
        }
        if report.findings.len() == MAX_FINDINGS {
            return Err(Stop::WorkLimit);
        }
        let overlap = budget.boolean(missing, island.region, Operation::Intersection)?;
        if !overlap.is_empty() {
            append_findings(report, &budget, FindingKind::WrongNet { zone: island.zone, net: island.net }, &overlap)?;
            if !voids.is_empty() {
                voids = budget.boolean(&voids, island.region, Operation::Difference)?;
            }
        }
    }
    append_findings(report, &budget, FindingKind::NoZoneFill, &voids)
}

/// Measure the shortest distance from the track edge (including round end caps) to the
/// nearest outer or void boundary of united expected-net zone fill. Same-net internal seams
/// vanish in the union. Work-limit and kernel refusals stay local to `edge_margin` so the
/// proved coverage state is preserved; malformed islands and cancellation still fail the row
/// as in the coverage passes.
fn edge_margin_evidence<'a>(
    islands: impl Iterator<Item = ZoneIsland<'a>>,
    net: Uuid,
    track: &Track,
    minimum_nm: i64,
    report: &mut Coverage,
    canceled: Option<&AtomicBool>,
) -> Result<EdgeMargin, String> {
    let mut budget = Budget::new(MAX_EDGE_MARGIN_BOOLEANS, canceled);
    budget.sample().map_err(Stop::message)?;
    if minimum_nm == 0 {
        return Ok(EdgeMargin::Pass { minimum_nm });
    }
    let [x0, y0, x1, y1] = report.projected_bounds_nm;
    let margin = minimum_nm as f64;
    let search = [x0 - margin, y0 - margin, x1 + margin, y1 + margin];
    let mut regions = Vec::new();
    let mut union_overflow = false;
    let mut remaining_visits = MAX_EDGE_MARGIN_VISITED_ISLANDS;
    for island in islands {
        if remaining_visits == 0 {
            budget.sample().map_err(Stop::message)?;
            return Ok(EdgeMargin::Incomplete { minimum_nm, reason: "Reference edge margin exceeded the island scan limit.".into() });
        }
        remaining_visits -= 1;
        match budget.scan(island.net == net) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(Stop::WorkLimit) => {
                return Ok(EdgeMargin::Incomplete { minimum_nm, reason: "Reference edge margin exceeded the island scan limit.".into() });
            }
            Err(error) => return Err(error.message()),
        }
        let envelope = match island.candidate(search) {
            Ok(Some(envelope)) => envelope,
            Ok(None) => continue,
            Err(error) => return Err(error.message()),
        };
        if encloses(envelope, search) {
            budget.sample().map_err(Stop::message)?;
            match island.region.covers_box(search) {
                Ok(true) => return Ok(EdgeMargin::Pass { minimum_nm }),
                Ok(false) => {}
                Err(error) => return Ok(geometry_edge_margin(minimum_nm, error)),
            }
        }
        if regions.len() < MAX_EDGE_MARGIN_ISLANDS {
            regions.push(island.region);
        } else {
            union_overflow = true;
        }
    }
    if union_overflow {
        return Ok(EdgeMargin::Incomplete { minimum_nm, reason: "Reference edge margin exceeded the local island union limit.".into() });
    }
    if regions.is_empty() {
        return Ok(EdgeMargin::Unavailable { minimum_nm, reason: "No reference copper boundary is available.".into() });
    }
    // Clip each candidate island to the local search window through the Boolean budget before
    // uniting so a large plane with far voids does not exceed the single-profile segment limit.
    let window = local_window_box(search);
    let mut clipped = Vec::with_capacity(regions.len());
    for region in regions {
        let piece = match &window {
            Some(window) => match local_window(region, window, &mut budget) {
                Ok(piece) => piece,
                Err(Stop::Canceled) => return Err(Stop::Canceled.message()),
                Err(Stop::WorkLimit) => {
                    return Ok(EdgeMargin::Incomplete { minimum_nm, reason: "Reference edge margin exceeded the Boolean work limit.".into() });
                }
                Err(Stop::SizeLimit(reason)) => return Ok(EdgeMargin::Incomplete { minimum_nm, reason }),
                Err(Stop::Unavailable(_)) => region.clone(),
            },
            None => region.clone(),
        };
        if !piece.is_empty() {
            clipped.push(piece);
        }
    }
    let copper = match unite_regions(clipped, &mut budget) {
        Ok(Some(material)) => material,
        Ok(None) => return Ok(EdgeMargin::Unavailable { minimum_nm, reason: "No reference copper boundary is available.".into() }),
        Err(error) => return edge_margin_stop(minimum_nm, error),
    };
    budget.sample().map_err(Stop::message)?;
    let start = [track.start.x_nm, track.start.y_nm];
    let end = [track.end.x_nm, track.end.y_nm];
    let witness = match copper.boundary_distance_to_segment_nm(start, end, MAX_EDGE_MARGIN_BOUNDARY_EDGES) {
        Ok(SegmentBoundaryDistance::Measured(witness)) => witness,
        Ok(SegmentBoundaryDistance::Empty) => {
            return Ok(EdgeMargin::Unavailable { minimum_nm, reason: "No reference copper boundary is available.".into() });
        }
        Ok(SegmentBoundaryDistance::ExceededEdgeLimit) => {
            return Ok(EdgeMargin::Incomplete { minimum_nm, reason: "Reference edge margin exceeded the boundary edge scan limit.".into() });
        }
        Err(error) => return Ok(geometry_edge_margin(minimum_nm, error)),
    };
    budget.sample().map_err(Stop::message)?;
    let radius_nm = track.width_nm as f64 / 2.;
    let Some(row_fields @ (measured_nm, centerline_offset_nm, centerline_point, boundary_point)) =
        below_minimum_fields(witness, radius_nm, minimum_nm)
    else {
        return Ok(EdgeMargin::Pass { minimum_nm });
    };
    let widened = match widened_track_capsule(track, minimum_nm) {
        Ok(region) => region,
        Err(reason) => return Ok(EdgeMargin::Unavailable { minimum_nm, reason }),
    };
    let deficit = match budget.boolean(&widened, &copper, Operation::Difference) {
        Ok(deficit) => deficit,
        Err(error) => return edge_margin_stop(minimum_nm, error),
    };
    let query = EdgeMarginSiteQuery { start, end, radius_nm, minimum_nm, witness, row_fields };
    if let Err(error) = append_edge_margin_findings(report, &budget, &deficit, &query, MAX_EDGE_MARGIN_BOUNDARY_EDGES) {
        return edge_margin_stop(minimum_nm, error);
    }
    Ok(EdgeMargin::BelowMinimum { minimum_nm, measured_nm, centerline_offset_nm, centerline_point, boundary_point })
}

struct EdgeMarginSiteQuery {
    start: [i64; 2],
    end: [i64; 2],
    radius_nm: f64,
    minimum_nm: i64,
    witness: SegmentBoundaryWitness,
    row_fields: (i64, i64, Point, Point),
}

/// Compare an exact segment-to-boundary witness against `minimum_nm` with `CONTACT_TOLERANCE_NM`,
/// rounding only for display and clamping sub-0.5 nm deficits strictly below `minimum_nm`.
fn below_minimum_fields(witness: SegmentBoundaryWitness, radius_nm: f64, minimum_nm: i64) -> Option<(i64, i64, Point, Point)> {
    let margin_nm = witness.distance_nm - radius_nm;
    if margin_nm + CONTACT_TOLERANCE_NM >= minimum_nm as f64 {
        return None;
    }
    let measured_nm = (margin_nm.max(0.).round() as i64).min(minimum_nm - 1);
    let centerline_offset_nm = witness.offset_nm.round() as i64;
    let centerline_point = Point { x_nm: witness.segment_point_nm[0].round() as i64, y_nm: witness.segment_point_nm[1].round() as i64 };
    let boundary_point = Point { x_nm: witness.boundary_point_nm[0].round() as i64, y_nm: witness.boundary_point_nm[1].round() as i64 };
    Some((measured_nm, centerline_offset_nm, centerline_point, boundary_point))
}

/// Emit per-region `InsufficientEdgeMargin` findings atomically: any midway cancellation,
/// edge-limit, or geometry failure rolls back partial findings and `evidence_truncated`.
fn append_edge_margin_findings(
    report: &mut Coverage,
    budget: &Budget<'_>,
    deficit: &Regions,
    query: &EdgeMarginSiteQuery,
    max_edges: usize,
) -> Checked<()> {
    let start_findings = report.findings.len();
    let start_truncated = report.evidence_truncated;
    let result = push_edge_margin_findings(report, budget, deficit, query, max_edges);
    if result.is_err() {
        report.findings.truncate(start_findings);
        report.evidence_truncated = start_truncated;
    }
    result
}

/// Measure each connected deficit island against the track centerline so every site reports its
/// own witness; fall back to the row's nearest witness box only if the difference collapsed
/// below kernel tolerance.
fn push_edge_margin_findings(
    report: &mut Coverage,
    budget: &Budget<'_>,
    deficit: &Regions,
    query: &EdgeMarginSiteQuery,
    max_edges: usize,
) -> Checked<()> {
    let free = MAX_FINDINGS - report.findings.len();
    let minimum_nm = query.minimum_nm;
    let radius_nm = query.radius_nm;
    let mut remaining_edges = max_edges;
    let mut emitted = 0usize;
    for island in deficit.islands() {
        budget.sample()?;
        if emitted >= free {
            report.evidence_truncated = true;
            break;
        }
        let site = match island.boundary_distance_to_segment_nm(query.start, query.end, remaining_edges) {
            Ok(SegmentBoundaryDistance::Measured(site)) => {
                remaining_edges = remaining_edges.saturating_sub(site.edges_scanned);
                site
            }
            Ok(SegmentBoundaryDistance::Empty) => {
                return Err(Stop::Unavailable("Reference edge-margin deficit region has no boundary.".into()));
            }
            Ok(SegmentBoundaryDistance::ExceededEdgeLimit) => {
                return Err(Stop::SizeLimit("Reference edge margin exceeded the boundary edge scan limit.".into()));
            }
            Err(error) => {
                let message = error.to_string();
                return Err(if error.is_size_limit() { Stop::SizeLimit(message) } else { Stop::Unavailable(message) });
            }
        };
        let Some((measured_nm, centerline_offset_nm, centerline_point, boundary_point)) = below_minimum_fields(site, radius_nm, minimum_nm) else {
            continue;
        };
        let bounds_nm = bounds(&island)?;
        let kind = FindingKind::InsufficientEdgeMargin { measured_nm, minimum_nm, centerline_offset_nm, centerline_point, boundary_point };
        report.findings.push(Finding { kind, bounds_nm });
        emitted += 1;
    }
    if emitted == 0 {
        if free > 0 {
            let (measured_nm, centerline_offset_nm, centerline_point, boundary_point) = query.row_fields;
            let [sx, sy] = query.witness.segment_point_nm;
            let [bx, by] = query.witness.boundary_point_nm;
            let bounds_nm = [(sx - radius_nm).min(bx), (sy - radius_nm).min(by), (sx + radius_nm).max(bx), (sy + radius_nm).max(by)];
            let kind = FindingKind::InsufficientEdgeMargin { measured_nm, minimum_nm, centerline_offset_nm, centerline_point, boundary_point };
            report.findings.push(Finding { kind, bounds_nm });
        } else {
            report.evidence_truncated = true;
        }
    }
    Ok(())
}

/// Convert a stage stop during edge-margin work into a row cancellation error or a local
/// `EdgeMargin` status so the proved coverage state stays intact.
fn edge_margin_stop(minimum_nm: i64, error: Stop) -> Result<EdgeMargin, String> {
    match error {
        Stop::Canceled => Err(error.message()),
        Stop::WorkLimit => Ok(EdgeMargin::Incomplete { minimum_nm, reason: "Reference edge margin exceeded the Boolean work limit.".into() }),
        Stop::SizeLimit(reason) => Ok(EdgeMargin::Incomplete { minimum_nm, reason }),
        Stop::Unavailable(reason) => Ok(EdgeMargin::Unavailable { minimum_nm, reason }),
    }
}

/// Map a planar geometry error to `Incomplete` when it stems from a size limit, otherwise `Unavailable`.
fn geometry_edge_margin(minimum_nm: i64, error: GeometryError) -> EdgeMargin {
    if error.is_size_limit() {
        EdgeMargin::Incomplete { minimum_nm, reason: error.to_string() }
    } else {
        EdgeMargin::Unavailable { minimum_nm, reason: error.to_string() }
    }
}

/// Build the exact straight-track capsule widened by `minimum_nm` for edge-margin deficit regions.
fn widened_track_capsule(track: &Track, minimum_nm: i64) -> Result<Regions, String> {
    let contour = Contour::segment(track.start, track.end, track.width_nm).map_err(|e| e.to_string())?;
    super::region(&contour, minimum_nm).map_err(|error| format!("Could not widen the straight track capsule: {error}"))
}

/// Unite clipped same-net islands in balanced rounds through the stage's Boolean budget so
/// every combine samples cancellation and charges work.
fn unite_regions(mut parts: Vec<Regions>, budget: &mut Budget<'_>) -> Checked<Option<Regions>> {
    budget.sample()?;
    while parts.len() > 1 {
        let mut next = Vec::with_capacity(parts.len().div_ceil(2));
        let mut iter = parts.into_iter();
        while let Some(a) = iter.next() {
            match iter.next() {
                Some(b) => next.push(budget.boolean(&a, &b, Operation::Union)?),
                None => next.push(a),
            }
        }
        parts = next;
    }
    Ok(parts.pop())
}

/// Build the local search-window rectangle one nanometre outside `search`, or `None` if it
/// falls outside the kernel coordinate range.
fn local_window_box(search: [f64; 4]) -> Option<Regions> {
    let [x0, y0, x1, y1] = search;
    let [x0, y0, x1, y1] = [x0.floor() - 1., y0.floor() - 1., x1.ceil() + 1., y1.ceil() + 1.].map(|value| value as i64);
    Regions::polygon(&[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]).ok()
}

/// Clip expected copper to the search window so the boundary scan sees only nearby contours,
/// not every void of a whole plane. Each side of the window lies at least the requested margin
/// (plus one nanometre) from the track capsule, so a cut side can only measure as a pass and
/// every below-minimum witness is a real outer or void boundary. A window outside the kernel
/// range or a refused Boolean keeps the unclipped copper, which gives the same distance or
/// reports `Incomplete`.
fn local_window(copper: &Regions, window: &Regions, budget: &mut Budget<'_>) -> Checked<Regions> {
    budget.boolean(copper, window, Operation::Intersection)
}

/// Only advisory exhaustion preserves the proved verdict; cancellation and checked failures
/// invalidate the report rather than disguising bad geometry or provenance as omitted detail.
fn advisory_truncated(result: Checked<()>) -> Result<bool, String> {
    match result {
        Ok(()) => Ok(false),
        Err(Stop::WorkLimit) => Ok(true),
        Err(error) => Err(error.message()),
    }
}

/// Retain one navigable envelope per connected piece, never more than the response budget.
fn append_findings(report: &mut Coverage, budget: &Budget<'_>, kind: FindingKind, material: &Regions) -> Checked<()> {
    let free = MAX_FINDINGS - report.findings.len();
    report.evidence_truncated |= material.region_count() > free;
    for island in material.islands().take(free) {
        budget.sample()?;
        report.findings.push(Finding { kind: kind.clone(), bounds_nm: bounds(&island)? });
    }
    Ok(())
}

#[cfg(test)]
mod tests;
