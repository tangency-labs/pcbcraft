//! Per-land deviation of an existing footprint from a computed land pattern, and the
//! shared read-only `library.check_land_pattern_deviation` command handler.

use super::{Land, LandPattern, LandPatternInput, STANDARD_EDITION, calculate, validate};
use crate::board::assembly_profile::{integer, normalize_number};
use crate::board::definition::{CopperBinding, FootprintDefinition, MAX_OFFSET_NM, MAX_PADS, RectPad};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt;

/// How far one existing land lies from its computed land, as existing minus computed.
///
/// Sizes are compared along the footprint's local axes, so a pad rotated by 90° or 270°
/// contributes its height along X and its width along Y.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LandDeviation {
    pub number: String,
    pub center_x_nm: i64,
    pub center_y_nm: i64,
    /// Extent along local X.
    pub width_nm: i64,
    /// Extent along local Y.
    pub height_nm: i64,
}

impl LandDeviation {
    /// Largest absolute difference of this land's centre or size, including `i64::MIN`.
    pub fn largest_nm(&self) -> u64 {
        self.center_x_nm.unsigned_abs().max(self.center_y_nm.unsigned_abs()).max(self.width_nm.unsigned_abs()).max(self.height_nm.unsigned_abs())
    }
}

/// Every land matched by pad number, and the numbers present on only one side.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct DeviationReport {
    /// Matched lands in the computed pattern's order.
    pub lands: Vec<LandDeviation>,
    /// Computed lands with no surface pad of that number in the footprint.
    pub missing: Vec<String>,
    /// Footprint pads with no computed land of that number.
    pub extra: Vec<String>,
}

impl DeviationReport {
    /// Whether every land matched and none differs by more than `tolerance_nm`.
    /// A negative tolerance is never satisfied.
    pub fn within(&self, tolerance_nm: i64) -> bool {
        u64::try_from(tolerance_nm)
            .is_ok_and(|limit| self.missing.is_empty() && self.extra.is_empty() && self.lands.iter().all(|land| land.largest_nm() <= limit))
    }
}

/// Identity of the footprint definition checked against a computed land pattern.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CheckedFootprint {
    pub library: String,
    pub id: String,
    pub revision: u32,
    pub name: String,
}

/// Complete read-only reply returned by `library.check_land_pattern_deviation`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LandPatternDeviationCheck {
    pub standard_edition: &'static str,
    pub footprint: CheckedFootprint,
    pub pattern: LandPattern,
    pub report: DeviationReport,
    /// Largest absolute deviation among matched lands, or `None` when no land matched.
    pub largest_deviation_nm: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tolerance_nm: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub within_tolerance: Option<bool>,
    /// Always `false`; this command never mutates or saves any footprint or project.
    pub saved: bool,
}

/// Why a footprint could not be compared with the computed pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviationError {
    DuplicatePad { number: String },
    ThroughHolePad { number: String },
    NoMountingCopper { number: String },
    UnsupportedRotation { number: String, rotation: u16 },
    DeltaOutOfRange { number: String, dimension: &'static str },
}

impl fmt::Display for DeviationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicatePad { number } => write!(f, "pad {number} appears more than once in the footprint"),
            Self::ThroughHolePad { number } => write!(f, "pad {number} is a through-hole land; computed lands are surface-mount"),
            Self::NoMountingCopper { number } => write!(f, "pad {number} has no mounting copper to compare"),
            Self::UnsupportedRotation { number, rotation } => write!(f, "pad {number} is rotated {rotation}°; only multiples of 90° can be compared"),
            Self::DeltaOutOfRange { number, dimension } => {
                write!(f, "pad {number} {dimension} deviation is outside the signed 64-bit nanometer range")
            }
        }
    }
}

impl std::error::Error for DeviationError {}

/// Compare the pads of `definition` with the lands of a previously computed `pattern`,
/// matched by pad number. Only centres and bounding-box extents are compared;
/// pad shape and corner radius are not compared.
///
/// Comparison runs in the footprint's drawn coordinate frame against IPC-7351 zero
/// orientation (`orientation.zero` is not read). Errors name a matched pad that cannot
/// be compared: a through-hole pad, omitted mounting copper, an unsupported rotation, or a delta outside the
/// signed 64-bit nanometer range. A pad number used twice in the footprint is also refused.
pub fn deviation(definition: &FootprintDefinition, pattern: &LandPattern) -> Result<DeviationReport, DeviationError> {
    let mut pads = BTreeMap::new();
    for pad in &definition.pads {
        if pads.insert(pad.number.as_str(), pad).is_some() {
            return Err(DeviationError::DuplicatePad { number: pad.number.clone() });
        }
    }
    let mut report = DeviationReport::default();
    for land in &pattern.lands {
        match pads.remove(land.number.as_str()) {
            Some(pad) => report.lands.push(compare(pad, land)?),
            None => report.missing.push(land.number.clone()),
        }
    }
    report.extra = definition.pads.iter().filter(|pad| pads.contains_key(pad.number.as_str())).map(|pad| pad.number.clone()).collect();
    Ok(report)
}

/// Compare one matched surface pad; refuse rather than wrap a signed delta.
fn compare(pad: &RectPad, land: &Land) -> Result<LandDeviation, DeviationError> {
    if pad.copper != CopperBinding::ComponentSide {
        return Err(DeviationError::ThroughHolePad { number: pad.number.clone() });
    }
    let mounting = pad.mounting_land().ok_or_else(|| DeviationError::NoMountingCopper { number: pad.number.clone() })?;
    let geometry = mounting.geometry;
    let (width_nm, height_nm) = match geometry.rotation {
        0 | 180 => (geometry.width_nm, geometry.height_nm),
        90 | 270 => (geometry.height_nm, geometry.width_nm),
        rotation => return Err(DeviationError::UnsupportedRotation { number: pad.number.clone(), rotation }),
    };
    let delta = |existing: i64, computed, dimension| {
        existing.checked_sub(computed).ok_or_else(|| DeviationError::DeltaOutOfRange { number: pad.number.clone(), dimension })
    };
    // Use a wide intermediate so even a typed (unvalidated) pad cannot wrap its offset.
    let center_delta = |anchor: i64, offset: i64, computed: i64, dimension| {
        i64::try_from(i128::from(anchor) + i128::from(offset) - i128::from(computed))
            .map_err(|_| DeviationError::DeltaOutOfRange { number: pad.number.clone(), dimension })
    };
    Ok(LandDeviation {
        number: pad.number.clone(),
        center_x_nm: center_delta(pad.center.x_nm, mounting.offset.x_nm, land.center.x_nm, "centre X")?,
        center_y_nm: center_delta(pad.center.y_nm, mounting.offset.y_nm, land.center.y_nm, "centre Y")?,
        width_nm: delta(width_nm, land.width_nm, "extent X")?,
        height_nm: delta(height_nm, land.height_nm, "extent Y")?,
    })
}

/// JSON Schema for an inclusive `{min_nm, max_nm}` dimension limit object.
fn limits_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["min_nm", "max_nm"],
        "properties": {
            "min_nm": { "type": "integer", "minimum": 1, "maximum": MAX_OFFSET_NM },
            "max_nm": { "type": "integer", "minimum": 1, "maximum": MAX_OFFSET_NM }
        }
    })
}

/// JSON Schema for the `input` parameter of `library.check_land_pattern_deviation`.
pub(crate) fn input_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "if": {"properties": {"family": {"const": "chip"}}},
        "then": {"required": ["nominal_length_nm"], "properties": {"pitch_nm": false, "pin_count": false, "body_width": false}},
        "else": {"required": ["pitch_nm", "pin_count"], "properties": {"nominal_length_nm": false}},
        "required": [
            "family",
            "density",
            "lead_span",
            "terminal_length",
            "terminal_width",
            "fabrication_tolerance_nm",
            "placement_tolerance_nm"
        ],
        "properties": {
            "family": { "type": "string", "enum": ["chip", "gull_wing"] },
            "density": { "type": "string", "enum": ["a", "b", "c"] },
            "nominal_length_nm": { "type": "integer", "minimum": 1, "maximum": MAX_OFFSET_NM },
            "lead_span": limits_schema(),
            "terminal_length": limits_schema(),
            "terminal_width": limits_schema(),
            "body_width": limits_schema(),
            "pitch_nm": { "type": "integer", "minimum": 1, "maximum": MAX_OFFSET_NM },
            "pin_count": { "type": "integer", "minimum": 2, "maximum": MAX_PADS, "multipleOf": 2 },
            "fabrication_tolerance_nm": { "type": "integer", "minimum": 0, "maximum": MAX_OFFSET_NM },
            "placement_tolerance_nm": { "type": "integer", "minimum": 0, "maximum": MAX_OFFSET_NM }
        }
    })
}

/// Validate a JSON `input` value against the same schema and domain rules as [`calculate`].
/// Optional properties must be omitted rather than set to `null`, matching [`input_schema`].
pub(crate) fn validate_input_value(value: &Value) -> Result<LandPatternInput, String> {
    let object = value.as_object().ok_or("must be an object")?;
    for (key, member) in object {
        if member.is_null() {
            return Err(format!("{key} must not be null; omit optional fields instead"));
        }
    }
    let mut normalized = object.clone();
    for (key, value) in &mut normalized {
        match key.as_str() {
            "family" | "density" if !value.is_string() => return Err(format!("{key} must be a string")),
            "nominal_length_nm" | "pitch_nm" | "pin_count" | "fabrication_tolerance_nm" | "placement_tolerance_nm" => normalize_number(value),
            "lead_span" | "terminal_length" | "terminal_width" | "body_width" => {
                let limits = value.as_object_mut().ok_or_else(|| format!("{key} must be an object"))?;
                for bound in ["min_nm", "max_nm"] {
                    if let Some(number) = limits.get_mut(bound) {
                        normalize_number(number);
                    }
                }
            }
            _ => {}
        }
    }
    let input: LandPatternInput = serde_json::from_value(Value::Object(normalized)).map_err(|error| error.to_string())?;
    validate(&input)?;
    Ok(input)
}

/// Compute the IPC-7351 pattern and per-land deviation report for one footprint definition.
pub fn check_footprint(
    definition: &FootprintDefinition,
    input: &LandPatternInput,
    tolerance_nm: Option<i64>,
) -> Result<LandPatternDeviationCheck, String> {
    if let Some(tolerance) = tolerance_nm
        && tolerance < 0
    {
        return Err("tolerance_nm must be a non-negative integer".into());
    }
    let pattern = calculate(input)?;
    let report = deviation(definition, &pattern).map_err(|error| error.to_string())?;
    let largest_deviation_nm = report.lands.iter().map(LandDeviation::largest_nm).max();
    let within_tolerance = tolerance_nm.map(|limit| report.within(limit));
    Ok(LandPatternDeviationCheck {
        standard_edition: STANDARD_EDITION,
        footprint: CheckedFootprint {
            library: definition.library.clone(),
            id: definition.id.clone(),
            revision: definition.revision,
            name: definition.name.clone(),
        },
        pattern,
        report,
        largest_deviation_nm,
        tolerance_nm,
        within_tolerance,
        saved: false,
    })
}

/// Execute `library.check_land_pattern_deviation` from validated command parameters without
/// mutating any document, library catalog or project state.
pub(crate) fn check_from_params(params: &Value, libraries: &crate::library::sources::Catalog) -> Result<Value, String> {
    let has_item = params.get("item").is_some();
    let has_library = params.get("library").is_some();
    let has_definition = params.get("definition").is_some();
    let has_revision = params.get("definition_revision").is_some();
    let has_any_ref = has_library || has_definition || has_revision;
    if has_item && has_any_ref {
        return Err("provide either `item` or `library`, `definition` and `definition_revision`, not both".into());
    }
    if has_item {
        let bytes = serde_json::to_vec(&params["item"]).map_err(|error| error.to_string())?;
        let item = crate::authoring::Item::decode(&bytes)?;
        return check_authoring_item(&item, &params["input"], params.get("tolerance_nm"));
    }
    if has_library && has_definition && has_revision {
        let library = params["library"].as_str().unwrap_or_default();
        let id = params["definition"].as_str().unwrap_or_default();
        let revision = integer(&params["definition_revision"]).and_then(|value| u32::try_from(value).ok()).ok_or("Invalid footprint revision.")?;
        let resolved = libraries.footprint(library, id, revision).ok_or_else(|| format!("Unavailable Footprint {library}/{id} r{revision}."))?;
        return check_values(&resolved, &params["input"], params.get("tolerance_nm"));
    }
    Err("provide either `item` or all of `library`, `definition` and `definition_revision`".into())
}

/// Check an already decoded authoring snapshot through the same handler used by the item command.
/// Unlike a request to save the item, inspection does not require recorded provenance.
pub fn check_authoring_item(item: &crate::authoring::Item, input: &Value, tolerance: Option<&Value>) -> Result<Value, String> {
    if item.kind != crate::authoring::Kind::Footprint {
        return Err("only footprint items can be checked against a land pattern".into());
    }
    check_values(&item.footprint()?, input, tolerance)
}

fn check_values(definition: &FootprintDefinition, input: &Value, tolerance: Option<&Value>) -> Result<Value, String> {
    let input = validate_input_value(input)?;
    let tolerance_nm = tolerance.map(|value| integer(value).filter(|&n| n >= 0).ok_or("tolerance_nm must be a non-negative integer")).transpose()?;
    let result = check_footprint(definition, &input, tolerance_nm)?;
    serde_json::to_value(result).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests;
