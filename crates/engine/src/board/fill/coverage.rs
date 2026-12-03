//! Geometric support under one straight trace, from the retained zone fill on a selected layer.
//! This does not inspect bare pads/tracks/vias on that layer or predict electrical return quality.

use super::{Fill, IslandComponent, clip, cuts};
use crate::board::{geometry::Contour, track::Track};
use pcbcraft_geometry::planar::{Operation, Regions};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicBool, Ordering},
};
use uuid::Uuid;

// The scan, number of indivisible checked kernel calls and response each have a separate bound.
const MAX_SCANNED_ISLANDS: usize = 4_096;
const MAX_BOOLEANS: usize = 96;
const MAX_FINDINGS: usize = 64;
const MAX_COMPONENTS: usize = 32;

/// The retained material and projected shape used to calculate this evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    /// Analytic full-width straight track with round end caps against current zone-fill only.
    ProjectedTrackCapsuleZoneFill,
    /// The same projection on a layer with no authored zones; no fill generation is needed.
    ProjectedTrackCapsuleNoAuthoredZones,
}

/// Whether the complete projected track is supported by matching-net zone fill.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// No deficit in the checked analytic difference. This does not require one connected group.
    Covered,
    /// The difference contains positive-area material without the required zone fill.
    Uncovered,
    /// The analytic work limit was reached; the geometry and component results are unknown.
    Incomplete,
}

/// Why a portion of the projection lacks matching reference fill.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FindingKind {
    /// Part of the complete deficit, which can include other-net fill as well as voids.
    MissingExpected,
    /// Other-net fill in the deficit, identified by the actual net and authored zone IDs.
    WrongNet { net: Uuid, zone: Uuid },
    /// Deficit with no retained zone-fill material. Other conductors are not evaluated here.
    NoZoneFill,
}

/// One connected piece of the relevant analytic difference or intersection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    #[serde(flatten)]
    pub kind: FindingKind,
    /// A conservative board-coordinate envelope, not an exact contour or a centerline length.
    pub bounds_nm: [f64; 4],
}

/// One distinct fill-graph component intersecting the projection in matching-net zone material.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MatchingComponent {
    pub component: IslandComponent,
    /// The zone of one representative overlap, not a list of every contributing zone.
    pub zone: Uuid,
    /// Conservative bounds of the representative overlap in board nanometres.
    pub bounds_nm: [f64; 4],
}

/// Evidence for one checked track/layer/net tuple on one caller-validated fill source.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Coverage {
    pub method: Method,
    pub state: State,
    pub projected_bounds_nm: [f64; 4],
    pub findings: Vec<Finding>,
    pub matching: Vec<MatchingComponent>,
    /// Presentation limits omitted witnesses or components from a completed geometric verdict.
    pub evidence_truncated: bool,
}

/// Inspect the full straight-track capsule on a known reference layer. The caller must supply
/// the authored track, layer and persistent net from the same current source as `fill`, not a
/// stale or unfilled board. A checked kernel refusal is an error, never empty (or full) coverage.
/// Cancellation is sampled between kernel operations and returns no partial classification.
/// Work limits produce `Incomplete`; observation limits only set `evidence_truncated`.
pub fn analyze_cancellable(
    fill: &Fill,
    track: &Track,
    reference_layer: Uuid,
    expected_net: Uuid,
    canceled: Option<&AtomicBool>,
) -> Result<Coverage, String> {
    let mut budget = Budget { remaining_islands: MAX_SCANNED_ISLANDS, remaining_booleans: MAX_BOOLEANS, canceled };
    let (projected, mut report) = project(track, &budget, Method::ProjectedTrackCapsuleZoneFill)?;
    match evaluate(fill, reference_layer, expected_net, &projected, &mut budget, &mut report) {
        Ok(()) => Ok(report),
        Err(Stop::WorkLimit) => {
            budget.sample().map_err(Stop::message)?;
            // No partition or component list was proved complete. Do not return interim evidence
            // as a substitute for a completed coverage result.
            report.state = State::Incomplete;
            report.findings.clear();
            report.matching.clear();
            report.evidence_truncated = false;
            Ok(report)
        }
        Err(error) => Err(error.message()),
    }
}

/// Classify the full projection as lacking zone fill. Only call this after the addressed
/// snapshot proves there are no authored zones on the selected layer, not after a failed pour.
pub(crate) fn analyze_no_authored_zones(track: &Track, canceled: &AtomicBool) -> Result<Coverage, String> {
    let budget = Budget { remaining_islands: 0, remaining_booleans: 0, canceled: Some(canceled) };
    let (projected, mut report) = project(track, &budget, Method::ProjectedTrackCapsuleNoAuthoredZones)?;
    for kind in [FindingKind::MissingExpected, FindingKind::NoZoneFill] {
        append_findings(&mut report, &budget, kind, &projected).map_err(Stop::message)?;
    }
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
        Coverage { method, state: State::Incomplete, projected_bounds_nm, findings: Vec::new(), matching: Vec::new(), evidence_truncated: false },
    ))
}

enum Stop {
    WorkLimit,
    Unavailable(String),
}

type Checked<T> = Result<T, Stop>;

impl Stop {
    /// Keep geometry failures and cancellation separate from the report's bounded-work state.
    fn message(self) -> String {
        match self {
            Self::Unavailable(message) => message,
            Self::WorkLimit => "Reference zone coverage exceeded its work bound.".into(),
        }
    }
}

struct Budget<'a> {
    remaining_islands: usize,
    remaining_booleans: usize,
    canceled: Option<&'a AtomicBool>,
}

impl Budget<'_> {
    /// Sample even during the candidate scan; a skipped candidate still counts as work.
    fn scan(&mut self) -> Checked<()> {
        self.sample()?;
        self.remaining_islands = self.remaining_islands.checked_sub(1).ok_or(Stop::WorkLimit)?;
        Ok(())
    }

    /// Check cancellation independently of whether any candidate or exact operation was needed.
    fn sample(&self) -> Checked<()> {
        if self.canceled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Err(Stop::Unavailable("Reference zone coverage canceled.".into()));
        }
        Ok(())
    }

    /// Run a checked analytic Boolean; neither empty geometry nor resource exhaustion swallows a kernel refusal.
    fn boolean(&mut self, a: &Regions, b: &Regions, op: Operation) -> Checked<Regions> {
        self.sample()?;
        self.remaining_booleans = self.remaining_booleans.checked_sub(1).ok_or(Stop::WorkLimit)?;
        clip(a, b, op).map_err(|error| Stop::Unavailable(format!("Reference zone coverage {op:?}: {error}")))
    }
}

/// An empty material result is valid for a Boolean, but never for a region expected to exist.
fn bounds(region: &Regions) -> Checked<[f64; 4]> {
    region.bounds_nm().ok_or_else(|| Stop::Unavailable("Reference coverage material has no bounds.".into()))
}

/// Subtract all expected material, then classify the same deficit against all foreign zones.
/// Matching components are measured on the original projection, not just the remaining deficit.
fn evaluate(fill: &Fill, layer: Uuid, net: Uuid, projected: &Regions, budget: &mut Budget<'_>, report: &mut Coverage) -> Checked<()> {
    let mut foreign = Vec::new();
    let mut missing = projected.clone();
    let mut components = BTreeSet::new();
    for (zone_index, zone) in fill.zones.iter().enumerate().filter(|(_, zone)| zone.layer == layer) {
        for (island_index, island) in zone.islands.iter().enumerate() {
            budget.scan()?;
            let envelope = bounds(&island.region)?;
            if !cuts::near(report.projected_bounds_nm, envelope, cuts::BOUND_RESERVE_NM) {
                continue;
            }
            if zone.net != net {
                foreign.push((zone, island, envelope));
                continue;
            }
            let overlap = budget.boolean(projected, &island.region, Operation::Intersection)?;
            if overlap.is_empty() {
                continue;
            }
            let component = fill
                .island_component(zone_index, island_index)
                .ok_or_else(|| Stop::Unavailable("Reference fill island has no completed graph component.".into()))?;
            if components.insert(component) {
                if report.matching.len() < MAX_COMPONENTS {
                    report.matching.push(MatchingComponent { zone: zone.id, component, bounds_nm: bounds(&overlap)? });
                } else {
                    report.evidence_truncated = true;
                }
            }
            if !missing.is_empty() {
                missing = budget.boolean(&missing, &island.region, Operation::Difference)?;
            }
        }
    }
    budget.sample()?;
    if missing.is_empty() {
        report.state = State::Covered;
        return Ok(());
    }

    append_findings(report, budget, FindingKind::MissingExpected, &missing)?;
    let missing_bounds = bounds(&missing)?;
    let mut voids = missing.clone();
    for (zone, island, envelope) in foreign {
        if !cuts::near(missing_bounds, envelope, cuts::BOUND_RESERVE_NM) {
            continue;
        }
        let overlap = budget.boolean(&missing, &island.region, Operation::Intersection)?;
        if !overlap.is_empty() {
            append_findings(report, budget, FindingKind::WrongNet { zone: zone.id, net: zone.net }, &overlap)?;
            if !voids.is_empty() {
                voids = budget.boolean(&voids, &island.region, Operation::Difference)?;
            }
        }
    }
    append_findings(report, budget, FindingKind::NoZoneFill, &voids)?;
    budget.sample()?;
    report.state = State::Uncovered;
    Ok(())
}

/// Retain one navigable envelope per connected piece, never more than the response budget.
fn append_findings(report: &mut Coverage, budget: &Budget<'_>, kind: FindingKind, material: &Regions) -> Checked<()> {
    let free = MAX_FINDINGS - report.findings.len();
    report.evidence_truncated |= material.region_count() > free;
    for island in material.islands().take(free) {
        budget.sample()?;
        report.findings.push(Finding { kind, bounds_nm: bounds(&island)? });
    }
    Ok(())
}

#[cfg(test)]
mod tests;
