//! Multi-core scaling diagnostics for read-only DRC and board connectivity.
//!
//! Compares single-threaded (`workers = 1`) and multi-threaded (`workers = threads`) runs on
//! one immutable saved artifact, verifying byte-equal JSON DRC reports and identical copper
//! island / ratsnest outputs outside the timed boundaries. Zoned artifacts also exercise cold pour.

use super::{Environment, Metric, Result, clock_ms, digest, load_artifact};
use pcbcraft_engine::{Session, board::parallel::default_worker_count, persistence::decode_packed};
use serde_json::json;
use std::collections::BTreeMap;

/// Schema identifier for parallel scaling reports.
pub const SCHEMA: &str = "pcbcraft-parallel-performance/1";

/// Target speedup ratio for 8-core vs 1-core runs on an `envelope-v1` board (reported as a
/// target alongside the measured ratio, never assumed).
pub const TARGET_SPEEDUP: f64 = 4.0;

/// Leave ratios undefined when the multi-worker duration is zero or either sample is nonfinite.
fn speedup(single_ms: f64, multi_ms: f64) -> Option<f64> {
    (single_ms.is_finite() && multi_ms.is_finite() && multi_ms > 0.0).then_some(single_ms / multi_ms)
}

/// Reports measured speedup regardless of target eligibility; target fields are populated only when `target_applies` is true.
fn scaling_row(operation: &str, single: &Metric, multi: &Metric, target_applies: bool) -> serde_json::Value {
    let ratio_p50 = speedup(single.p50_ms, multi.p50_ms);
    let ratio_p95 = speedup(single.p95_ms, multi.p95_ms);
    json!({
        "operation": operation,
        "single_p50_ms": single.p50_ms,
        "multi_p50_ms": multi.p50_ms,
        "single_p95_ms": single.p95_ms,
        "multi_p95_ms": multi.p95_ms,
        "speedup_p50": ratio_p50,
        "speedup_p95": ratio_p95,
        "target_speedup": target_applies.then_some(TARGET_SPEEDUP),
        "meets_target_p50": if target_applies { ratio_p50.map(|ratio| ratio >= TARGET_SPEEDUP) } else { None },
        "meets_target_p95": if target_applies { ratio_p95.map(|ratio| ratio >= TARGET_SPEEDUP) } else { None },
        "identical_results": true,
    })
}

/// Reopen identical bytes with fresh fill and geometry caches; time only analytic calculation,
/// not decode, serialization or comparison. Empty/unavailable material is not timing evidence.
fn cold_pour(artifact: &super::Artifact, workers: usize) -> Result<(Vec<u8>, f64)> {
    let project = decode_packed(&artifact.project)?.project;
    let view = project.board_view(artifact.board).ok_or("fixture board target does not exist")?;
    if view.filled_zones().is_some() {
        return Err("expected a cold fill slot".into());
    }
    let start = clock_ms();
    let fill = view.fill_for_check_with_workers(workers)?;
    let elapsed = clock_ms() - start;
    if fill.zones.iter().all(|zone| zone.islands.is_empty()) {
        return Err("cold pour produced no material".into());
    }
    Ok((fill.comparison_bytes()?, elapsed))
}

/// Measure 1-thread vs `threads` DRC, cold pour and board connectivity on one saved artifact, verifying
/// byte-equal DRC JSON and identical copper/ratsnest results on every iteration without
/// mutating the session or undo history.
pub fn run(artifact_json: &str, environment: Environment, iterations: usize, threads: usize) -> Result<serde_json::Value> {
    environment.validate()?;
    if !(1..=1000).contains(&iterations) {
        return Err("parallel iterations must be between 1 and 1000".into());
    }
    if !(1..=256).contains(&threads) {
        return Err("parallel thread count must be between 1 and 256".into());
    }
    let artifact = load_artifact(artifact_json)?;
    let source = decode_packed(&artifact.project)?.project;
    let source_view = source.board_view(artifact.board).ok_or("fixture board target does not exist")?;
    let geometry = json!({
        "symbols": source.all_symbols().count(),
        "sheets": source.sheets().len(),
        "tracks": source_view.tracks().len(),
        "vias": source_view.vias().len(),
        "footprints": source_view.footprints().count(),
        "zones": source_view.zones().len(),
    });
    let params = json!({"board": artifact.board.board});
    let mut samples: BTreeMap<String, Vec<f64>> = BTreeMap::new();

    for iteration in 0..iterations {
        let project = decode_packed(&artifact.project)?.project;
        let mut session = Session::default();
        session.open_snapshot(project.clone());
        let before_revision = session.revision();
        let view = project.board_view(artifact.board).ok_or("fixture board target does not exist")?;
        if view.filled_zones().is_some() {
            return Err("expected a cold fill slot before connectivity scaling".into());
        }
        // Warm the footprint graphics cache outside the timed samples without populating the
        // fill slot, so both copper arms reuse the same cached footprint paths.
        view.copper_with_workers(1)?;
        if view.filled_zones().is_some() {
            return Err("graphics warm-up unexpectedly populated the fill slot".into());
        }

        // Measure copper and ratsnest before warming the fill cache so both arms run island
        // construction with their requested worker counts instead of cloning cached fill.
        // Alternate 1-thread and multi-thread order across iterations to reduce thermal drift.
        let (copper_1, copper_n) = if iteration.is_multiple_of(2) {
            let t0 = clock_ms();
            let c1 = view.copper_with_workers(1)?;
            samples.entry("connectivity.copper.1_thread".into()).or_default().push(clock_ms() - t0);
            let t1 = clock_ms();
            let cn = view.copper_with_workers(threads)?;
            samples.entry("connectivity.copper.multi_thread".into()).or_default().push(clock_ms() - t1);
            (c1, cn)
        } else {
            let t1 = clock_ms();
            let cn = view.copper_with_workers(threads)?;
            samples.entry("connectivity.copper.multi_thread".into()).or_default().push(clock_ms() - t1);
            let t0 = clock_ms();
            let c1 = view.copper_with_workers(1)?;
            samples.entry("connectivity.copper.1_thread".into()).or_default().push(clock_ms() - t0);
            (c1, cn)
        };
        if copper_1 != copper_n {
            return Err("parallel copper connectivity differs from single-threaded result".into());
        }

        let (ratsnest_1, ratsnest_n) = if iteration.is_multiple_of(2) {
            let t0 = clock_ms();
            let n1 = view.ratsnest_with_workers(1)?;
            samples.entry("connectivity.ratsnest.1_thread".into()).or_default().push(clock_ms() - t0);
            let t1 = clock_ms();
            let nn = view.ratsnest_with_workers(threads)?;
            samples.entry("connectivity.ratsnest.multi_thread".into()).or_default().push(clock_ms() - t1);
            (n1, nn)
        } else {
            let t1 = clock_ms();
            let nn = view.ratsnest_with_workers(threads)?;
            samples.entry("connectivity.ratsnest.multi_thread".into()).or_default().push(clock_ms() - t1);
            let t0 = clock_ms();
            let n1 = view.ratsnest_with_workers(1)?;
            samples.entry("connectivity.ratsnest.1_thread".into()).or_default().push(clock_ms() - t0);
            (n1, nn)
        };
        if ratsnest_1 != ratsnest_n {
            return Err("parallel ratsnest differs from single-threaded result".into());
        }
        if view.filled_zones().is_some() {
            return Err("connectivity scaling unexpectedly populated the fill slot".into());
        }

        if !view.zones().is_empty() {
            let arms = [(1, "pour.1_thread"), (threads, "pour.multi_thread")];
            let [a, b] = if iteration.is_multiple_of(2) { arms } else { [arms[1], arms[0]] };
            let (first, elapsed) = cold_pour(&artifact, a.0)?;
            samples.entry(a.1.into()).or_default().push(elapsed);
            let (second, elapsed) = cold_pour(&artifact, b.0)?;
            samples.entry(b.1.into()).or_default().push(elapsed);
            if first != second {
                return Err("parallel cold pour differs from single-threaded fill".into());
            }
            // Both DRC arms see completed material, independent of cold pour arm order.
            view.fill_for_check_with_workers(1)?;
        }

        let (drc_1, drc_n) = if iteration.is_multiple_of(2) {
            let t0 = clock_ms();
            let r1 = session.check_design_with_workers(&params, 1).map_err(|e| e.to_string())?;
            samples.entry("drc.1_thread".into()).or_default().push(clock_ms() - t0);
            let t1 = clock_ms();
            let rn = session.check_design_with_workers(&params, threads).map_err(|e| e.to_string())?;
            samples.entry("drc.multi_thread".into()).or_default().push(clock_ms() - t1);
            (r1, rn)
        } else {
            let t1 = clock_ms();
            let rn = session.check_design_with_workers(&params, threads).map_err(|e| e.to_string())?;
            samples.entry("drc.multi_thread".into()).or_default().push(clock_ms() - t1);
            let t0 = clock_ms();
            let r1 = session.check_design_with_workers(&params, 1).map_err(|e| e.to_string())?;
            samples.entry("drc.1_thread".into()).or_default().push(clock_ms() - t0);
            (r1, rn)
        };
        if serde_json::to_string(&drc_1).map_err(|e| e.to_string())? != serde_json::to_string(&drc_n).map_err(|e| e.to_string())? {
            return Err("parallel DRC report differs from single-threaded report".into());
        }
        if session.revision() != before_revision {
            return Err("parallel DRC changed session revision".into());
        }
    }

    let metrics: Vec<Metric> = samples.into_iter().map(|(id, values)| Metric::new(&id, values)).collect();
    let find = |id: &str| metrics.iter().find(|metric| metric.id == id).ok_or_else(|| format!("missing parallel metric {id}"));
    let available = default_worker_count();
    let target_applies = threads == 8 && available >= 8 && matches!(artifact.recipe.as_str(), "envelope-v1" | "envelope-pour-v1");
    let mut scaling = vec![
        scaling_row("drc", find("drc.1_thread")?, find("drc.multi_thread")?, target_applies),
        scaling_row("connectivity.copper", find("connectivity.copper.1_thread")?, find("connectivity.copper.multi_thread")?, target_applies),
        scaling_row("connectivity.ratsnest", find("connectivity.ratsnest.1_thread")?, find("connectivity.ratsnest.multi_thread")?, target_applies),
    ];

    let pour_status = if source_view.zones().is_empty() {
        "no_authored_zones"
    } else {
        scaling.push(scaling_row("pour", find("pour.1_thread")?, find("pour.multi_thread")?, target_applies));
        "measured"
    };

    Ok(json!({
        "schema": SCHEMA,
        "environment": environment,
        "target": if cfg!(target_arch = "wasm32") { "browser-parallel-cpu" } else { "native-parallel-cpu" },
        "debug_assertions": cfg!(debug_assertions),
        "available_parallelism": available,
        "requested_threads": threads,
        "artifact_sha256": digest(artifact_json.as_bytes()),
        "project_sha256": artifact.project_sha256,
        "recipe": artifact.recipe,
        "iterations": iterations,
        "geometry": geometry,
        "metrics": metrics,
        "scaling": scaling,
        "pour_fill": { "status": pour_status },
        "correctness": "byte-equal DRC JSON, identical copper islands and ratsnest, unchanged revision",
        "unmeasured": [
            "compositor presentation and process memory",
        ],
    }))
}
