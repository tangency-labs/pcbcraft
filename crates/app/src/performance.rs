//! Opt-in CPU and rendered diagnostics for #240 and the #237 routing/checker work.
//! Rendered GPU/canvas readback is distinct from compositor presentation or physical
//! input-to-visible latency. Ordinary application builds exclude the harness.

mod bga;
#[cfg(target_arch = "wasm32")]
mod browser_capture;
pub mod budget;
pub mod checker;
pub mod curved_outline;
mod envelope;
pub mod erc;
mod fixture;
pub mod parallel;
#[cfg(not(target_arch = "wasm32"))]
pub mod pointer;
#[cfg(not(target_arch = "wasm32"))]
pub mod project;
mod proposal;
#[cfg(not(target_arch = "wasm32"))]
mod remote;
#[cfg(not(target_arch = "wasm32"))]
pub mod render3d;
pub mod rendered;
mod replay;
mod report;
pub mod routing;
pub mod shove;
pub mod walkaround;
#[cfg(not(target_arch = "wasm32"))]
pub mod watchdog;
pub use report::{Environment, Metric, Report};

use pcbcraft_engine::{
    Session,
    board::{
        clearance::{ClearanceQuery, Results},
        drc::{DEFAULT_CLEARANCE_NM, Rules},
        geometry::Contour,
        track::MOVE_TRACKS,
        view::BoardTarget,
    },
    persistence::decode_packed,
    schematic::Point,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    hint::black_box,
};
use uuid::Uuid;

type Result<T> = std::result::Result<T, String>;
type Finding = (Option<usize>, usize, bool, bool, bool);
/// Above this object count, `ClearanceQuery::exhaustive_pairs` retains O(n^2) decisions
/// (over a billion on `envelope-v1`) and risks OOM. Smaller fixtures keep the full all-pairs
/// oracle; larger boards verify a deterministic strided sample against all other objects.
const EXHAUSTIVE_PAIR_ORACLE_MAX_OBJECTS: usize = 8_192;
const BOUNDED_PAIR_ORACLE_SAMPLES: usize = 128;

/// A harness envelope, not a native project format. Embedded bytes are an ordinary `.pc`
/// archive produced by the production encoder; the board and trace are explicitly addressed.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Artifact {
    schema: String,
    recipe: String,
    generator_revision: String,
    seed: u64,
    board: BoardTarget,
    project_sha256: String,
    project: Vec<u8>,
    trace_id: String,
    trace: Vec<replay::Step>,
}

/// Generate an original fixture artifact once and reuse its exact bytes for comparisons.
pub fn generate(recipe: &str, generator_revision: &str) -> Result<String> {
    if generator_revision.trim().is_empty() {
        return Err("generator revision is required".into());
    }
    serde_json::to_string(&fixture::generate(recipe, generator_revision)?).map_err(|e| e.to_string())
}

/// Hash exact bytes rather than recipe names, since command-created identities are random.
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Use a monotonic host clock on native targets and the browser Performance clock on wasm.
#[cfg(not(target_arch = "wasm32"))]
fn clock_ms() -> f64 {
    use std::{sync::OnceLock, time::Instant};
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    ORIGIN.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0
}

/// Obtain the browser's monotonic clock, failing the run if that API is unavailable.
#[cfg(target_arch = "wasm32")]
fn clock_ms() -> f64 {
    // Both functions are standard browser APIs; the generated module runs in a Window.
    browser_now()
}
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(inline_js = "export function browser_now() { return performance.now(); }")]
extern "C" {
    fn browser_now() -> f64;
}

/// Measure only the supplied operation. Construction and correctness oracles stay outside it.
fn timed<T>(samples: &mut BTreeMap<String, Vec<f64>>, id: &str, operation: impl FnOnce() -> T) -> T {
    let start = clock_ms();
    let value = operation();
    let elapsed = clock_ms() - start;
    samples.entry(id.into()).or_default().push(elapsed);
    value
}

/// Retain only observable contact/violations when comparing pruned candidates to all pairs.
fn findings(results: &Results) -> Vec<Finding> {
    results
        .decisions
        .iter()
        .filter(|d| d.touches || d.clearance_violation)
        .map(|d| (d.first, d.second, d.touches, d.clearance_violation, d.conflicting_nets))
        .collect()
}

/// Verify `ClearanceQuery::pairs` against the full exhaustive oracle on smaller fixtures,
/// or against bounded per-object exhaustive findings on large envelope boards.
fn verify_pairs(query: &ClearanceQuery, pairs: &Results) -> Result<()> {
    if query.objects().len() <= EXHAUSTIVE_PAIR_ORACLE_MAX_OBJECTS {
        if findings(pairs) != findings(&query.exhaustive_pairs()) {
            return Err("clearance candidate findings differ from exhaustive reference".into());
        }
        return Ok(());
    }
    verify_pairs_bounded(query, pairs)
}

/// Verify every finding touching a deterministic strided sample of objects against all other
/// objects without materializing O(n^2) non-violating decisions.
fn verify_pairs_bounded(query: &ClearanceQuery, pairs: &Results) -> Result<()> {
    let total = query.objects().len();
    let step = (total / BOUNDED_PAIR_ORACLE_SAMPLES).max(1);
    let sampled: Vec<usize> = (0..total).step_by(step).take(BOUNDED_PAIR_ORACLE_SAMPLES).collect();
    let selected: BTreeSet<usize> = sampled.iter().copied().collect();
    let actual: Vec<Finding> = findings(pairs)
        .into_iter()
        .filter(|(first, second, _, _, _)| first.is_some_and(|i| selected.contains(&i)) || selected.contains(second))
        .collect();
    let expected = findings(&query.exhaustive_findings_for(&sampled));
    if actual != expected {
        return Err("clearance candidate findings differ from bounded exhaustive reference".into());
    }
    Ok(())
}

/// Independently evaluate an initially unknown probe against every shared-layer object.
/// Contact combines intended memberships before decisions; only one equal resolved net
/// exempts strict clearance, and disposable probes have no physical-island exemption.
/// This oracle deliberately bypasses candidate enumeration and the probe decision path.
fn exhaustive_probe_findings(query: &ClearanceQuery, contour: &Contour, layers: &[Uuid]) -> Vec<Finding> {
    let gaps: Vec<_> = query
        .objects()
        .iter()
        .enumerate()
        .filter(|(_, object)| object.layers.iter().any(|layer| layers.contains(layer)))
        .map(|(index, object)| (index, object, contour.gap(&object.contour)))
        .collect();
    let connected: BTreeSet<_> =
        gaps.iter().filter(|(_, _, gap)| *gap <= 0.0).flat_map(|(_, object, _)| object.intended_nets.iter().copied()).collect();
    let baseline = query.authority().rules().values.clearance_nm;
    let object_clearance = |object: &pcbcraft_engine::board::clearance::Object| {
        query
            .authority()
            .class_rules()
            .and_then(|context| context.rules_for(&object.name))
            .and_then(|policy| policy.clearance_nm().ok())
            .unwrap_or(baseline)
    };
    let probe_clearance = query
        .objects()
        .iter()
        .filter(|object| object.intended_nets.iter().any(|net| connected.contains(net)))
        .map(object_clearance)
        .fold(baseline, i64::max);
    gaps.into_iter()
        .filter_map(|(index, object, gap)| {
            let touches = gap <= 0.0;
            let same_net = connected.len() == 1 && object.intended_nets.len() == 1 && connected.contains(&object.intended_nets[0]);
            let clearance_violation = !same_net && gap < probe_clearance.max(object_clearance(object)) as f64;
            (touches || clearance_violation).then_some((None, index, touches, clearance_violation, touches && connected.len() > 1))
        })
        .collect()
}

/// Refuse a timing report when a probe omits or misclassifies exhaustive contact/clearance
/// findings. The caller keeps both this reference and comparison outside the timed boundary.
fn verify_probe(query: &ClearanceQuery, contour: &Contour, layers: &[Uuid], actual: &Results) -> Result<()> {
    if findings(actual) != exhaustive_probe_findings(query, contour, layers) {
        return Err("probe findings differ from exhaustive reference".into());
    }
    Ok(())
}

/// Verify the newly published route by identity, so matching pre-existing geometry cannot
/// hide an incorrect default. This single-segment workload must add exactly one addressed track.
fn verify_added_route(
    before: &BTreeSet<Uuid>,
    tracks: &[pcbcraft_engine::board::track::Track],
    start: Point,
    end: Point,
    layer: Uuid,
    width: i64,
) -> Result<()> {
    let mut added = tracks.iter().filter(|track| !before.contains(&track.id));
    let Some(track) = added.next() else {
        return Err("classified route added no track".into());
    };
    if added.next().is_some()
        || tracks.len() != before.len() + 1
        || track.start != start
        || track.end != end
        || track.layer != layer
        || track.width_nm != width
    {
        return Err("new classified track differs from expected geometry or contact width".into());
    }
    Ok(())
}

/// Validate the envelope and versioned trace before any diagnostic can emit evidence.
fn load_artifact(artifact_json: &str) -> Result<Artifact> {
    let artifact: Artifact = serde_json::from_str(artifact_json).map_err(|e| e.to_string())?;
    if artifact.schema != "pcbcraft-performance-fixture/1"
        || artifact.project_sha256 != digest(&artifact.project)
        || artifact.trace.is_empty()
        || artifact.trace.len() > 4096
    {
        return Err("unsupported fixture schema, corrupt project or invalid trace length".into());
    }
    let expected = match artifact.trace_id.as_str() {
        replay::STANDARD_TRACE_ID => Some(("standard", replay::Step::standard())),
        replay::ENVELOPE_TRACE_ID => Some(("envelope", replay::Step::envelope())),
        replay::COMMIT_TRACE_ID => Some(("commit", replay::Step::commit())),
        replay::SHOVE_TRACE_ID => Some(("shove", replay::Step::shove())),
        replay::HELD_DRAG_TRACE_ID => Some(("held drag", replay::Step::held_drag())),
        _ => None,
    };
    if let Some((kind, expected)) = expected
        && serde_json::to_value(&artifact.trace).map_err(|e| e.to_string())? != serde_json::to_value(expected).map_err(|e| e.to_string())?
    {
        return Err(format!("{kind} trace ID does not match its versioned steps"));
    }
    Ok(artifact)
}

/// Derive a short commit/history trace without modifying or regenerating native project bytes.
pub fn route_commit_artifact(artifact_json: &str) -> Result<String> {
    let mut artifact = load_artifact(artifact_json)?;
    artifact.trace_id = replay::COMMIT_TRACE_ID.into();
    artifact.trace = replay::Step::commit();
    serde_json::to_string_pretty(&artifact).map_err(|e| e.to_string())
}

/// Run cold-snapshot and warm-query workloads plus the production editor's CPU input/paint
/// replay. Invalid fixtures, missed input, oracle disagreement or stale authority fail the run.
/// Samples are bounded to prevent accidental unbounded runs; no wall-clock budgets gate CI.
pub fn run(artifact_json: &str, environment: Environment, iterations: usize) -> Result<Report> {
    environment.validate()?;
    if !(1..=10_000).contains(&iterations) {
        return Err("iterations must be between 1 and 10000".into());
    }
    let artifact = load_artifact(artifact_json)?;
    let source = decode_packed(&artifact.project)?.project;
    let view = source.board_view(artifact.board).ok_or("fixture board target does not exist")?;
    let track = view.tracks().first().ok_or("fixture requires a track for publication")?.id;
    let geometry = json!({"symbols":source.all_symbols().count(),"sheets":source.sheets().len(),"tracks":view.tracks().len(),"vias":view.vias().len(),"footprints":view.footprints().count()});
    let mut samples = BTreeMap::new();
    for iteration in 0..iterations {
        let project = timed(&mut samples, "decode.cold", || decode_packed(&artifact.project))?.project;
        let mut session = Session::default();
        session.open_snapshot(project.clone());
        timed(&mut samples, "connectivity.cold", || black_box(project.connectivity()));
        timed(&mut samples, "connectivity.cached", || black_box(project.connectivity()));
        timed(&mut samples, "electrical_connectivity.first", || black_box(project.electrical_connectivity()));
        timed(&mut samples, "electrical_connectivity.repeat", || black_box(project.electrical_connectivity()));
        let query =
            timed(&mut samples, "clearance.prepare", || session.clearance_query(artifact.board, DEFAULT_CLEARANCE_NM)).map_err(|e| e.to_string())?;
        let pairs = timed(&mut samples, "clearance.pairs", || black_box(query.pairs()));
        if iteration == 0 {
            verify_pairs(&query, &pairs)?;
        }
        drop(pairs);
        if let Some(context) = query.authority().class_rules()
            && let Some(object) = query.objects().iter().find(|object| context.rules_for(&object.name).is_some())
        {
            let at = object.at;
            let current_view = project.board_view(artifact.board).ok_or("missing current board")?;
            let policy = timed(&mut samples, "class.route_rules.contact", || current_view.route_rules_at(at, object.layers.first().copied()))
                .map_err(|e| e.to_string())?
                .ok_or("classified contact lost its policy")?;
            let width = policy.track_width(None).map_err(|e| e.to_string())?;
            let before: BTreeSet<_> = current_view.tracks().iter().map(|track| track.id).collect();
            let layer = *object.layers.first().ok_or("classified contact has no copper layer")?;
            let end = Point { x_nm: at.x_nm, y_nm: at.y_nm - 3_000_000 };
            let mut route = Session::default();
            route.open_snapshot(project.clone());
            let params = json!({"board":artifact.board.board,"layer":layer,"points":[at,end],"expected_revision":route.revision()});
            let mut job = timed(&mut samples, "class.route.request_capture", || route.prepare_copper_edit(pcbcraft_engine::ADD_TRACKS, &params))
                .map_err(|e| e.to_string())?;
            let began = clock_ms();
            let mut batches = 0;
            let mut maximum_batches = BTreeMap::<String, f64>::new();
            loop {
                let stage = job.progress().stage;
                let started = clock_ms();
                let done = job.step(256);
                let elapsed = clock_ms() - started;
                maximum_batches.entry(format!("class.route.batch_max.{stage}")).and_modify(|value| *value = value.max(elapsed)).or_insert(elapsed);
                batches += 1;
                if batches > 10_000_000 {
                    return Err("classified route exceeded work bound".into());
                }
                if done {
                    break;
                }
            }
            samples.entry("class.route.engine_total".into()).or_default().push(clock_ms() - began);
            for (stage, maximum) in maximum_batches {
                samples.entry(stage).or_default().push(maximum);
            }
            let edit = job.take_result().map_err(|e| e.to_string())?.ok_or("missing classified edit")?;
            if edit.class_rules().is_none() {
                return Err("classified edit omitted rule provenance".into());
            }
            timed(&mut samples, "class.route.atomic_publish", || route.commit_copper_edit(edit)).map_err(|e| e.to_string())?;
            let routed = route.project().and_then(|project| project.board_view(artifact.board)).ok_or("missing routed board")?;
            verify_added_route(&before, routed.tracks(), at, end, layer, width)?;
        }
        let object = query.objects().first().ok_or("fixture requires copper")?;
        for (id, start, end) in [
            ("empty", Point { x_nm: -5_080_000, y_nm: -5_080_000 }, Point { x_nm: 5_080_000, y_nm: -5_080_000 }),
            ("crowded", Point { x_nm: 100_000_000, y_nm: 25_000_000 }, Point { x_nm: 110_000_000, y_nm: 35_000_000 }),
            ("channel", Point { x_nm: 100_000_000, y_nm: 60_750_000 }, Point { x_nm: 140_000_000, y_nm: 60_750_000 }),
        ] {
            let probe = Contour::segment(start, end, 250_000).map_err(|e| e.to_string())?;
            let candidates =
                timed(&mut samples, &format!("clearance.candidates.{id}"), || query.candidates(&probe, &object.layers)).map_err(|e| e.to_string())?;
            if iteration == 0
                && query.objects().iter().enumerate().any(|(index, item)| {
                    item.layers.iter().any(|layer| object.layers.contains(layer))
                        && probe.gap(&item.contour) <= DEFAULT_CLEARANCE_NM as f64
                        && !candidates.contains(&index)
                })
            {
                return Err(format!("{id}: probe candidates omit an exhaustive geometric neighbor"));
            }
            let actual = timed(&mut samples, &format!("clearance.probe.{id}"), || black_box(query.probe(&probe, &object.layers, None)))
                .map_err(|e| e.to_string())?;
            verify_probe(&query, &probe, &object.layers, &actual).map_err(|e| format!("{id}: {e}"))?;
        }
        timed(&mut samples, "drc.synchronous", || black_box(project.board_view(artifact.board).map(|b| b.check_design(Rules::default()))));
        timed(&mut samples, "command.move_tracks", || {
            fixture::apply(&mut session, MOVE_TRACKS, json!({"board":artifact.board.board,"tracks":[track],"dx_nm":0,"dy_nm":100_000}))
        })?;
        if query.authority().is_current(&session) {
            return Err("published edit did not expire query authority".into());
        }
        drop(query);
        drop(session);
        drop(project);
        replay::run(&artifact, &mut samples)?;
    }
    // Keep checkout-specific diagnostics from perturbing the fixed-artifact samples.
    if artifact.recipe == "bga-v1" {
        for _ in 0..iterations {
            bga::measure(&mut samples)?;
        }
    }
    if artifact.project_sha256 == proposal::PROJECT {
        proposal::measure(&artifact, iterations, &mut samples)?;
    }
    Ok(Report {
        schema: "pcbcraft-performance-report/1".into(),
        environment,
        target: if cfg!(target_arch = "wasm32") { "browser-cpu" } else { "native-cpu" }.into(),
        debug_assertions: cfg!(debug_assertions),
        artifact_sha256: digest(artifact_json.as_bytes()),
        project_sha256: artifact.project_sha256,
        recipe: artifact.recipe,
        trace_id: artifact.trace_id,
        iterations,
        warmup_frames: replay::WARMUP,
        geometry,
        metrics: samples.into_iter().map(|(id, values)| Metric::new(&id, values)).collect(),
        unmeasured: [
            "input-to-visible / GPU presentation",
            "native event-loop scheduling and Wayland endurance",
            "per-operation allocator/index memory (whole-process collection is separate)",
            "background queues / cancellation / progress (not implemented)",
            "spatial index updates (not implemented)",
            "ERC / walkaround / shove (not implemented)",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn environment() -> Environment {
        Environment {
            revision: "test".into(),
            hardware: "test runner".into(),
            os: "test host".into(),
            runtime: "correctness only".into(),
            compiler: "test compiler".into(),
            profile: "test".into(),
            power: "unknown".into(),
            notes: String::new(),
        }
    }

    /// Existing-project diagnostics must exercise real zoom/click handling while leaving the
    /// source archive unchanged; the report identifies the exact immutable input it replayed.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn project_navigation_observes_input_without_authoring_edits() {
        let artifact = load_artifact(&generate("reference-v1", "test").unwrap()).unwrap();
        let source = decode_packed(&artifact.project).unwrap().project;
        let original = pcbcraft_engine::persistence::encode_packed(source.clone()).unwrap();
        let report = project::navigation(source.clone(), environment()).unwrap();
        assert_eq!(report["project_sha256"], digest(&original));
        assert_eq!(pcbcraft_engine::persistence::encode_packed(source).unwrap(), original);
        assert_eq!(report["results"].as_array().unwrap().len(), 2);
    }

    /// A successful report requires real route/layer/cancel input, the exhaustive oracle and
    /// stale-query rejection, rather than merely finishing a synthetic timing loop.
    #[test]
    fn reference_replays_real_input_and_preserves_evidence() {
        let artifact = generate("reference-v1", "test").unwrap();
        let report = run(&artifact, environment(), 2).unwrap();
        assert_eq!(report.geometry["tracks"], 60);
        assert_eq!(report.geometry["vias"], 0);
        assert_eq!(report.artifact_sha256, digest(artifact.as_bytes()));
        assert!(report.metrics.iter().all(|m| {
            let expected = if m.id == replay::ROUTE_REVERSAL_METRIC { 12 } else { 2 };
            m.samples_ms.len() == expected
        }));
        for id in [
            "replay.start.up.ui",
            "replay.layer.down.ui",
            "replay.cancel.up.ui",
            "replay.shared-edit.command",
            replay::ROUTE_REVERSAL_METRIC,
            "command.move_tracks",
        ] {
            assert!(report.metrics.iter().any(|m| m.id == id), "missing boundary {id}");
        }
        assert!(!report.unmeasured.is_empty());
    }

    #[test]
    fn saved_reference_checks_proposal_publication_and_assigned_via() {
        let artifact = include_str!("../../../tools/performance/fixtures/reference-v1.json");
        let report = run(artifact, environment(), 1).unwrap();
        for id in ["overlay", "drc", "apply", "assigned_overlay", "assigned_drc"] {
            assert!(report.metrics.iter().any(|m| m.id == format!("proposal.{id}") && m.samples_ms.len() == 1));
        }
    }

    /// Extend the retained recipe using only shared commands, preserving its trace and copper.
    fn assigned_reference() -> String {
        let mut artifact = load_artifact(&generate("reference-v1", "test").unwrap()).unwrap();
        let mut author = Session::default();
        author.open_snapshot(decode_packed(&artifact.project).unwrap().project);
        fixture::apply(
            &mut author,
            "net_classes.create",
            json!({"name":"Power","rules":{"clearance_nm":700000,"min_track_width_nm":400000,"preferred_track_width_nm":500000}}),
        )
        .unwrap();
        let class = author.project().unwrap().net_classes().definitions[0].id;
        let targets = author.project().unwrap().inspect_net_registry().unwrap();
        let anchor = targets["nets"][0]["anchor"].clone();
        fixture::apply(&mut author, "nets.set_classes", json!({"target":{"kind":"derived","anchor":anchor},"classes":[class]})).unwrap();
        artifact.project = pcbcraft_engine::persistence::encode_packed(author.snapshot().unwrap()).unwrap();
        artifact.project_sha256 = digest(&artifact.project);
        artifact.recipe = "reference-v1-class-assigned".into();
        serde_json::to_string(&artifact).unwrap()
    }

    /// Assigned fixtures must exercise class contact/default/publication costs as well as the
    /// per-object exhaustive spacing oracle. Unclassified artifact boundaries remain unchanged.
    #[test]
    fn assigned_reference_checks_class_defaults_and_pair_specific_oracles() {
        let report = run(&assigned_reference(), environment(), 1).unwrap();
        for id in ["class.route_rules.contact", "class.route.engine_total", "class.route.atomic_publish"] {
            assert!(report.metrics.iter().any(|metric| metric.id == id));
        }
    }

    /// A matching old track must not hide an incorrectly sized, misplaced or absent new route.
    #[test]
    fn route_oracle_requires_the_new_track_identity_geometry_and_width() {
        use pcbcraft_engine::board::track::Track;
        let (start, end) = (Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 0, y_nm: 3000000 });
        let old = Track { id: Uuid::from_u128(1), locked: false, layer: Uuid::from_u128(3), width_nm: 500000, start, end };
        let before = BTreeSet::from([old.id]);
        let mut new = old.clone();
        new.id = Uuid::from_u128(2);
        new.width_nm = 250000;
        assert!(verify_added_route(&before, &[old.clone(), new.clone()], start, end, old.layer, 500000).is_err());
        new.width_nm = 500000;
        assert!(verify_added_route(&before, &[old.clone(), new.clone()], start, end, old.layer, 500000).is_ok());
        new.end.y_nm += 1;
        assert!(verify_added_route(&before, &[old.clone(), new], start, end, old.layer, 500000).is_err());
        assert!(verify_added_route(&before, std::slice::from_ref(&old), start, end, old.layer, 500000).is_err());
    }

    /// Route diagnostics retain raw lifecycle samples, exact command equivalence and bounded
    /// replacement/cancellation evidence, rather than only timing job construction.
    #[test]
    fn routing_diagnostic_checks_publication_and_bounded_replacement() {
        let artifact = generate("reference-v1", "test").unwrap();
        let report = routing::run(&artifact, environment(), 2).unwrap();
        assert_eq!(report["schema"], "pcbcraft-route-preparation-performance/1");
        assert_eq!(report["iterations"], 2);
        assert_eq!(report["queues"].as_array().unwrap().len(), 2);
        for queue in report["queues"].as_array().unwrap() {
            assert_eq!(queue["running_capacity"], 1);
            assert_eq!(queue["pending_capacity"], 1);
            assert_eq!(queue["replaced"], 30);
            assert_eq!(queue["completed"], 1);
        }
        for id in ["route.context_capture", "route.request_capture", "route.atomic_publish", "route.cancel_acknowledgement", "route.queue_replace"] {
            assert!(report["metrics"].as_array().unwrap().iter().any(|m| m["id"] == id));
        }
    }

    /// Walkaround diagnostics time complete plans over real airwires, reproduce them exactly
    /// and commit each through the shared command against the exhaustive pair reference.
    #[test]
    fn walkaround_diagnostic_reproduces_and_commits_its_plans() {
        let artifact = generate("reference-v1", "test").unwrap();
        let report = walkaround::run(&artifact, environment(), 2).unwrap();
        assert_eq!(report["schema"], "pcbcraft-walkaround-performance/1");
        let outcomes = report["outcomes"].as_array().unwrap();
        assert!(outcomes.iter().any(|o| o["case"] == "airwire.1" && o["outcome"]["kind"] == "reached"), "{outcomes:?}");
        // Airwire 0 starts on a legacy marker without conductive pad geometry. It cannot
        // lend a net to an anonymous route; keep that blocked outcome in the measurements.
        assert!(outcomes.iter().any(|o| o["case"] == "airwire.0" && o["outcome"]["kind"] == "blocked"));
        for id in ["walkaround.prepare", "walkaround.plan.all", "walkaround.plan.channel"] {
            let metric = report["metrics"].as_array().unwrap().iter().find(|m| m["id"] == id).unwrap();
            assert_eq!(metric["samples_ms"].as_array().unwrap().len(), 2);
        }
    }

    /// A shortened idle-only trace must not produce successful evidence under the standard
    /// route/reversal/layer/cancel/edit identity. Custom trace identities keep their old behavior.
    #[test]
    fn standard_trace_identity_rejects_unrelated_steps() {
        let mut artifact: serde_json::Value = serde_json::from_str(&generate("reference-v1", "test").unwrap()).unwrap();
        artifact["trace"] = json!([artifact["trace"][14].clone()]);
        assert!(run(&artifact.to_string(), environment(), 1).unwrap_err().contains("standard trace ID"));
        artifact["trace_id"] = json!("custom-idle-v1");
        assert!(run(&artifact.to_string(), environment(), 1).is_ok());
    }

    /// The oracle must catch omitted findings and wrong contact, clearance and conflicting-net
    /// flags, independently of the broad-phase candidate-completeness assertion.
    #[test]
    fn exhaustive_probe_guard_rejects_corrupted_decisions() {
        let artifact: Artifact = serde_json::from_str(&generate("reference-v1", "test").unwrap()).unwrap();
        let mut session = Session::default();
        session.open_snapshot(decode_packed(&artifact.project).unwrap().project);
        for rule in [0, DEFAULT_CLEARANCE_NM] {
            let query = session.clearance_query(artifact.board, rule).unwrap();
            let object = &query.objects()[0];
            let actual = query.probe(&object.contour, &object.layers, None).unwrap();
            assert!(verify_probe(&query, &object.contour, &object.layers, &actual).is_ok());
            let index = actual.decisions.iter().position(|d| d.touches || d.clearance_violation).unwrap();
            let mut omitted = actual.clone();
            omitted.decisions.remove(index);
            assert!(verify_probe(&query, &object.contour, &object.layers, &omitted).is_err());
            for flag in 0..3 {
                let mut wrong = actual.clone();
                let decision = &mut wrong.decisions[index];
                match flag {
                    0 => decision.touches = !decision.touches,
                    1 => decision.clearance_violation = !decision.clearance_violation,
                    _ => decision.conflicting_nets = !decision.conflicting_nets,
                }
                assert!(verify_probe(&query, &object.contour, &object.layers, &wrong).is_err());
            }
        }
    }

    /// Multi-row placement must finish before wiring; otherwise automatic wire healing can
    /// make a later explicit connection redundant and prevent dense artifacts from generating.
    #[test]
    fn dense_recipe_encodes_supported_counts() {
        let artifact: Artifact = serde_json::from_str(&generate("dense-v1", "test").unwrap()).unwrap();
        let project = decode_packed(&artifact.project).unwrap().project;
        let board = project.board_view(artifact.board).unwrap();
        assert_eq!(project.symbols().len(), 128);
        assert_eq!(board.tracks().len(), 1008);
        assert_eq!(board.vias().len(), 112);
    }

    /// New recipes must round-trip through production codecs and exercise real supported
    /// sheet ownership and crowded branch copper rather than only changing workload labels.
    #[test]
    fn branch_and_hierarchy_recipes_have_their_declared_geometry() {
        let channels: Artifact = serde_json::from_str(&generate("channels-v1", "test").unwrap()).unwrap();
        let project = decode_packed(&channels.project).unwrap().project;
        let board = project.board_view(channels.board).unwrap();
        assert_eq!(board.tracks().len(), 410);
        let hierarchy: Artifact = serde_json::from_str(&generate("hierarchy-v1", "test").unwrap()).unwrap();
        let project = decode_packed(&hierarchy.project).unwrap().project;
        assert_eq!(project.sheets().len(), 64);
        assert_eq!(project.all_symbols().count(), 64);
        assert_eq!(project.sheets().filter(|sheet| project.parent_sheet(sheet.target).is_some()).count(), 63);
        assert!(!project.electrical_connectivity().nets.is_empty());
    }

    /// The BGA recipe places one array at the pad, terminal and artwork limits next to the
    /// reference board, and a run reports every timed BGA operation.
    #[test]
    fn bga_recipe_places_the_full_array_and_times_each_operation() {
        let artifact_json = generate("bga-v1", "test").unwrap();
        let artifact: Artifact = serde_json::from_str(&artifact_json).unwrap();
        let project = decode_packed(&artifact.project).unwrap().project;
        let board = project.board_view(artifact.board).unwrap();
        assert_eq!(board.footprints().count(), 9);
        assert_eq!(board.tracks().len(), 60);
        assert_eq!(project.all_symbols().map(|symbol| symbol.pins().len()).sum::<usize>(), 16 + 1024);
        let report = serde_json::to_value(run(&artifact_json, environment(), 1).unwrap()).unwrap();
        let ids: BTreeSet<_> = report["metrics"].as_array().unwrap().iter().filter_map(|metric| metric["id"].as_str()).collect();
        for id in [
            "bga.library_load",
            "bga.place_part",
            "bga.place_units",
            "bga.place_footprint",
            "bga.baseline",
            "bga.encode_packed",
            "bga.decode_packed",
            "bga.check_design",
        ] {
            assert!(ids.contains(id), "{id} missing from {ids:?}");
        }
    }

    /// The envelope recipe builds a board at the documented track, via and 1,024-pad footprint
    /// limits through shared commands, stays within every native storage bound, and reopens with
    /// all counts and the front/back layer split intact. Seeded geometry and counts are
    /// deterministic while document UUIDs are random, so the SHA-256 checks verify round-trip
    /// byte stability across save, reopen and re-encode.
    #[test]
    fn envelope_recipe_generates_saves_reopens_and_keeps_stable_bytes() {
        use pcbcraft_engine::{
            board::{
                setup::{LayerPurpose, Side},
                track::{MAX_TRACKS, MAX_VIAS},
            },
            persistence::{MAX_ARCHIVE_BYTES, MAX_DOCUMENT_BYTES, MAX_DOCUMENTS_BYTES, decode_documents, encode_documents, encode_packed},
        };

        let artifact_json = generate("envelope-v1", "test").unwrap();
        let artifact = load_artifact(&artifact_json).unwrap();
        assert_eq!(artifact.recipe, "envelope-v1");
        assert_eq!(artifact.trace_id, replay::ENVELOPE_TRACE_ID);
        assert_eq!(artifact.seed, 237_240);
        assert_eq!(artifact.project_sha256, digest(&artifact.project));
        assert!(artifact.project.len() <= MAX_ARCHIVE_BYTES, "{} bytes", artifact.project.len());

        let reopened = decode_packed(&artifact.project).unwrap().project;
        let board = reopened.board_view(artifact.board).unwrap();
        assert_eq!(reopened.sheets().len(), 1);
        assert_eq!(reopened.components().count(), envelope::FOOTPRINTS);
        assert_eq!(reopened.all_symbols().count(), envelope::DISCRETE_PARTS as usize + envelope::BGA_UNITS);
        assert_eq!(board.footprints().count(), envelope::FOOTPRINTS);
        assert_eq!(board.tracks().len(), MAX_TRACKS);
        assert_eq!(board.vias().len(), MAX_VIAS);
        assert_eq!(board.footprints().map(|footprint| footprint.pads.len()).max(), Some(envelope::BGA_PADS));
        assert_eq!(
            board.footprints().map(|footprint| footprint.pads.len()).sum::<usize>(),
            envelope::DISCRETE_PARTS as usize * 2 + envelope::BGA_PADS
        );

        let setup = board.setup().unwrap();
        let front = setup.layers().iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Front)).unwrap().id;
        let back = setup.layers().iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Back)).unwrap().id;
        assert_eq!(board.tracks().iter().filter(|track| track.layer == front).count(), MAX_TRACKS / 2);
        assert_eq!(board.tracks().iter().filter(|track| track.layer == back).count(), MAX_TRACKS / 2);

        let reencoded_packed = encode_packed(reopened.clone()).unwrap();
        assert_eq!(digest(&reencoded_packed), artifact.project_sha256);
        assert_eq!(reencoded_packed, artifact.project);

        let documents = encode_documents(reopened).unwrap();
        let total_bytes: usize = documents.values().map(Vec::len).sum();
        assert!(total_bytes <= MAX_DOCUMENTS_BYTES, "{total_bytes} bytes");
        for (path, bytes) in &documents {
            assert!(bytes.len() <= MAX_DOCUMENT_BYTES, "{path}: {} bytes", bytes.len());
        }
        let expected_digests: BTreeMap<_, _> = documents.iter().map(|(path, bytes)| (path.clone(), digest(bytes))).collect();
        let reopened_documents = decode_documents(&documents).unwrap();
        let reencoded_documents = encode_documents(reopened_documents).unwrap();
        let actual_digests: BTreeMap<_, _> = reencoded_documents.iter().map(|(path, bytes)| (path.clone(), digest(bytes))).collect();
        assert_eq!(actual_digests, expected_digests);
    }

    /// The suite reports p50/p95 for every budgeted action on a command-generated fixture,
    /// times the save boundary, and gives each action the verdict its own budget implies:
    /// only open targets report no budget, and both budgeted rows say they are CPU proxies.
    #[test]
    fn budget_suite_reports_each_action_against_its_budget() {
        use budget::BUDGETS;
        let artifact = generate("reference-v1", "test").unwrap();
        let report = budget::suite(&artifact, environment(), 2).unwrap();
        assert_eq!(report["schema"], budget::SCHEMA);
        assert_eq!(report["artifact_sha256"], digest(artifact.as_bytes()));
        let actions = report["actions"].as_array().unwrap();
        assert_eq!(actions.len(), BUDGETS.len());
        for (row, budget) in actions.iter().zip(BUDGETS) {
            assert_eq!(row["action"], budget.action);
            let p50 = row["p50_ms"].as_f64().unwrap();
            let p95 = row["p95_ms"].as_f64().unwrap();
            assert!(p50 <= p95, "{}: p50 {p50} above p95 {p95}", budget.action);
            assert!(row["samples"].as_u64().unwrap() >= 2, "{}", budget.action);
            assert_eq!(row["budget_p95_ms"].as_f64(), budget.p95_ms);
            assert_eq!(row["budget_basis"], budget.basis);
        }
        let row = |action: &str| actions.iter().find(|row| row["action"] == action).unwrap();
        for action in ["open", "save", "drc", "connectivity"] {
            assert_eq!(row(action)["verdict"], "no_budget", "{action}");
            assert_eq!(row(action)["budget_p95_ms"], serde_json::Value::Null, "{action}");
        }
        for (action, limit) in [("move_commit", 100.0), ("routing_input", 4.0)] {
            let p95 = row(action)["p95_ms"].as_f64().unwrap();
            let expected = if p95 < limit { "measured_pass" } else { "measured_miss" };
            assert_eq!(row(action)["verdict"], expected, "{action}: p95 {p95}");
            assert!(row(action)["budget_basis"].as_str().unwrap().contains("proxy"), "{action}");
        }
        assert_eq!(row("routing_input")["samples"], 12, "six route pointer moves per iteration");
        let unmeasured: Vec<_> = report["unmeasured"].as_array().unwrap().iter().map(|item| item.as_str().unwrap()).collect();
        for prefix in ["memory", "multi-core speedup of DRC, pour fill and connectivity", "window routing input", "valid visible preview"] {
            assert!(unmeasured.iter().any(|item| item.starts_with(prefix)), "{prefix} missing from {unmeasured:?}");
        }
    }

    /// A budget decides by nearest-rank p95 and is strict: p95 equal to the budget is a miss.
    /// An absent boundary stays unmeasured even with a budget, and an action without a target
    /// reports quantiles but no pass or miss.
    #[test]
    fn budget_assessment_uses_p95_and_never_passes_missing_boundaries() {
        use budget::{Boundary, Budget, Verdict, assess};
        let samples: Vec<f64> = (1..=20).map(f64::from).collect();
        let metrics = vec![
            Metric::new("one", samples.clone()),
            Metric::new("replay.reverse.0.ui", vec![1.0, 2.0]),
            Metric::new("replay.reverse.1.ui", vec![3.0, 40.0]),
            Metric::new("replay.reverse.1.tessellate", vec![500.0, 500.0]),
        ];
        let budgets = [
            Budget { action: "below", boundary: Boundary::Metric("one"), p95_ms: Some(19.1), basis: "test" },
            Budget { action: "equal", boundary: Boundary::Metric("one"), p95_ms: Some(19.0), basis: "test" },
            Budget { action: "above", boundary: Boundary::Metric("one"), p95_ms: Some(18.9), basis: "test" },
            Budget { action: "absent", boundary: Boundary::Metric("missing"), p95_ms: Some(1e9), basis: "test" },
            Budget { action: "open", boundary: Boundary::Metric("one"), p95_ms: None, basis: "no target yet" },
            Budget { action: "pooled", boundary: Boundary::Pooled { prefix: "replay.reverse.", suffix: ".ui" }, p95_ms: Some(16.7), basis: "test" },
        ];
        let rows = assess(&budgets, &metrics);
        let verdicts: Vec<_> = rows.iter().map(|row| row.verdict).collect();
        assert_eq!(
            verdicts,
            [Verdict::MeasuredPass, Verdict::MeasuredMiss, Verdict::MeasuredMiss, Verdict::Unmeasured, Verdict::NoBudget, Verdict::MeasuredMiss]
        );
        assert_eq!((rows[1].p50_ms, rows[1].p95_ms), (Some(10.0), Some(19.0)));
        assert_eq!((rows[3].samples, rows[3].p95_ms), (0, None));
        assert_eq!((rows[4].budget_basis, rows[4].p95_ms), ("no target yet", Some(19.0)));
        assert_eq!((rows[5].samples, rows[5].p50_ms, rows[5].p95_ms), (4, Some(2.0), Some(40.0)));
    }

    /// Idle pointer input has no active route reversal, so `routing_input` must stay
    /// `unmeasured` regardless of what step ID the trace assigns to it (including `reverse.0`
    /// and `route_reversal`).
    #[test]
    fn budget_routing_input_stays_unmeasured_for_idle_steps_even_with_reverse_id() {
        let base = generate("reference-v1", "test").unwrap();
        for step_id in ["idle", "reverse.0", "route_reversal"] {
            let mut artifact: serde_json::Value = serde_json::from_str(&base).unwrap();
            artifact["trace_id"] = json!("custom-idle-v1");
            artifact["trace"] = json!([{
                "id": step_id,
                "action": {"kind": "pointer", "at": {"x_nm": 0, "y_nm": -5_080_000}, "pressed": null},
                "routing_after": false,
            }]);
            let report = budget::suite(&artifact.to_string(), environment(), 1).unwrap();
            let row = report["actions"].as_array().unwrap().iter().find(|row| row["action"] == "routing_input").unwrap();
            assert_eq!(row["verdict"], "unmeasured", "step id {step_id}: {row}");
            assert_eq!(row["samples"], 0, "step id {step_id}: {row}");
            assert_eq!(row["p50_ms"], serde_json::Value::Null, "step id {step_id}: {row}");
            assert_eq!(row["p95_ms"], serde_json::Value::Null, "step id {step_id}: {row}");
        }
    }

    /// Build a minimal stored-mode ZIP archive with deterministic headers for repacking tests.
    fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        fn crc32(bytes: &[u8]) -> u32 {
            let mut crc = 0xFFFF_FFFFu32;
            for &byte in bytes {
                crc ^= u32::from(byte);
                for _ in 0..8 {
                    crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
                }
            }
            !crc
        }
        let mut out = Vec::new();
        let mut directory = Vec::new();
        for &(name, payload) in entries {
            let offset = u32::try_from(out.len()).unwrap();
            let crc = crc32(payload);
            let size = u32::try_from(payload.len()).unwrap();
            let name_bytes = name.as_bytes();
            let name_len = u16::try_from(name_bytes.len()).unwrap();
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0x0021u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&name_len.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(payload);

            directory.extend_from_slice(b"PK\x01\x02");
            directory.extend_from_slice(&20u16.to_le_bytes());
            directory.extend_from_slice(&20u16.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0x0021u16.to_le_bytes());
            directory.extend_from_slice(&crc.to_le_bytes());
            directory.extend_from_slice(&size.to_le_bytes());
            directory.extend_from_slice(&size.to_le_bytes());
            directory.extend_from_slice(&name_len.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0u32.to_le_bytes());
            directory.extend_from_slice(&offset.to_le_bytes());
            directory.extend_from_slice(name_bytes);
        }
        let cd_offset = u32::try_from(out.len()).unwrap();
        let cd_size = u32::try_from(directory.len()).unwrap();
        let count = u16::try_from(entries.len()).unwrap();
        out.extend_from_slice(&directory);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    /// Repacking a valid fixture in stored ZIP mode changes container bytes without changing
    /// project contents: `budget::suite` must still produce a report and retain the original
    /// input archive hash.
    #[test]
    fn budget_suite_accepts_repacked_stored_archive_and_retains_input_hash() {
        let base_json = generate("reference-v1", "test").unwrap();
        let original = load_artifact(&base_json).unwrap();
        let decoded = decode_packed(&original.project).unwrap();
        let parts: Vec<_> =
            decoded.documents.iter().map(|(path, bytes)| json!({"path": path, "size_bytes": bytes.len(), "sha256": digest(bytes)})).collect();
        let manifest = serde_json::to_vec(&json!({"format": "pcbcraft-container/3", "parts": parts, "assets": []})).unwrap();
        let mut entries: Vec<(&str, &[u8])> = decoded.documents.iter().map(|(path, bytes)| (path.as_str(), bytes.as_slice())).collect();
        entries.push(("manifest.json", manifest.as_slice()));
        let repacked = stored_zip(&entries);
        assert_ne!(repacked, original.project, "stored-mode archive bytes must differ from deflated output");
        let repacked_sha = digest(&repacked);
        assert_ne!(repacked_sha, original.project_sha256);

        let mut artifact: serde_json::Value = serde_json::from_str(&base_json).unwrap();
        artifact["project"] = json!(repacked);
        artifact["project_sha256"] = json!(repacked_sha);
        let report = budget::suite(&artifact.to_string(), environment(), 1).unwrap();
        assert_eq!(report["project_sha256"], repacked_sha);
        let actions = report["actions"].as_array().unwrap();
        assert_eq!(actions.len(), budget::BUDGETS.len());
        let save = actions.iter().find(|row| row["action"] == "save").unwrap();
        assert_eq!(save["samples"], 1);
        assert_eq!(save["verdict"], "no_budget");
    }

    /// Tampering with the envelope trace under its versioned ID must be rejected by `load_artifact`.
    #[test]
    fn envelope_trace_identity_rejects_unrelated_steps() {
        let mut artifact: serde_json::Value = serde_json::from_str(&generate("reference-v1", "test").unwrap()).unwrap();
        artifact["trace_id"] = json!(replay::ENVELOPE_TRACE_ID);
        let err = load_artifact(&artifact.to_string()).err().unwrap();
        assert!(err.contains("envelope trace ID"), "{err}");
    }

    /// The bounded pair oracle must match valid candidate pairs and reject omitted or altered findings.
    #[test]
    fn bounded_pair_oracle_accepts_valid_pairs_and_rejects_corrupted_findings() {
        let artifact = load_artifact(&generate("reference-v1", "test").unwrap()).unwrap();
        let mut session = Session::default();
        session.open_snapshot(decode_packed(&artifact.project).unwrap().project);
        let query = session.clearance_query(artifact.board, DEFAULT_CLEARANCE_NM).unwrap();
        let pairs = query.pairs();
        assert!(verify_pairs_bounded(&query, &pairs).is_ok());
        let index = pairs.decisions.iter().position(|d| d.touches || d.clearance_violation).unwrap();
        let mut omitted = pairs.clone();
        omitted.decisions.remove(index);
        assert!(verify_pairs_bounded(&query, &omitted).is_err());
        let mut flipped = pairs;
        flipped.decisions[index].clearance_violation = !flipped.decisions[index].clearance_violation;
        assert!(verify_pairs_bounded(&query, &flipped).is_err());
    }

    /// Corrupt archives, unsupported recipes and invalid sample/environment metadata must
    /// fail before timings can be mistaken for baseline evidence.
    #[test]
    fn rejects_invalid_evidence() {
        assert!(generate("unknown", "test").is_err());
        let artifact = generate("reference-v1", "test").unwrap();
        let mut corrupt: serde_json::Value = serde_json::from_str(&artifact).unwrap();
        corrupt["project"][0] = json!(0);
        assert!(run(&corrupt.to_string(), environment(), 1).is_err());
        assert!(run(&artifact, environment(), 0).is_err());
        let mut unlabeled = environment();
        unlabeled.hardware.clear();
        assert!(run(&artifact, unlabeled, 1).is_err());
    }

    /// ERC diagnostics time first and repeat shared-registry runs over a saved artifact while
    /// verifying deterministic output, exact totals and input validation outside the timers.
    #[test]
    fn erc_diagnostic_records_timings_and_preserves_exact_totals() {
        let artifact = generate("reference-v1", "test").unwrap();
        assert!(erc::run(&artifact, environment(), 0).is_err());
        assert!(erc::run(&artifact, environment(), 1001).is_err());
        let mut unlabeled = environment();
        unlabeled.hardware.clear();
        assert!(erc::run(&artifact, unlabeled, 1).is_err());

        let report = erc::run(&artifact, environment(), 2).unwrap();
        assert_eq!(report["schema"], "pcbcraft-erc-performance/1");
        assert_eq!(report["iterations"], 2);
        assert_eq!(report["recipe"], "reference-v1");
        assert_eq!(report["geometry"]["sheets"], 1);
        assert_eq!(report["geometry"]["symbols"], 8);
        assert_eq!(report["geometry"]["components"], 8);
        assert_eq!(report["geometry"]["max_net_pins"], 8);
        assert_eq!(report["erc_summary"]["total_findings"], 8);
        assert_eq!(report["erc_summary"]["error_count"], 0);
        assert_eq!(report["erc_summary"]["truncated"], false);
        let rules = report["erc_summary"]["rules"].as_array().unwrap();
        assert_eq!(rules.len(), pcbcraft_engine::erc::rules().len());
        assert_eq!(rules[0]["rule"], "no_connect");
        assert_eq!(rules[0]["total_findings"], 8);
        assert_eq!(rules[0]["detailed_findings"], 8);
        assert_eq!(rules[0]["truncated"], false);
        for id in ["erc.decode_cold", "erc.run_cold", "erc.run_warm"] {
            let metric = report["metrics"].as_array().unwrap().iter().find(|m| m["id"] == id).unwrap();
            assert_eq!(metric["samples_ms"].as_array().unwrap().len(), 2);
        }
    }

    /// ERC diagnostics preserve exact totals, truncation flags and byte-identical JSON when
    /// unconnected-pin findings exceed the 256-item detailed listing cap.
    #[test]
    fn erc_diagnostic_preserves_exact_totals_under_truncation() {
        let mut artifact = load_artifact(&generate("reference-v1", "test").unwrap()).unwrap();
        let mut author = Session::default();
        author.open_snapshot(decode_packed(&artifact.project).unwrap().project);
        let sheet = author.project().unwrap().sheet_target();
        let copied = {
            let project = author.project().unwrap();
            let items = pcbcraft_engine::selection::Selection {
                symbols: project.symbols().iter().map(|symbol| symbol.id()).collect(),
                wires: project.wires().iter().map(|wire| wire.id()).collect(),
                ..pcbcraft_engine::selection::Selection::default()
            };
            let reply = author.execute(pcbcraft_engine::clipboard::COPY, &json!({"items": items, "expected_revision": author.revision()})).unwrap();
            reply["clipboard"].as_str().unwrap().to_owned()
        };
        for row in 1..35i64 {
            let params = json!({"text": copied, "sheet": sheet.id().to_string(), "x_nm": 0, "y_nm": row * 12_700_000});
            fixture::apply(&mut author, pcbcraft_engine::clipboard::PASTE, params).unwrap();
        }
        artifact.project = pcbcraft_engine::persistence::encode_packed(author.snapshot().unwrap()).unwrap();
        artifact.project_sha256 = digest(&artifact.project);
        artifact.recipe = "reference-v1-erc-truncated".into();

        let report = erc::run(&serde_json::to_string(&artifact).unwrap(), environment(), 2).unwrap();
        assert_eq!(report["schema"], "pcbcraft-erc-performance/1");
        assert_eq!(report["geometry"]["symbols"], 280);
        assert_eq!(report["geometry"]["components"], 280);
        assert_eq!(report["erc_summary"]["total_findings"], 280);
        assert_eq!(report["erc_summary"]["error_count"], 0);
        assert_eq!(report["erc_summary"]["truncated"], true);
        let rules = report["erc_summary"]["rules"].as_array().unwrap();
        assert_eq!(rules.len(), pcbcraft_engine::erc::rules().len());
        assert_eq!(rules[0]["rule"], "no_connect");
        assert_eq!(rules[0]["total_findings"], 280);
        assert_eq!(rules[0]["detailed_findings"], 256);
        assert_eq!(rules[0]["truncated"], true);
        for id in ["erc.decode_cold", "erc.run_cold", "erc.run_warm"] {
            let metric = report["metrics"].as_array().unwrap().iter().find(|m| m["id"] == id).unwrap();
            assert_eq!(metric["samples_ms"].as_array().unwrap().len(), 2);
        }
    }

    /// Two separate generations differ only in identities: both reports carry the same geometry
    /// digest. The ordinary replay accepts the artifact, and other artifacts are refused.
    #[test]
    fn curved_outline_fixture_repeats_its_geometry_and_reports_each_cost() {
        let artifacts = [0, 1].map(|_| generate(curved_outline::RECIPE, "test").unwrap());
        assert_ne!(artifacts[0], artifacts[1]);
        let reports = [0, 1].map(|index| curved_outline::run(&artifacts[index], environment(), 2).unwrap());
        for report in &reports {
            // A new digest means different geometry, which needs a new recipe version.
            assert_eq!(report["geometry_sha256"], "5942bce34609f6376d329de54ab41c5e3302afa77a8da6dc612cda91197195c7");
        }
        assert_eq!(reports[0]["geometry"], reports[1]["geometry"]);
        let report = &reports[0];
        assert_eq!(report["schema"], "pcbcraft-curved-outline-performance/1");
        assert_eq!((&report["geometry"]["outer_arcs"], &report["geometry"]["cutouts"]), (&json!(256), &json!(8)));
        assert_eq!(report["geometry"]["cutout_arcs"], 136);
        assert_eq!(report["geometry"]["outer_joints"], json!({"smooth":190,"cusp":62,"right_angle":4,"other":0}));
        for (id, count) in [("outline.bounds", 2), ("outline.select_edge", 8), ("outline.local_edit", 2)] {
            let metric = report["metrics"].as_array().unwrap().iter().find(|m| m["id"] == id).unwrap();
            assert_eq!(metric["samples_ms"].as_array().unwrap().len(), count, "{id}");
        }

        assert_eq!(run(&artifacts[0], environment(), 1).unwrap().geometry["tracks"], 60);
        assert!(curved_outline::run(&artifacts[0], environment(), 0).is_err());
        let reference = generate("reference-v1", "test").unwrap();
        assert!(curved_outline::run(&reference, environment(), 1).unwrap_err().contains(curved_outline::RECIPE));
        let mut altered = load_artifact(&reference).unwrap();
        altered.recipe = curved_outline::RECIPE.into();
        assert!(curved_outline::run(&serde_json::to_string(&altered).unwrap(), environment(), 1).unwrap_err().contains("differs"));
    }

    /// Deferred live `pcb.merge_tracks` on `envelope-v1` (65,536 tracks, 32,768 selected)
    /// runs under `performance::` in CI, cancels and rejects stale revisions mid-flight,
    /// and completes preview and full apply in one undo step.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn deferred_merge_tracks_on_envelope_v1_cancels_rejects_stale_and_applies() {
        crate::live_control::verify_envelope_v1_deferred_merge();
    }

    /// Native desktop worker timing for deferred `pcb.merge_tracks` on `envelope-v1`
    /// (65,536 tracks, 32,768 selected), reporting editor-thread admission and completion
    /// separately for preview and apply.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn merge_timing_native_envelope_v1() {
        crate::live_control::measure_envelope_v1_native_merge();
    }

    /// Parallel scaling harness verifies byte-equal DRC JSON and identical copper/ratsnest
    /// results across thread counts without inventing pour measurements on unzoned fixtures.
    #[test]
    fn parallel_harness_verifies_identical_results_and_reports_speedup() {
        let artifact = generate("reference-v1", "test").unwrap();
        let report = parallel::run(&artifact, environment(), 2, 8).unwrap();
        assert_eq!(report["schema"], parallel::SCHEMA);
        assert_eq!(report["requested_threads"], 8);
        assert_eq!(report["pour_fill"]["status"], "no_authored_zones");
        let scaling = report["scaling"].as_array().unwrap();
        assert_eq!(scaling.len(), 3);
        for row in scaling {
            assert_eq!(row["identical_results"], true);
            assert!(row["target_speedup"].is_null(), "the reference recipe does not have an eight-core target");
        }
        assert_eq!(parallel::run(&artifact, environment(), 0, 8), Err("parallel iterations must be between 1 and 1000".into()));
        for threads in [0, 257] {
            assert_eq!(parallel::run(&artifact, environment(), 1, threads), Err("parallel thread count must be between 1 and 256".into()));
        }
    }

    /// Extend `reference-v1` with a board outline and one front copper zone over the
    /// discrete footprints so parallel tests exercise cold pour and cold copper scaling.
    fn zoned_reference() -> String {
        use pcbcraft_engine::board::{
            drawing::ADD_DRAWING,
            setup::{LayerPurpose, Side},
            zones::ADD_ZONE,
        };
        let mut artifact = load_artifact(&generate("reference-v1", "test").unwrap()).unwrap();
        let mut author = Session::default();
        author.open_snapshot(decode_packed(&artifact.project).unwrap().project);
        let (outline, front_copper, anchor) = {
            let project = author.project().unwrap();
            let view = project.board_view(artifact.board).unwrap();
            let layers = view.layers();
            let outline = layers.iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
            let front_copper = layers.iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Front)).unwrap().id;
            let nets = project.inspect_net_registry().unwrap();
            let anchor = nets["nets"][0]["anchor"].clone();
            (outline, front_copper, anchor)
        };
        let board = artifact.board.board;
        let outline_points = [(-10, -10), (130, -10), (130, 50), (-10, 50)].map(|(x, y)| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 });
        fixture::apply(&mut author, ADD_DRAWING, json!({"board":board,"layer":outline,"points":outline_points,"closed":true})).unwrap();
        let zone_points = [(-4, -4), (24, -4), (24, 6), (-4, 6)].map(|(x, y)| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 });
        let target = json!({"kind":"derived","anchor":anchor});
        fixture::apply(&mut author, ADD_ZONE, json!({"board":board,"layer":front_copper,"points":zone_points,"target":target})).unwrap();
        artifact.project = pcbcraft_engine::persistence::encode_packed(author.snapshot().unwrap()).unwrap();
        artifact.project_sha256 = digest(&artifact.project);
        artifact.recipe = "reference-v1-zoned".into();
        serde_json::to_string(&artifact).unwrap()
    }

    /// Parallel scaling harness measures cold pour, cold copper/ratsnest connectivity and
    /// warm DRC on zoned fixtures without letting a warmed fill cache short-circuit copper.
    #[test]
    fn parallel_harness_measures_cold_pour_and_cold_copper_on_zoned_fixture() {
        let artifact_json = zoned_reference();
        let artifact = load_artifact(&artifact_json).unwrap();
        let project = decode_packed(&artifact.project).unwrap().project;
        let view = project.board_view(artifact.board).unwrap();
        assert!(view.filled_zones().is_none(), "zoned fixture must decode with a cold fill slot");
        let cold_copper = view.copper_with_workers(1).unwrap();
        assert_eq!(view.copper_with_workers(4).unwrap(), cold_copper);
        let fill = view.fill_for_check_with_workers(1).unwrap();
        assert!(fill.zones.iter().any(|zone| !zone.islands.is_empty()), "zoned fixture must produce copper fill");
        assert_ne!(fill.copper, cold_copper, "zoned fixture must distinguish cold copper from filled copper");

        let report = parallel::run(&artifact_json, environment(), 2, 4).unwrap();
        assert_eq!(report["schema"], "pcbcraft-parallel-performance/1");
        assert_eq!(report["schema"], parallel::SCHEMA);
        assert_eq!(report["geometry"]["zones"], 1);
        assert_eq!(report["requested_threads"], 4);
        assert_eq!(report["pour_fill"]["status"], "measured");
        let scaling = report["scaling"].as_array().unwrap();
        let operations: Vec<_> = scaling.iter().map(|row| row["operation"].as_str().unwrap()).collect();
        assert_eq!(operations, vec!["drc", "connectivity.copper", "connectivity.ratsnest", "pour"]);
        for row in scaling {
            assert_eq!(row["identical_results"], true);
            assert!(row["target_speedup"].is_null());
        }
        let metrics = report["metrics"].as_array().unwrap();
        for operation in ["drc", "connectivity.copper", "connectivity.ratsnest", "pour"] {
            for arm in ["1_thread", "multi_thread"] {
                let id = format!("{operation}.{arm}");
                let metric = metrics.iter().find(|metric| metric["id"] == id).unwrap_or_else(|| panic!("missing metric {id}"));
                assert_eq!(metric["samples_ms"].as_array().unwrap().len(), 2, "expected two samples for {id}");
            }
        }
    }

    /// Envelope-board 8-thread vs 1-thread scaling check; run in release mode to measure
    /// wall-clock speedup on the target host without gating debug CI.
    #[test]
    #[ignore = "envelope-v1 multi-core scaling benchmark; run in release mode"]
    fn envelope_parallel_drc_and_connectivity_scaling() {
        let artifact = generate("envelope-pour-v1", "release measurement").unwrap();
        let env = Environment {
            revision: std::env::var("PERF_REVISION").unwrap_or_else(|_| "unknown".into()),
            hardware: std::env::var("PERF_HOST").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "unknown".into()),
            os: std::env::consts::OS.into(),
            runtime: "native".into(),
            compiler: "unknown".into(),
            profile: if cfg!(debug_assertions) { "debug" } else { "release" }.into(),
            power: "unknown".into(),
            notes: String::new(),
        };
        let report = parallel::run(&artifact, env, 3, 8).unwrap();
        println!("{report}");
        assert_eq!(report["schema"], parallel::SCHEMA);
        assert_eq!(report["pour_fill"]["status"], "measured");
        assert_eq!(report["scaling"].as_array().unwrap().len(), 4);
        for row in report["scaling"].as_array().unwrap() {
            assert_eq!(row["identical_results"], true);
        }
    }
}
