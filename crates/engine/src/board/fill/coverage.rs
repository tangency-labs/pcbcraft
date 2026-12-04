//! Geometric support under one straight trace, with distinct zone-only and finished-material inputs.
//! Neither method predicts electrical return quality.

use super::{Fill, Island, IslandComponent, ZoneFill, clip, cuts};
use crate::board::{geometry::Contour, track::Track};
use pcbcraft_geometry::planar::{Operation, Regions};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use uuid::Uuid;

pub(in crate::board) mod finished;

// Each stage has its own scan and indivisible Boolean limits; the report is separately bounded.
const MAX_SCANNED_ISLANDS: usize = 4_096;
const MAX_PROOF_BOOLEANS: usize = 96;
const MAX_EVIDENCE_BOOLEANS: usize = 32;
pub(in crate::board) const MAX_FINDINGS: usize = 64;
pub(in crate::board) const MAX_COMPONENTS: usize = 32;

/// The retained material and projected shape used to calculate this evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    /// Analytic full-width straight track with round end caps against current zone-fill only.
    ProjectedTrackCapsuleZoneFill,
    /// The same projection on a layer with no authored zones; no fill generation is needed.
    ProjectedTrackCapsuleNoAuthoredZones,
    /// The same projection against accepted ordinary copper plus retained fill, clipped to stock and bores.
    ProjectedTrackCapsuleFinishedMaterial,
}

/// Whether the complete projected track is supported by the selected matching-net material.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// No deficit in the checked analytic difference. This does not require one connected group.
    Covered,
    /// The difference contains positive-area material without the required material.
    Uncovered,
    /// The work limit prevented evaluating the entire projection. Native finished-material
    /// rows may still carry independently proved stock or drill findings, never residual guesses.
    Incomplete,
}

/// Why a portion of the projection lacks proven matching material.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FindingKind {
    /// Part of the complete deficit, which can include other-net fill as well as voids.
    MissingExpected,
    /// Other-net fill in the deficit, identified by the actual net and authored zone IDs.
    WrongNet { net: Uuid, zone: Uuid },
    /// Deficit with no retained zone-fill material. Other conductors are not evaluated here.
    NoZoneFill,
    /// Projected signal beyond modeled stock or over a board-profile cutout.
    OutsideStock,
    /// Projected signal over a physical opening; ownership does not affect the subtraction.
    DrillOpening { object: String },
    /// In-stock residual overlaps a proven foreign-net ordinary conductor.
    WrongNetCopper { net: Uuid, object: String },
    /// In-stock residual overlaps copper without a proven accepted UUID; not a wrong-net verdict.
    UnresolvedCopper { object: String },
}

/// One connected piece of the relevant analytic difference or intersection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    #[serde(flatten)]
    pub kind: FindingKind,
    /// A conservative board-coordinate envelope, not an exact contour or a centerline length.
    pub bounds_nm: [f64; 4],
    /// Analytic witness area, only supplied for finished-material findings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area_nm2: Option<f64>,
}

/// One distinct fill-graph component intersecting the projection in matching-net zone material.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchingComponent {
    pub component: IslandComponent,
    /// The zone of one representative overlap, not a list of every contributing zone.
    pub zone: Uuid,
    /// Conservative bounds of the representative overlap in board nanometres.
    pub bounds_nm: [f64; 4],
}

/// Whether finished-material analysis depended on a captured pour for this layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FillBasis {
    NotRequiredNoAuthoredZones,
    Ready,
}

/// Intent basis for ordinary copper ownership, independent of zone UUIDs and drill subtraction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetBasis {
    AcceptedBoard,
    LegacyLiveSchematic,
}

/// Evidence for one checked track/layer/net tuple on one caller-validated source.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coverage {
    pub method: Method,
    pub state: State,
    pub projected_bounds_nm: [f64; 4],
    pub findings: Vec<Finding>,
    pub matching: Vec<MatchingComponent>,
    /// Advisory work or presentation limits omitted witnesses or components; the state describes proof completion.
    pub evidence_truncated: bool,
    /// Present only for finished-material evidence; zone-only serialization is unchanged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fill_basis: Option<FillBasis>,
    /// Present only for finished-material evidence; never implies physically proved connectivity.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_basis: Option<NetBasis>,
}

/// Inspect the full straight-track capsule on a known reference layer. The caller must supply
/// the authored track, layer and persistent net from the same current source as `fill`, not a
/// stale or unfilled board. A checked kernel refusal is an error, never empty (or full) coverage.
/// Cancellation is sampled between kernel operations and returns no partial classification.
/// Only the expected-net subtraction can produce `Incomplete`. Advisory work limits set
/// `evidence_truncated` instead; an encountered geometry or provenance error remains unavailable.
pub fn analyze_cancellable(
    fill: &Fill,
    track: &Track,
    reference_layer: Uuid,
    expected_net: Uuid,
    canceled: Option<&AtomicBool>,
) -> Result<Coverage, String> {
    let islands = on_layer(fill, reference_layer).flat_map(|(zone_index, zone)| {
        zone.islands.iter().enumerate().map(move |(index, island)| ZoneIsland::from_fill(fill, zone_index, zone, index, island))
    });
    analyze_islands(islands, track, expected_net, canceled)
}

/// A single record in the selected layer's retained-island order. Unavailable graph membership
/// is only a refusal if the proof actually needs it, just like the original fill reader.
#[derive(Clone, Copy)]
pub(in crate::board) struct ZoneIsland<'a> {
    pub zone: Uuid,
    pub net: Uuid,
    pub component: Option<IslandComponent>,
    pub material: IslandMaterial<'a>,
}

/// Worker transport can preserve a far island's logical position without its analytic profile.
#[derive(Clone, Copy)]
pub(in crate::board) enum IslandMaterial<'a> {
    Profile(&'a Regions),
    OutsideProjection([f64; 4]),
}

impl<'a> IslandMaterial<'a> {
    /// Host preflight uses a conservative reference envelope. Proof passes still check their
    /// actual analytic envelopes; if a lightweight record ever becomes relevant, refuse.
    pub(in crate::board) fn near(a: [f64; 4], b: [f64; 4]) -> bool {
        cuts::near(a, b, cuts::BOUND_RESERVE_NM)
    }

    /// Charge scan units at the caller before pruning either representation.
    fn candidate(self, search: [f64; 4]) -> Checked<Option<(&'a Regions, [f64; 4])>> {
        match self {
            Self::Profile(region) => {
                let envelope = bounds(region)?;
                Ok(Self::near(envelope, search).then_some((region, envelope)))
            }
            Self::OutsideProjection(envelope) if !Self::near(envelope, search) => Ok(None),
            Self::OutsideProjection(_) => Err(Stop::Unavailable("A reference island omitted in transit is within the checked envelope.".into())),
        }
    }
}

impl<'a> ZoneIsland<'a> {
    /// Preserve original whole-fill graph indices; nothing is renumbered by selected layer.
    pub fn from_fill(fill: &Fill, zone_index: usize, zone: &ZoneFill, index: usize, island: &'a Island) -> Self {
        Self { zone: zone.id, net: zone.net, component: fill.island_component(zone_index, index), material: IslandMaterial::Profile(&island.region) }
    }

    /// A missing graph entry is inconsistent fill, not an unconnected island.
    fn required_component(self) -> Checked<IslandComponent> {
        self.component.ok_or_else(|| Stop::Unavailable("Reference fill island has no completed graph component.".into()))
    }
}

/// Use the same proof and advisory passes for native fill and checked isolated-worker input.
/// The restartable iterator must retain order, including off-envelope islands that spend scan units.
pub(in crate::board) fn analyze_islands<'a>(
    islands: impl Iterator<Item = ZoneIsland<'a>> + Clone,
    track: &Track,
    expected_net: Uuid,
    canceled: Option<&AtomicBool>,
) -> Result<Coverage, String> {
    let mut budget = Budget::new(MAX_PROOF_BOOLEANS, canceled);
    let (projected, mut report) = project(track, &budget, Method::ProjectedTrackCapsuleZoneFill)?;
    let (missing, witnesses) = match prove(islands.clone(), expected_net, &projected, report.projected_bounds_nm, &mut budget) {
        Ok(proof) => proof,
        Err(Stop::WorkLimit) => {
            budget.sample().map_err(Stop::message)?;
            return Ok(report);
        }
        Err(error) => return Err(error.message()),
    };
    report.state = if missing.is_empty() { State::Covered } else { State::Uncovered };
    append_findings(&mut report, &budget, FindingKind::MissingExpected, &missing).map_err(Stop::message)?;
    let matching = matching_evidence(islands.clone(), expected_net, &projected, witnesses, &mut report, canceled);
    report.evidence_truncated |= advisory_truncated(matching)?;
    if !missing.is_empty() && report.findings.len() < MAX_FINDINGS {
        let attribution = deficit_evidence(islands, expected_net, &missing, &mut report, canceled);
        report.evidence_truncated |= advisory_truncated(attribution)?;
    } else if !missing.is_empty() {
        report.evidence_truncated = true;
    }
    budget.sample().map_err(Stop::message)?;
    Ok(report)
}

/// Classify the full projection as lacking zone fill. Only call this after the addressed
/// snapshot proves there are no authored zones on the selected layer, not after a failed pour.
pub(crate) fn analyze_no_authored_zones(track: &Track, canceled: &AtomicBool) -> Result<Coverage, String> {
    let budget = Budget::new(0, Some(canceled));
    let (projected, mut report) = project(track, &budget, Method::ProjectedTrackCapsuleNoAuthoredZones)?;
    for kind in [FindingKind::MissingExpected, FindingKind::NoZoneFill] {
        append_findings(&mut report, &budget, kind, &projected).map_err(Stop::message)?;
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
            fill_basis: None,
            net_basis: None,
        },
    ))
}

enum Stop {
    WorkLimit,
    UnsupportedCircularContour,
    Unavailable(String),
}

type Checked<T> = Result<T, Stop>;

impl Stop {
    /// Keep geometry failures and cancellation separate from the report's bounded-work state.
    fn message(self) -> String {
        match self {
            Self::Unavailable(message) => message,
            Self::UnsupportedCircularContour => "Finished-material coverage does not resolve circular routed copper in this projection.".into(),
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

    /// Sample even during the candidate scan; a skipped candidate still counts as work.
    fn scan(&mut self) -> Checked<()> {
        self.sample()?;
        self.remaining_candidates = self.remaining_candidates.checked_sub(1).ok_or(Stop::WorkLimit)?;
        Ok(())
    }

    /// Check cancellation independently of whether any candidate or exact operation was needed.
    fn sample(&self) -> Checked<()> {
        if self.canceled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Err(Stop::Unavailable("Reference copper coverage canceled.".into()));
        }
        Ok(())
    }

    /// Run the same profile-basis zone Boolean on native and in the Web worker.
    fn zone_boolean(&mut self, a: &Regions, b: &Regions, op: Operation) -> Checked<Regions> {
        self.spend_boolean()?;
        a.boolean_from_profiles(b, op).map_err(|error| Stop::Unavailable(format!("Reference copper coverage {op:?}: {error}")))
    }

    /// Run a checked analytic Boolean; neither empty geometry nor resource exhaustion swallows a kernel refusal.
    fn boolean(&mut self, a: &Regions, b: &Regions, op: Operation) -> Checked<Regions> {
        self.spend_boolean()?;
        clip(a, b, op).map_err(|error| Stop::Unavailable(format!("Reference copper coverage {op:?}: {error}")))
    }

    /// Charge one operation independent of the material source, without inventing an empty result.
    fn spend_boolean(&mut self) -> Checked<()> {
        self.sample()?;
        self.remaining_booleans = self.remaining_booleans.checked_sub(1).ok_or(Stop::WorkLimit)?;
        Ok(())
    }
}

/// An empty material result is valid for a Boolean, but never for a region expected to exist.
fn bounds(region: &Regions) -> Checked<[f64; 4]> {
    region.bounds_nm().ok_or_else(|| Stop::Unavailable("Reference coverage material has no bounds.".into()))
}

/// Bounds only prioritize a possible one-island proof; they never certify coverage.
fn encloses(outer: [f64; 4], inner: [f64; 4]) -> bool {
    outer[0] <= inner[0] && outer[1] <= inner[1] && outer[2] >= inner[2] && outer[3] >= inner[3]
}

/// Visit only the selected layer, retaining original fill indexes and order.
fn on_layer(fill: &Fill, layer: Uuid) -> impl Iterator<Item = (usize, &ZoneFill)> + Clone {
    fill.zones.iter().enumerate().filter(move |(_, zone)| zone.layer == layer)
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
        if island.net != net {
            budget.sample()?;
            continue;
        }
        budget.scan()?;
        let Some((region, envelope)) = island.material.candidate(missing_bounds)? else { continue };
        if !encloses(envelope, projected_bounds) {
            deferred.push((region, envelope));
            continue;
        }
        let next = budget.zone_boolean(&missing, region, Operation::Difference)?;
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
        if IslandMaterial::near(envelope, missing_bounds) {
            missing = budget.zone_boolean(&missing, region, Operation::Difference)?;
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
        if island.net != net {
            budget.sample()?;
            continue;
        }
        budget.scan()?;
        let Some((region, _)) = island.material.candidate(report.projected_bounds_nm)? else { continue };
        let component = island.required_component()?;
        if report.matching.iter().any(|group| group.component == component) {
            continue;
        }
        let overlap = budget.zone_boolean(projected, region, Operation::Intersection)?;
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
        if island.net == net {
            budget.sample()?;
            continue;
        }
        budget.scan()?;
        let Some((region, _)) = island.material.candidate(missing_bounds)? else { continue };
        if report.findings.len() == MAX_FINDINGS {
            return Err(Stop::WorkLimit);
        }
        let overlap = budget.zone_boolean(missing, region, Operation::Intersection)?;
        if !overlap.is_empty() {
            append_findings(report, &budget, FindingKind::WrongNet { zone: island.zone, net: island.net }, &overlap)?;
            if !voids.is_empty() {
                voids = budget.zone_boolean(&voids, region, Operation::Difference)?;
            }
        }
    }
    append_findings(report, &budget, FindingKind::NoZoneFill, &voids)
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
        let area_nm2 = report
            .fill_basis
            .map(|_| island.area().map(|area| area.value_nm2))
            .transpose()
            .map_err(|error| Stop::Unavailable(format!("Reference copper witness area: {error}")))?;
        report.findings.push(Finding { kind: kind.clone(), bounds_nm: bounds(&island)?, area_nm2 });
    }
    Ok(())
}

#[cfg(test)]
mod tests;
