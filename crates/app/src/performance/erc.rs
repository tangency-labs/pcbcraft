//! Read-only ERC service-cost diagnostics; these measure CPU check time only and never assert
//! machine-dependent CI timing thresholds.

use super::*;

/// Check the internal consistency of totals and truncation flags in one ERC report.
fn verify_summary(report: &pcbcraft_engine::erc::Report) -> Result<()> {
    let rule_findings: usize = report.rules.iter().map(|rule| rule.total_findings).sum();
    if rule_findings != report.total_findings {
        return Err("ERC report total_findings differed from the sum of per-rule totals".into());
    }
    let rule_errors: usize = report.rules.iter().map(|rule| rule.result.total_errors()).sum();
    if rule_errors != report.total_errors() {
        return Err("ERC report error_count differed from the sum of per-rule errors".into());
    }
    for rule in &report.rules {
        if rule.total_findings != rule.result.total_findings() || rule.truncated != rule.result.truncated() {
            return Err(format!("ERC rule {} summary disagreed with its rule result", rule.rule));
        }
        if let Some(nc) = rule.result.no_connect() {
            let detailed_findings = nc.findings.len() + nc.wire_findings.len();
            let detailed_markers = nc.markers.len() + nc.wire_markers.len();
            if nc.total_findings < detailed_findings || nc.total_markers < detailed_markers || nc.total_errors > nc.total_findings {
                return Err("no_connect totals were inconsistent with detailed lists".into());
            }
            let expected_truncated = nc.total_findings > detailed_findings || nc.total_markers > detailed_markers;
            if nc.truncated != expected_truncated {
                return Err("no_connect truncated flag disagreed with detailed counts".into());
            }
        }
    }
    Ok(())
}

/// Measure shared whole-project ERC (`pcbcraft_engine::erc::run`) over a saved performance
/// artifact twice after each decode. Cold denotes the first run, not a guarantee of empty
/// connectivity caches. Check for byte-identical JSON and consistent totals outside the timers.
pub fn run(artifact_json: &str, environment: Environment, iterations: usize) -> Result<serde_json::Value> {
    environment.validate()?;
    if !(1..=1000).contains(&iterations) {
        return Err("erc iterations must be between 1 and 1000".into());
    }
    let artifact = load_artifact(artifact_json)?;
    let source = decode_packed(&artifact.project)?.project;
    let electrical = source.borrowed_electrical_connectivity();
    let max_net_pins = electrical.nets.iter().map(Vec::len).max().unwrap_or(0);
    let geometry = json!({
        "sheets": source.sheets().len(),
        "symbols": source.all_symbols().count(),
        "components": source.components().count(),
        "nets": electrical.nets.len(),
        "max_net_pins": max_net_pins,
    });

    // Verify determinism and summary invariants outside the timed boundaries.
    let baseline = pcbcraft_engine::erc::run(&source, 0);
    verify_summary(&baseline)?;
    let baseline_bytes = serde_json::to_vec(&baseline).map_err(|e| e.to_string())?;
    let repeat = pcbcraft_engine::erc::run(&source, 0);
    let repeat_bytes = serde_json::to_vec(&repeat).map_err(|e| e.to_string())?;
    if baseline_bytes != repeat_bytes {
        return Err("ERC report was not byte-identical across repeated runs".into());
    }

    let mut samples = BTreeMap::new();
    for _ in 0..iterations {
        let project = timed(&mut samples, "erc.decode_cold", || decode_packed(&artifact.project))?.project;
        let cold = timed(&mut samples, "erc.run_cold", || black_box(pcbcraft_engine::erc::run(&project, 0)));
        let warm = timed(&mut samples, "erc.run_warm", || black_box(pcbcraft_engine::erc::run(&project, 0)));
        if cold.total_findings != baseline.total_findings || cold.total_errors() != baseline.total_errors() {
            return Err("cold ERC totals drifted between iterations".into());
        }
        if warm.total_findings != baseline.total_findings || warm.total_errors() != baseline.total_errors() {
            return Err("warm ERC totals drifted between iterations".into());
        }
        if serde_json::to_vec(&cold).map_err(|e| e.to_string())? != baseline_bytes
            || serde_json::to_vec(&warm).map_err(|e| e.to_string())? != baseline_bytes
        {
            return Err("ERC report bytes drifted between iterations".into());
        }
    }

    let mut rules = Vec::with_capacity(baseline.rules.len());
    for rule in &baseline.rules {
        let mut entry = json!({
            "rule": rule.rule,
            "title": rule.title,
            "total_findings": rule.total_findings,
            "error_count": rule.result.total_errors(),
            "truncated": rule.truncated,
        });
        if let Some(nc) = rule.result.no_connect() {
            entry["detailed_findings"] = json!(nc.findings.len() + nc.wire_findings.len());
            entry["total_markers"] = json!(nc.total_markers);
            entry["detailed_markers"] = json!(nc.markers.len() + nc.wire_markers.len());
        }
        rules.push(entry);
    }

    Ok(json!({
        "schema": "pcbcraft-erc-performance/1",
        "environment": environment,
        "target": if cfg!(target_arch = "wasm32") { "browser-erc-cpu" } else { "native-erc-cpu" },
        "debug_assertions": cfg!(debug_assertions),
        "artifact_sha256": digest(artifact_json.as_bytes()),
        "project_sha256": artifact.project_sha256,
        "recipe": artifact.recipe,
        "iterations": iterations,
        "geometry": geometry,
        "erc_summary": {
            "total_findings": baseline.total_findings,
            "error_count": baseline.total_errors(),
            "truncated": baseline.rules.iter().any(|rule| rule.truncated),
            "rules": rules,
        },
        "metrics": samples.into_iter().map(|(id, values)| Metric::new(&id, values)).collect::<Vec<_>>(),
        "correctness": "byte-identical JSON across first and repeat runs; internal consistency checks on overall totals, per-rule totals and retained no-connect details; read-only snapshot",
        "unmeasured": [
            "compositor presentation",
            "interactive ERC navigator rendering",
            "per-operation allocator counts (whole-process collection is separate)",
        ],
    }))
}
