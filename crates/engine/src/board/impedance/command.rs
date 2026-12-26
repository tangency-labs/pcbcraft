//! `pcb.estimate_impedance`: resolve one outer-layer trace's cross-section from the board's
//! stackup and the request, run the pure [`super::microstrip`] estimate, and report every input's
//! source with the method, its scope and an optional band decision.
//!
//! The adapter only reads the project snapshot; it never edits the board or its history.

use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    BandDecision, ImpedanceInterval, MASK_RULE, REPORT_VERSION, compare_to_band,
    microstrip::{self, Cover, Estimate, SCOPE, Section, Tolerances},
};
use crate::{
    CommandError, Project, Session,
    board::{
        arc::{ArcTrack, geometry::ArcGeometry},
        geometry::segment_distance,
        materials::{Construction, MaterialRef},
        setup::{BoardSetup, LayerPurpose, Side, Stratum},
        track::Track,
        view::{BoardTarget, BoardView},
    },
};

/// Estimate the characteristic impedance of one outer-layer trace.
pub const ESTIMATE_IMPEDANCE: &str = "pcb.estimate_impedance";

/// Largest accepted length, matching the stackup's 100 mm limit.
const MAX_LENGTH_NM: i64 = 100_000_000;
/// Largest accepted Dk in millionths (Dk 1000), matching stackup material reports.
const MAX_DK_MILLIONTHS: u32 = 1_000_000_000;
/// Largest accepted band edge, in milliohms (10 kΩ).
const MAX_MILLIOHM: u64 = 10_000_000;
/// Largest accepted relative model error, in millionths (50%).
const MAX_ERROR_BOUND_MILLIONTHS: u32 = 500_000;

/// Request overrides of the stackup's cross-section values; each is exact and carries no
/// tolerance. An omitted field uses the stackup value; an explicit null is refused.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SectionOverrides {
    #[serde(default, deserialize_with = "crate::board::setup::present")]
    height_nm: Option<i64>,
    #[serde(default, deserialize_with = "crate::board::setup::present")]
    dk_millionths: Option<u32>,
    #[serde(default, deserialize_with = "crate::board::setup::present")]
    copper_thickness_nm: Option<i64>,
}

/// An explicit cover: a planar layer `thickness_nm` above the copper top.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CoverRequest {
    thickness_nm: i64,
    dk_millionths: u32,
}

/// A requested closed impedance band in whole milliohms.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TargetBand {
    min_milliohm: u64,
    max_milliohm: u64,
}

/// Whether a length lies in the accepted 1 nm to 100 mm range.
fn valid_length(value: i64) -> bool {
    (1..=MAX_LENGTH_NM).contains(&value)
}

/// Whether a Dk lies above 1 and at most 1000, in millionths.
fn valid_dk(value: u32) -> bool {
    value > 1_000_000 && value <= MAX_DK_MILLIONTHS
}

/// Deserialize a named-field request object. Serde's derived structs also accept a positional
/// array, which the published contract does not allow, so anything but a JSON object is `None`.
fn named_object<T: DeserializeOwned>(value: &Value) -> Option<T> {
    if !value.is_object() {
        return None;
    }
    serde_json::from_value(value.clone()).ok()
}

/// Parse `section`: at least one known override, each in range.
fn parse_section(value: &Value) -> Result<SectionOverrides, &'static str> {
    const MESSAGE: &str = "must override height_nm, dk_millionths or copper_thickness_nm with lengths from 1 nm to 100 mm and Dk above 1";
    let overrides: SectionOverrides = named_object(value).ok_or(MESSAGE)?;
    let any = overrides.height_nm.is_some() || overrides.dk_millionths.is_some() || overrides.copper_thickness_nm.is_some();
    let lengths = [overrides.height_nm, overrides.copper_thickness_nm].into_iter().flatten().all(valid_length);
    (any && lengths && overrides.dk_millionths.is_none_or(valid_dk)).then_some(overrides).ok_or(MESSAGE)
}

/// Parse `cover`: the string `none`, or a complete in-range planar cover.
pub(super) fn parse_cover(value: &Value) -> Result<Option<CoverRequest>, &'static str> {
    const MESSAGE: &str = "must be \"none\" or {thickness_nm, dk_millionths} with a length from 1 nm to 100 mm and Dk above 1";
    if value == "none" {
        return Ok(None);
    }
    let cover: CoverRequest = named_object(value).ok_or(MESSAGE)?;
    (valid_length(cover.thickness_nm) && valid_dk(cover.dk_millionths)).then_some(Some(cover)).ok_or(MESSAGE)
}

/// Parse `target`: positive ordered whole-milliohm edges up to 10 kΩ.
fn parse_target(value: &Value) -> Result<ImpedanceInterval, &'static str> {
    const MESSAGE: &str = "must be {min_milliohm, max_milliohm} with 1 <= min <= max <= 10,000,000";
    let band: TargetBand = named_object(value).ok_or(MESSAGE)?;
    if band.min_milliohm == 0 || band.max_milliohm > MAX_MILLIOHM {
        return Err(MESSAGE);
    }
    ImpedanceInterval::new(band.min_milliohm as f64 / 1e3, band.max_milliohm as f64 / 1e3).ok_or(MESSAGE)
}

/// Parse `error_bound_millionths`: a whole relative bound from 1 to 500,000.
fn parse_error_bound(value: &Value) -> Result<u32, &'static str> {
    value
        .as_u64()
        .filter(|bound| (1..=u64::from(MAX_ERROR_BOUND_MILLIONTHS)).contains(bound))
        .map(|bound| bound as u32)
        .ok_or("must be a whole number of millionths from 1 to 500000")
}

/// Raw-value check for the `section` parameter before dispatch.
pub(crate) fn validate_section(value: &Value) -> Result<(), &'static str> {
    parse_section(value).map(|_| ())
}

/// Raw-value check for the `cover` parameter before dispatch.
pub(crate) fn validate_cover(value: &Value) -> Result<(), &'static str> {
    parse_cover(value).map(|_| ())
}

/// Raw-value check for the `target` parameter before dispatch.
pub(crate) fn validate_target(value: &Value) -> Result<(), &'static str> {
    parse_target(value).map(|_| ())
}

/// Raw-value check for the `error_bound_millionths` parameter before dispatch.
pub(crate) fn validate_error_bound(value: &Value) -> Result<(), &'static str> {
    parse_error_bound(value).map(|_| ())
}

/// Published schema of the `section` overrides.
pub(crate) fn section_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"minProperties":1,"properties":{
        "height_nm":{"type":"integer","minimum":1,"maximum":MAX_LENGTH_NM},
        "dk_millionths":{"type":"integer","exclusiveMinimum":1_000_000,"maximum":MAX_DK_MILLIONTHS},
        "copper_thickness_nm":{"type":"integer","minimum":1,"maximum":MAX_LENGTH_NM}
    }})
}

/// Published schema of the `cover` choice.
pub(crate) fn cover_schema() -> Value {
    json!({"oneOf":[
        {"type":"string","const":"none"},
        {"type":"object","additionalProperties":false,"required":["thickness_nm","dk_millionths"],"properties":{
            "thickness_nm":{"type":"integer","minimum":1,"maximum":MAX_LENGTH_NM},
            "dk_millionths":{"type":"integer","exclusiveMinimum":1_000_000,"maximum":MAX_DK_MILLIONTHS}
        }}
    ]})
}

/// Published schema of the `target` band.
pub(crate) fn target_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["min_milliohm","max_milliohm"],"properties":{
        "min_milliohm":{"type":"integer","minimum":1,"maximum":MAX_MILLIOHM},
        "max_milliohm":{"type":"integer","minimum":1,"maximum":MAX_MILLIOHM}
    }})
}

/// Published schema of the `error_bound_millionths` value.
pub(crate) fn error_bound_schema() -> Value {
    json!({"type":"integer","minimum":1,"maximum":MAX_ERROR_BOUND_MILLIONTHS})
}

/// The physical neighbours of one outer copper layer.
struct Outer<'a> {
    side: Side,
    copper: Uuid,
    dielectric: &'a Stratum,
}

/// The outer copper layer and its adjacent dielectric on `side`. The setup validates that the
/// strata alternate and start and end with copper, so both exist.
fn outer(setup: &BoardSetup, side: Side) -> Result<Outer<'_>, CommandError> {
    let strata = &setup.stackup().strata;
    let (copper, dielectric) = match side {
        Side::Front => (strata.first(), strata.get(1)),
        Side::Back => (strata.last(), strata.len().checked_sub(2).and_then(|index| strata.get(index))),
    };
    match (copper, dielectric) {
        (Some(Stratum::Copper { layer, .. }), Some(dielectric @ Stratum::Dielectric { .. })) => Ok(Outer { side, copper: *layer, dielectric }),
        _ => Err(CommandError::Unavailable("The stackup has no outer copper and dielectric pair.".into())),
    }
}

/// Whether any track or arc in the given group lies over a hatched zone on `reference_layer`.
/// Matches [`reference_is_hatched`] for straight tracks and applies the same half-width clearance
/// test to circular arc segments.
pub(super) fn segments_hit_hatched_zone(view: BoardView<'_>, reference_layer: Uuid, tracks: &[&Track], arcs: &[&ArcTrack]) -> bool {
    view.zones().iter().filter(|zone| zone.on_layer(reference_layer) && zone.options.hatch.is_some()).any(|zone| {
        let Some((zmin_x, zmin_y, zmax_x, zmax_y)) = zone.points.iter().fold(None::<(f64, f64, f64, f64)>, |acc, point| {
            let (x, y) = (point.x_nm as f64, point.y_nm as f64);
            Some(match acc {
                None => (x, y, x, y),
                Some((min_x, min_y, max_x, max_y)) => (min_x.min(x), min_y.min(y), max_x.max(x), max_y.max(y)),
            })
        }) else {
            return false;
        };
        let edges = || std::iter::once(&zone.points).chain(&zone.holes).flat_map(|ring| ring.iter().zip(ring.iter().cycle().skip(1)));
        let track_hit = tracks.iter().any(|track| {
            let half_w = track.width_nm as f64 * 0.5;
            let min_x = (track.start.x_nm.min(track.end.x_nm) as f64) - half_w;
            let max_x = (track.start.x_nm.max(track.end.x_nm) as f64) + half_w;
            let min_y = (track.start.y_nm.min(track.end.y_nm) as f64) - half_w;
            let max_y = (track.start.y_nm.max(track.end.y_nm) as f64) + half_w;
            if max_x < zmin_x || min_x > zmax_x || max_y < zmin_y || min_y > zmax_y {
                return false;
            }
            zone.contains(track.start) || edges().any(|(a, b)| 2. * segment_distance(track.start, track.end, *a, *b) < track.width_nm as f64)
        });
        if track_hit {
            return true;
        }
        arcs.iter().any(|arc| {
            zone.contains(arc.start)
                || ArcGeometry::from_track(arc).is_ok_and(|geom| edges().any(|(a, b)| 2. * geom.distance_to_segment(*a, *b) < arc.width_nm as f64))
        })
    })
}

/// Whether the copper layer below the outer trace is hatched under any segment in the group.
pub(super) fn outer_reference_is_hatched(view: BoardView<'_>, setup: &BoardSetup, side: Side, tracks: &[&Track], arcs: &[&ArcTrack]) -> bool {
    let strata = &setup.stackup().strata;
    let below = match side {
        Side::Front => strata.get(2),
        Side::Back => strata.len().checked_sub(3).and_then(|index| strata.get(index)),
    };
    let Some(Stratum::Copper { layer, .. }) = below else { return false };
    segments_hit_hatched_zone(view, *layer, tracks, arcs)
}

/// Whether the copper layer below the trace is [hatched](crate::board::zones::Options::hatch)
/// there, so that the method's unbroken reference plane does not exist. A drawn track is
/// compared with the hatched zones its copper lies over: its start lies in the zone, or its
/// copper reaches the outline or a cutout's edge, so a track running from one cutout to another
/// across hatched copper counts. A trace without a place counts only when every zone on that
/// layer is hatched, because it may still be drawn over a solid one.
fn reference_is_hatched(view: BoardView<'_>, setup: &BoardSetup, side: Side, track: Option<&Track>) -> bool {
    let strata = &setup.stackup().strata;
    let below = match side {
        Side::Front => strata.get(2),
        Side::Back => strata.len().checked_sub(3).and_then(|index| strata.get(index)),
    };
    let Some(Stratum::Copper { layer, .. }) = below else { return false };
    let mut zones = view.zones().iter().filter(|zone| zone.on_layer(*layer)).peekable();
    let Some(track) = track else { return zones.peek().is_some() && zones.all(|zone| zone.options.hatch.is_some()) };
    segments_hit_hatched_zone(view, *layer, &[track], &[])
}

/// The side name used in reports and requests.
fn side_name(side: Side) -> &'static str {
    match side {
        Side::Front => "front",
        Side::Back => "back",
    }
}

/// Resolve the substrate Dk from the adjacent dielectric's pinned construction: every core or
/// ply must name the same pinned material, and that material's Dk reports must agree on one
/// value. Anything else is unknown with a reason; no report is chosen by frequency or kind.
fn stackup_dk(setup: &BoardSetup, dielectric: &Stratum) -> Result<(u32, Value), String> {
    let Stratum::Dielectric { construction, .. } = dielectric else {
        return Err("the adjacent stratum is not a dielectric".to_owned());
    };
    let references: Vec<Option<MaterialRef>> = match construction {
        None => return Err("the adjacent dielectric has no construction with a pinned material".to_owned()),
        Some(Construction::Core { material, .. }) => vec![*material],
        Some(Construction::Prepreg { plies }) => plies.iter().map(|ply| ply.material).collect(),
    };
    let Some(Some(reference)) = references.first().copied() else {
        return Err("the adjacent dielectric does not pin a material".to_owned());
    };
    if references.iter().any(|other| *other != Some(reference)) {
        return Err("the adjacent dielectric mixes materials or leaves a ply unpinned; this method does not combine them".to_owned());
    }
    let material = setup
        .materials()
        .iter()
        .find(|material| material.reference() == reference)
        .ok_or_else(|| "the adjacent dielectric's pinned material is not embedded".to_owned())?;
    let reports: Vec<_> = material.dielectric.iter().filter(|report| report.dk_millionths.is_some()).collect();
    let Some(first) = reports.first() else {
        return Err(format!("material {} has no Dk report", material.name));
    };
    if reports.iter().any(|report| report.dk_millionths != first.dk_millionths) {
        return Err(format!(
            "material {} has {} Dk reports with different values; update the stackup or use pcb.estimate_impedance with section.dk_millionths for the frequency of interest",
            material.name,
            reports.len()
        ));
    }
    let dk = first.dk_millionths.unwrap_or_default();
    let detail = json!({
        "material": {"id": reference.id, "revision": reference.revision, "name": material.name},
        "reports": reports.len(),
        "frequency_hz": if reports.len() == 1 { json!(first.frequency_hz) } else { Value::Null },
        "basis": if reports.len() == 1 { json!(first.basis) } else { Value::Null }
    });
    Ok((dk, detail))
}

/// One resolved length with its tolerance and source, or the reason it is unknown.
struct Length {
    value: Option<i64>,
    tolerance_nm: Option<i64>,
    report: Value,
    missing: Option<String>,
}

/// Prefer the request override; otherwise read the stackup value with its tolerance.
fn length(overridden: Option<i64>, stored: Option<i64>, tolerance: Option<i64>, missing: &str, extra: Value) -> Length {
    match (overridden, stored) {
        (Some(value), _) => Length { value: Some(value), tolerance_nm: None, report: json!({"value": value, "source": "request"}), missing: None },
        (None, Some(value)) => {
            let mut report = json!({"value": value, "tolerance_nm": tolerance, "source": "stackup"});
            if let (Some(object), Some(extra)) = (report.as_object_mut(), extra.as_object()) {
                object.extend(extra.clone());
            }
            Length { value: Some(value), tolerance_nm: tolerance, report, missing: None }
        }
        (None, None) => {
            Length { value: None, tolerance_nm: None, report: json!({"value": null, "source": "unknown"}), missing: Some(missing.to_owned()) }
        }
    }
}

/// Resolve the cover from the request or the stackup mask on `side`. An unrecorded mask is
/// unknown, never bare copper: the request must say `none` for an uncoated trace.
fn cover(setup: &BoardSetup, side: Side, requested: Option<Option<CoverRequest>>) -> (Result<Option<Cover>, String>, Value) {
    match requested {
        Some(None) => (Ok(None), json!({"source": "none", "reason": "the request asked for an uncoated trace"})),
        Some(Some(cover)) => (
            Ok(Some(Cover { thickness_nm: cover.thickness_nm, dk_millionths: cover.dk_millionths })),
            json!({"source": "request", "thickness_nm": cover.thickness_nm, "dk_millionths": cover.dk_millionths}),
        ),
        None => match setup.solder_mask(side) {
            Some(mask) => (
                Ok(Some(Cover { thickness_nm: mask.thickness_nm, dk_millionths: mask.dk_millionths })),
                json!({
                    "source": "stackup_mask",
                    "rule": MASK_RULE,
                    "rule_text": "The recorded mask thickness is used as the planar cover above the copper top. That is the thickest cover the record supports, so a thinner real cover over the copper reads higher; pass cover to state it.",
                    "mask_thickness_nm": mask.thickness_nm,
                    "thickness_nm": mask.thickness_nm,
                    "dk_millionths": mask.dk_millionths
                }),
            ),
            None => (
                Err(format!(
                    "the {} solder mask is not recorded in the stackup; pass cover, or cover \"none\" for an uncoated trace",
                    side_name(side)
                )),
                json!({"source": "unknown"}),
            ),
        },
    }
}

/// The method description, identical in every report of this version.
fn method(covered: Option<bool>) -> Value {
    let ratio = |[(a, b), (c, d)]: [(i64, i64); 2]| json!([a as f64 / b as f64, c as f64 / d as f64]);
    let dk = |[low, high]: [u32; 2]| json!([f64::from(low) / 1e6, f64::from(high) / 1e6]);
    json!({
        "name": microstrip::METHOD,
        "topology": match covered { Some(true) => json!("coated_microstrip"), Some(false) => json!("surface_microstrip"), None => Value::Null },
        "formula": "Z0 = Z01(ur) / sqrt(eps_eff(ur)), Hammerstad-Jensen with thickness-corrected width; a cover adds (cover_dk - 1)(1 - q)(1 - exp(-1.55 (t + c) / h)) to eps_eff",
        "sources": [
            "E. Hammerstad and O. Jensen, Accurate Models for Microstrip Computer-Aided Design, IEEE MTT-S International Microwave Symposium Digest, 1980, pp. 407-409, doi:10.1109/MWSYM.1980.1124303",
            "IPC-2141 embedded-microstrip permittivity factor 1 - exp(-1.55 b/h), the cover decay rate",
            "Coated-microstrip interpolation and 2-D FEM comparison grid, tangency-labs/pcbcraft#257 (Warmbird/pcbcraft data branch, commit 878bb70f)",
            "Thick-copper 2-D FEM comparison grid at t/h 0.2 to 0.4, tangency-labs/pcbcraft#1657 (ed1pl1/pcbcraft data branch, commit 823ef5a9)"
        ],
        "scope": {
            "width_to_height": ratio(SCOPE.width_to_height),
            "thickness_to_height": ratio(SCOPE.thickness_to_height),
            "cover_to_height": ratio(SCOPE.cover_to_height),
            "substrate_dk": dk(SCOPE.substrate_dk_millionths),
            "cover_dk": dk(SCOPE.cover_dk_millionths)
        },
        "sampled_deviation": "Over the 648 in-scope points of the #257 and #1657 grids, the largest deviation from the 2-D FEM reference was +2.45% coated and 0.22% uncoated. This is a sample, not a bound; no error bound is applied by default.",
        "assumptions": [
            "quasi-static: frequency-independent, without dispersion or loss",
            "a single rectangular trace of the drawn width over an unbroken reference plane, without nearby copper",
            "a homogeneous, isotropic substrate",
            "a cover is a planar layer whose top lies its thickness above the copper and which fills the space beside the trace"
        ]
    })
}

/// The three outputs of one estimate in report units.
fn figures(estimate: Estimate) -> Value {
    json!({"z0_ohms": estimate.z0_ohms, "effective_dk": estimate.effective_dk, "delay_ps_per_mm": estimate.delay_ps_per_mm()})
}

/// Why a band is undecided when the section, or an inner-layer trace, is `unsupported`.
const OUT_OF_SCOPE: &str = "no estimate: the section is outside the method's scope";

/// Name a band decision in the report vocabulary.
fn decision_name(decision: BandDecision) -> &'static str {
    match decision {
        BandDecision::Keep => "keep",
        BandDecision::Change => "change",
        BandDecision::TooCloseToCall => "too_close_to_call",
    }
}

impl Session {
    /// Estimate one outer-layer trace's impedance without changing revision, history or saved
    /// bytes. The result remains available when MCP suppresses ordinary project inspection.
    pub(crate) fn estimate_impedance_query(&self, params: &Value) -> Result<Value, CommandError> {
        Ok(json!({"revision": self.revision(), "impedance": estimate_impedance(self.open_project()?, params)?}))
    }
}

/// Inputs to the shared outer-layer microstrip report builder used by both `pcb.estimate_impedance`
/// and `pcb.solve_routed_net`.
pub(super) struct OuterEstimateOptions<'a> {
    pub board: BoardTarget,
    pub layer: Uuid,
    pub width_nm: i64,
    pub track: Option<&'a Track>,
    pub width_source: &'static str,
    pub hatched_override: Option<bool>,
    pub overrides: SectionOverrides,
    pub requested_cover: Option<Option<CoverRequest>>,
    pub target: Option<(ImpedanceInterval, Value)>,
    pub error_bound: Option<u32>,
}

/// The `impedance` report of [`Session::estimate_impedance_query`] for one project snapshot.
///
/// The trace is a `track` (its layer and width), or a `side` with `width_nm`; mixing the two,
/// or giving only one of `side` and `width_nm`, is refused. A board without a setup is
/// unavailable and an unknown track is not found. Every other problem is a report status:
/// `unsupported` for an inner layer, a hatched reference plane or a section outside the method's scope, `missing_input`
/// for an unknown stackup value, each with reasons and without an impedance. With a `target`,
/// each of these statuses carries a `band` whose decision is null with a reason.
///
/// # Errors
/// `InvalidParams`, `NotFound` or `Unavailable` as above; the board is never changed.
pub(crate) fn estimate_impedance(project: &Project, params: &Value) -> Result<Value, CommandError> {
    let invalid = |message: &str| CommandError::InvalidParams(message.to_owned());
    let board = project.resolve_board(params.get("board").and_then(Value::as_str))?;
    let view = project.board_view(board).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let setup =
        view.setup().ok_or_else(|| CommandError::Unavailable("This board has no stackup; initialize it with pcb.initialize_board_setup.".into()))?;
    let overrides =
        params.get("section").map(parse_section).transpose().map_err(|message| invalid(&format!("section {message}")))?.unwrap_or_default();
    let requested_cover = params.get("cover").map(parse_cover).transpose().map_err(|message| invalid(&format!("cover {message}")))?;
    let target = params
        .get("target")
        .map(|raw| parse_target(raw).map(|band| (band, raw.clone())))
        .transpose()
        .map_err(|message| invalid(&format!("target {message}")))?;
    let error_bound = params
        .get("error_bound_millionths")
        .map(parse_error_bound)
        .transpose()
        .map_err(|message| invalid(&format!("error_bound_millionths {message}")))?;

    let (layer, width_nm, track) = match (params.get("track"), params.get("side"), params.get("width_nm")) {
        (Some(id), None, None) => {
            let id: Uuid = serde_json::from_value(id.clone()).map_err(|_| invalid("track must be a track UUID."))?;
            let track = view
                .tracks()
                .iter()
                .find(|track| track.id == id)
                .ok_or_else(|| CommandError::NotFound("No straight track with that ID on this board.".into()))?;
            (track.layer, track.width_nm, Some(track))
        }
        (None, Some(side), Some(width)) => {
            let side: Side = serde_json::from_value(side.clone()).map_err(|_| invalid("side must be front or back."))?;
            let width = width.as_i64().ok_or_else(|| invalid("width_nm must be a whole number of nanometres."))?;
            (outer(setup, side)?.copper, width, None)
        }
        _ => return Err(invalid("Give track, or side with width_nm, but not both.")),
    };
    let width_source = if track.is_some() { "track" } else { "request" };
    estimate_outer_report(
        view,
        setup,
        OuterEstimateOptions { board, layer, width_nm, track, width_source, hatched_override: None, overrides, requested_cover, target, error_bound },
    )
}

/// Shared outer-layer Hammerstad-Jensen microstrip report builder, keeping `pcb.estimate_impedance`
/// and routed-net outer-layer groups identical in calculation, provenance and status contract.
pub(super) fn estimate_outer_report(view: BoardView<'_>, setup: &BoardSetup, options: OuterEstimateOptions<'_>) -> Result<Value, CommandError> {
    let OuterEstimateOptions { board, layer, width_nm, track, width_source, hatched_override, overrides, requested_cover, target, error_bound } =
        options;
    let mut report = json!({
        "version": REPORT_VERSION,
        "board": board,
        "track": track.map(|track| track.id),
        "copper_layer": layer,
        "width_nm": {"value": width_nm, "source": width_source},
    });
    let undecided = |reason: &str| target.as_ref().map(|(_, raw)| json!({"target": raw, "decision": null, "reason": reason}));
    let side = setup.layers().iter().find(|record| record.id == layer && record.purpose == LayerPurpose::Copper).and_then(|record| record.side);
    let Some(side) = side else {
        report["status"] = json!("unsupported");
        report["reasons"] = json!(["the trace is on an inner copper layer; stripline is outside this method"]);
        report["method"] = method(None);
        report["band"] = json!(undecided(OUT_OF_SCOPE));
        return Ok(report);
    };
    let outer = outer(setup, side)?;
    report["side"] = json!(side_name(outer.side));

    let Stratum::Dielectric { id: dielectric_id, thickness_nm, thickness_tolerance_nm, .. } = outer.dielectric else {
        return Err(CommandError::Unavailable("The stackup has no dielectric next to the outer copper.".into()));
    };
    let height = length(
        overrides.height_nm,
        *thickness_nm,
        *thickness_tolerance_nm,
        "the dielectric next to the outer copper has no thickness; set it in the stackup or use pcb.estimate_impedance with section.height_nm",
        json!({"dielectric": dielectric_id}),
    );
    let finished = setup.copper(outer.copper).and_then(|facts| facts.finished);
    let copper = length(
        overrides.copper_thickness_nm,
        finished.map(|finished| finished.thickness_nm),
        finished.and_then(|finished| finished.tolerance_nm),
        "the outer copper has no finished thickness; set it in the stackup or use pcb.estimate_impedance with section.copper_thickness_nm",
        json!({"basis": finished.and_then(|finished| finished.basis)}),
    );
    let (dk, dk_report, dk_missing) = match overrides.dk_millionths {
        Some(dk) => (Some(dk), json!({"dk_millionths": dk, "source": "request"}), None),
        None => match stackup_dk(setup, outer.dielectric) {
            Ok((dk, mut detail)) => {
                detail["dk_millionths"] = json!(dk);
                detail["source"] = json!("stackup");
                (Some(dk), detail, None)
            }
            Err(reason) => {
                (None, json!({"dk_millionths": null, "source": "unknown", "reason": reason}), Some(format!("substrate Dk is unknown: {reason}")))
            }
        },
    };
    let (cover, cover_report) = cover(setup, side, requested_cover);
    report["inputs"] = json!({"height_nm": height.report, "copper_thickness_nm": copper.report, "substrate_dk": dk_report, "cover": cover_report});
    report["method"] = method(cover.as_ref().ok().map(Option::is_some));
    report["error_bound_millionths"] = json!(error_bound);

    let hatched = hatched_override.unwrap_or_else(|| reference_is_hatched(view, setup, side, track));
    if hatched {
        report["status"] = json!("unsupported");
        report["reasons"] = json!(["the copper layer below the trace has a hatched zone; this method needs an unbroken reference plane"]);
        report["band"] = json!(undecided(OUT_OF_SCOPE));
        return Ok(report);
    }
    let missing: Vec<String> = [height.missing, copper.missing, dk_missing, cover.as_ref().err().cloned()].into_iter().flatten().collect();
    let (Some(height_nm), Some(copper_thickness_nm), Some(substrate_dk_millionths), Ok(cover)) = (height.value, copper.value, dk, cover) else {
        report["status"] = json!("missing_input");
        report["reasons"] = json!(missing);
        report["band"] = json!(undecided("no estimate: an input is missing"));
        return Ok(report);
    };
    let section = Section { width_nm, height_nm, copper_thickness_nm, substrate_dk_millionths, cover };
    let nominal = match microstrip::estimate(&section) {
        Ok(nominal) => nominal,
        Err(reasons) => {
            report["status"] = json!("unsupported");
            report["reasons"] = json!(reasons);
            report["band"] = json!(undecided(OUT_OF_SCOPE));
            return Ok(report);
        }
    };
    report["status"] = json!("estimated");
    report["reasons"] = json!([]);
    report["estimate"] = figures(nominal);

    let tolerances = Tolerances { height_nm: height.tolerance_nm.unwrap_or(0), copper_thickness_nm: copper.tolerance_nm.unwrap_or(0) };
    let applied: Vec<&str> = [("height_nm", tolerances.height_nm), ("copper_thickness_nm", tolerances.copper_thickness_nm)]
        .into_iter()
        .filter(|(_, tol)| *tol > 0)
        .map(|(name, _)| name)
        .collect();
    let spread = microstrip::spread(&section, tolerances);
    report["tolerance_spread"] = match &spread {
        Ok(spread) => json!({
            "status": "estimated",
            "applied": applied,
            "not_modeled": ["width", "substrate_dk", "cover"],
            "low": figures(spread.low),
            "high": figures(spread.high)
        }),
        Err(reasons) => json!({"status": "unsupported", "applied": applied, "reasons": reasons}),
    };
    let interval = match (&spread, error_bound) {
        (Ok(spread), Some(bound)) => microstrip::qualified_interval(spread.low.z0_ohms, spread.high.z0_ohms, bound),
        _ => None,
    };
    report["interval_ohms"] = json!(interval.map(|interval| {
        let (low, high) = interval.endpoints();
        [low, high]
    }));
    report["band"] = match (&target, interval) {
        (None, _) => Value::Null,
        (Some((band, raw)), Some(interval)) => {
            json!({"target": raw, "decision": decision_name(compare_to_band(interval, *band)), "reason": null})
        }
        (Some(_), None) if error_bound.is_none() => json!(undecided(
            "no qualified error bound: pass error_bound_millionths; the method carries no default bound, and an unqualified point estimate is not compared"
        )),
        (Some(_), None) => json!(undecided("the tolerance spread leaves the method's scope")),
    };
    Ok(report)
}

#[cfg(test)]
mod tests;
