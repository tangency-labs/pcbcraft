//! Read-only check that flags pairs of manufacturing outputs made from different coordinate origins.

use super::{OriginRecord, record_schema};
use crate::{
    CommandError, Session,
    board::fabrication::{read_manifest_from_zip, review::connectivity::MAX_TRANSPORT_BYTES},
};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

/// Compare recorded coordinate origins across manufacturing outputs without editing the project.
pub const CHECK_OUTPUT_ORIGINS: &str = "pcb.check_output_origins";
/// Finding code emitted once per pair of outputs made from different origins.
pub const MIXED_ORIGINS_CODE: &str = "mixed_origins";
/// Maximum number of explicit output origin entries accepted in one command call.
pub const MAX_OUTPUTS: usize = 64;
/// Maximum byte length of an output's display name.
pub const MAX_OUTPUT_NAME: usize = 1024;

/// One named manufacturing output and the coordinate origin recorded for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputOrigin {
    pub name: String,
    pub origin: OriginRecord,
}

impl OutputOrigin {
    /// Validate that the name is non-empty within bounds and the origin point is in range.
    pub fn validate(&self) -> Result<(), String> {
        if self.name.is_empty() || self.name.len() > MAX_OUTPUT_NAME {
            return Err(format!("Output name must be 1 to {MAX_OUTPUT_NAME} bytes."));
        }
        self.origin.validate()
    }
}

/// One pairwise mismatch between two outputs made from different coordinate origins.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MixedOriginFinding {
    pub code: &'static str,
    pub outputs: [String; 2],
    pub origins: [OriginRecord; 2],
    pub message: String,
}

/// Report returned by [`check_output_origins`] and [`CHECK_OUTPUT_ORIGINS`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OriginCheckReport {
    pub outputs: Vec<OutputOrigin>,
    pub findings: Vec<MixedOriginFinding>,
}

/// Compare every unordered pair of outputs in deterministic input order and emit one
/// `mixed_origins` finding for each pair whose recorded origins differ.
pub fn check_output_origins(outputs: &[OutputOrigin]) -> OriginCheckReport {
    let mut findings = Vec::new();
    for (i, left) in outputs.iter().enumerate() {
        for right in outputs.iter().skip(i + 1) {
            if left.origin != right.origin {
                findings.push(MixedOriginFinding {
                    code: MIXED_ORIGINS_CODE,
                    outputs: [left.name.clone(), right.name.clone()],
                    origins: [left.origin, right.origin],
                    message: format!(
                        "Mixed coordinate origins: '{}' uses {}, while '{}' uses {}.",
                        left.name,
                        left.origin.describe(),
                        right.name,
                        right.origin.describe(),
                    ),
                });
            }
        }
    }
    OriginCheckReport { outputs: outputs.to_vec(), findings }
}

/// JSON Schema for the `outputs` array parameter on [`CHECK_OUTPUT_ORIGINS`].
pub(crate) fn outputs_schema() -> Value {
    json!({
        "type": "array",
        "minItems": 1,
        "maxItems": MAX_OUTPUTS,
        "items": {
            "type": "object",
            "properties": {
                "name": {"type": "string", "minLength": 1, "maxLength": MAX_OUTPUT_NAME},
                "origin": record_schema()
            },
            "required": ["name", "origin"],
            "additionalProperties": false
        }
    })
}

/// Validate the `outputs` array parameter value.
pub(crate) fn parse_outputs(value: &Value) -> Result<Vec<OutputOrigin>, String> {
    let outputs: Vec<OutputOrigin> = serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
    if outputs.is_empty() || outputs.len() > MAX_OUTPUTS {
        return Err(format!("`outputs` must list 1 to {MAX_OUTPUTS} output origin records."));
    }
    for output in &outputs {
        output.validate()?;
    }
    Ok(outputs)
}

impl Session {
    /// Answer [`CHECK_OUTPUT_ORIGINS`] over any combination of a fabrication/assembly ZIP
    /// `package`, a saved output `recipe` on the board, and separately exported `outputs`.
    /// Edits nothing.
    pub(crate) fn check_output_origins_report(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;

        let package = params.get("package").filter(|value| !value.is_null());
        let package_name = params.get("package_name").filter(|value| !value.is_null());
        let recipe = params.get("recipe").filter(|value| !value.is_null());
        let outputs = params.get("outputs").filter(|value| !value.is_null());

        if package.is_none() && recipe.is_none() && outputs.is_none() {
            return Err(CommandError::InvalidParams("Specify at least one of `package`, `recipe` or `outputs`.".into()));
        }
        if package_name.is_some() && package.is_none() {
            return Err(CommandError::InvalidParams("`package_name` requires `package`.".into()));
        }

        let mut entries = Vec::new();

        if let Some(package) = package {
            let text = package.as_str().ok_or_else(|| CommandError::InvalidParams("`package` must be base64 text.".into()))?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(text)
                .map_err(|_| CommandError::InvalidParams("`package` must be the base64 of a manufacturing ZIP.".into()))?;
            if bytes.len() > MAX_TRANSPORT_BYTES {
                return Err(CommandError::InvalidParams("`package` must decode to at most 8 MiB.".into()));
            }
            let manifest = read_manifest_from_zip(&bytes).map_err(CommandError::InvalidParams)?;
            let origin = manifest
                .origin_record
                .ok_or_else(|| CommandError::InvalidParams("The package manifest does not contain an `origin_record`.".into()))?;
            origin.validate().map_err(CommandError::InvalidParams)?;
            let name = match package_name {
                Some(value) => value
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= MAX_OUTPUT_NAME)
                    .ok_or_else(|| CommandError::InvalidParams(format!("`package_name` must be 1 to {MAX_OUTPUT_NAME} bytes.")))?
                    .to_owned(),
                None => "package".to_owned(),
            };
            entries.push(OutputOrigin { name, origin });
        }

        if let Some(recipe) = recipe {
            let recipe_id = serde_json::from_value::<Uuid>(recipe.clone())
                .ok()
                .filter(|id| !id.is_nil())
                .ok_or_else(|| CommandError::InvalidParams("`recipe` must identify an output recipe by non-nil UUID.".into()))?;
            let saved = project
                .output_recipes()
                .iter()
                .find(|saved| saved.id == recipe_id)
                .ok_or_else(|| CommandError::InvalidParams(format!("Output recipe {recipe_id} is not saved in this project.")))?;
            if saved.content.board != target.board {
                return Err(CommandError::InvalidParams("The output recipe belongs to a different board.".into()));
            }
            let resolved = view.recipe_origin(saved).map_err(CommandError::Unavailable)?;
            entries.push(OutputOrigin { name: saved.content.name.clone(), origin: resolved.record() });
        }

        if let Some(outputs) = outputs {
            entries.extend(parse_outputs(outputs).map_err(CommandError::InvalidParams)?);
        }

        let report = check_output_origins(&entries);
        serde_json::to_value(report).map_err(|error| CommandError::Unavailable(error.to_string()))
    }
}
