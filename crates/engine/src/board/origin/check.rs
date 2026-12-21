//! Read-only check that groups manufacturing outputs by physical frame.

use super::{Frame, OriginRecord, Resolved, record_schema};
use crate::{
    CommandError, Session,
    board::fabrication::{read_manifest_from_zip, review::connectivity::MAX_TRANSPORT_BYTES},
};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Compare recorded coordinate origins across manufacturing outputs without editing the project.
pub const CHECK_OUTPUT_ORIGINS: &str = "pcb.check_output_origins";
/// Finding code emitted once per displaced frame.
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
    #[serde(default, deserialize_with = "super::read_record")]
    pub origin: Option<OriginRecord>,
}

impl OutputOrigin {
    /// Validate that the name is non-empty within bounds and the origin point is in range.
    pub fn validate(&self) -> Result<(), String> {
        if self.name.is_empty() || self.name.len() > MAX_OUTPUT_NAME {
            return Err(format!("Output name must be 1 to {MAX_OUTPUT_NAME} bytes."));
        }
        self.origin.map_or(Ok(()), |origin| origin.validate())
    }
}

/// One displaced frame compared with the largest aligned group. Output and origin
/// arrays are parallel, with the reference outputs first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MixedOriginFinding {
    pub code: &'static str,
    pub severity: &'static str,
    pub outputs: Vec<String>,
    pub origins: Vec<OriginRecord>,
    pub reference_count: usize,
    /// Shift of the same feature in the displaced files, viewed from above (X right, Y up).
    pub offset: crate::schematic::Point,
    pub units: &'static str,
    pub message: String,
}

/// Report returned by [`check_output_origins`] and [`CHECK_OUTPUT_ORIGINS`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OriginCheckReport {
    pub outputs: Vec<OutputOrigin>,
    pub findings: Vec<MixedOriginFinding>,
    pub unverified: Vec<String>,
    pub status: &'static str,
}

/// Group by the resolved physical origin, not the name used to select it. Break
/// equal-size ties by board X then Y; sort names inside each group for stable warnings.
pub fn check_output_origins(outputs: &[OutputOrigin]) -> OriginCheckReport {
    let mut groups = BTreeMap::<_, Vec<(&str, OriginRecord)>>::new();
    let mut unverified = Vec::new();
    for output in outputs {
        if let Some(origin) = output.origin
            && origin.validate().is_ok()
            && let Some(frame) = origin.normalized()
        {
            groups.entry((frame.origin.x_nm, frame.origin.y_nm)).or_default().push((&output.name, origin));
        } else {
            unverified.push(output.name.clone());
        }
    }
    unverified.sort();
    let mut groups: Vec<_> = groups.into_values().collect();
    for group in &mut groups {
        group.sort_by_key(|&(name, origin)| (name, origin.kind));
    }
    groups.sort_by_key(|group| std::cmp::Reverse(group.len()));
    let mut findings = Vec::new();
    if let Some((reference, others)) = groups.split_first() {
        for shifted in others {
            let offset = Frame { origin: shifted[0].1.at }.to_output(reference[0].1.at);
            let outputs: Vec<_> = reference.iter().chain(shifted).map(|&(name, _)| name.to_owned()).collect();
            let origins = reference.iter().chain(shifted).map(|&(_, origin)| origin).collect();
            let (base, moved) = outputs.split_at(reference.len());
            let message = format!(
                "{} ({}) relative to {} ({}): X {:+} nm, Y {:+} nm (top view, Y up).",
                moved.join(", "),
                shifted[0].1.describe(),
                base.join(", "),
                reference[0].1.describe(),
                offset.x_nm,
                offset.y_nm
            );
            findings.push(MixedOriginFinding {
                code: MIXED_ORIGINS_CODE,
                severity: "warning",
                outputs,
                origins,
                reference_count: reference.len(),
                offset,
                units: "nm",
                message,
            });
        }
    }
    let status = if !unverified.is_empty() || outputs.is_empty() {
        "unverified"
    } else if findings.is_empty() {
        "aligned"
    } else {
        "warning"
    };
    OriginCheckReport { outputs: outputs.to_vec(), findings, unverified, status }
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
            "required": ["name"],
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
            let name = match package_name {
                Some(value) => value
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= MAX_OUTPUT_NAME)
                    .ok_or_else(|| CommandError::InvalidParams(format!("`package_name` must be 1 to {MAX_OUTPUT_NAME} bytes.")))?
                    .to_owned(),
                None => "package".to_owned(),
            };
            // Exclude the two coordinate-free BOMs and bound expansion of untrusted manifests.
            let files = manifest.files.iter().filter(|file| !file.name.ends_with("-BOM.csv") && !file.name.ends_with("-BOM_Grouped.csv"));
            for file in files {
                if entries.len() >= 80 || file.name.is_empty() || file.name.len() > MAX_OUTPUT_NAME {
                    return Err(CommandError::InvalidParams("Invalid package member name or more than 80 outputs.".into()));
                }
                let origin = manifest.member_origin(&file.name);
                if let Some(record) = origin {
                    record.validate().map_err(CommandError::InvalidParams)?;
                }
                entries.push(OutputOrigin { name: format!("{name}/{}", file.name), origin });
            }
            if entries.is_empty() {
                entries.push(OutputOrigin { name, origin: None });
            }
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
            // A stale layer, missing outline or unsupported selection cannot establish
            // the frame of a run. Keep the recipe visible without inventing defaults.
            let origin = if let Some(adoption) = &saved.content.assembly_profile {
                project.assembly_profiles().get(adoption).filter(|_| view.assembly_profiles().contains(adoption)).and_then(|profile| {
                    view.recipe_assembly_origin(saved)
                        .and_then(Resolved::record)
                        .ok()
                        .map(|record| record.with_bottom(profile.content.bottom_side))
                })
            } else {
                view.recipe_origin(saved).and_then(Resolved::record).ok()
            };
            entries.push(OutputOrigin { name: saved.content.name.clone(), origin });
        }

        if let Some(outputs) = outputs {
            entries.extend(parse_outputs(outputs).map_err(CommandError::InvalidParams)?);
        }

        let report = check_output_origins(&entries);
        serde_json::to_value(report).map_err(|error| CommandError::Unavailable(error.to_string()))
    }
}
