//! Ephemeral transport for net-filtered browser checks on the shared disposable WASM worker.
//! The foreground never builds or owns the filter graph or match index for these checks.
use super::*;
use crate::persistence::{Documents, DocumentsEncoder, decode_documents};
use sha2::{Digest, Sha256};

/// Distinguish this request from the JSON-only zone fill request on the shared worker entry.
pub const REQUEST_PREFIX: &str = "drc-net-v1:";
const MAX_TRANSPORT_BYTES: usize = 128 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    board: super::super::view::BoardTarget,
    fill_enabled: bool,
    params: Value,
    documents: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    source: String,
    result: Result<Report, String>,
}

fn digest(input: &str) -> String {
    format!("{:x}", Sha256::digest(input.as_bytes()))
}

pub(super) fn request(source: &CheckSource, params: &Value) -> Result<(String, String), String> {
    if !source.fill_current() {
        return Err("Obsolete checker request.".into());
    }
    let view = source.snapshot.board_view(source.target).ok_or("Missing checker source board.")?;
    // Use the existing document vocabulary but leave instance graph validation to the
    // isolated receiver. No transport document is published or adopted by the live session.
    let mut encoder = DocumentsEncoder::for_checker_transport(source.snapshot.clone());
    let documents = loop {
        if let Some(documents) = encoder.step(256)? {
            break documents;
        }
    };
    let documents = documents
        .into_iter()
        .map(|(path, bytes)| String::from_utf8(bytes).map(|text| (path, text)))
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    let input = serde_json::to_string(&Input { board: source.target, fill_enabled: view.zone_fill_enabled(), params: params.clone(), documents })
        .map_err(|e| e.to_string())?;
    if input.len() > MAX_TRANSPORT_BYTES {
        return Err("Checker worker request exceeds its transport bound.".into());
    }
    let identity = digest(&input);
    Ok((format!("{REQUEST_PREFIX}{input}"), identity))
}

/// Run the same report operation as the headless command. On browser cancellation the host
/// terminates this instance, disposing of the graph, geometry and populated index in isolation.
pub fn execute(input: &str) -> String {
    if input.len() > MAX_TRANSPORT_BYTES {
        return String::new();
    }
    let source = digest(input);
    let result = run(input);
    serde_json::to_string(&Response { source, result }).unwrap_or_default()
}

fn run(input: &str) -> Result<Report, String> {
    let input: Input = serde_json::from_str(input).map_err(|e| e.to_string())?;
    let documents: Documents = input.documents.into_iter().map(|(path, text)| (path, text.into_bytes())).collect();
    let mut local = Session::default();
    local.open_snapshot(decode_documents(&documents)?);
    if !input.fill_enabled {
        // The unfill flag is derived state, deliberately absent from native documents.
        local.unfill_zones(&json!({"board":input.board.board})).map_err(|e| e.to_string())?;
    }
    let (view, effective, filter) = local.design_check_inputs(&input.params).map_err(|e| e.to_string())?;
    if view.target != input.board || filter.net.is_none() {
        return Err("Wrong board or missing exact-net filter in checker worker request.".into());
    }
    Ok(view.check_design_resolved(effective, filter))
}

pub(super) fn accept(source: &CheckSource, expected: Option<&str>, response: &str) -> Result<Report, String> {
    if !source.fill_current() || expected.is_none() {
        return Err("Obsolete or unexpected checker worker response.".into());
    }
    if response.len() > MAX_TRANSPORT_BYTES {
        return Err("Checker worker response exceeds its transport bound.".into());
    }
    let response: Response = serde_json::from_str(response).map_err(|e| e.to_string())?;
    if expected != Some(response.source.as_str()) {
        return Err("Foreign checker worker response.".into());
    }
    let report = response.result?;
    if report.rules != source.effective.values
        || report.sources != source.effective.sources
        || report.counts.values().try_fold(0usize, |sum, &count| sum.checked_add(count)) != Some(report.total)
        || report.violations.len() != report.total.min(MAX_LISTED)
        || report.class_rules.as_ref().is_some_and(|context| context.objects.values().any(|&row| row >= context.policies.len()))
    {
        return Err("Invalid checker worker report.".into());
    }
    Ok(report)
}
