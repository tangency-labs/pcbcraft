//! Read-only package presets: reviewed data sheet limits a land pattern can start from.
//!
//! A preset supplies the package dimensions of a [`LandPatternInput`] under a stable ID and
//! revision, with the data sheet they come from. It holds no lands: density level and process
//! tolerances stay part of each request, and [`calculate()`](super::calculate) computes the pattern.
//!
//! [`parse()`] reads the `pcbcraft-land-pattern-presets/1` format. The bundled file under
//! `libraries/land-pattern-presets` is compiled in, so desktop, browser and headless MCP list the
//! same presets. The records hold no app or UI types, so another provider can load the same format.

use std::{collections::BTreeSet, sync::LazyLock};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{DensityLevel, LandPatternInput, Limits, MAX_OFFSET_NM, PackageFamily, calculate};
use crate::board::assembly_profile::normalize_number;

/// Format identifier of a preset file.
pub const FORMAT: &str = "pcbcraft-land-pattern-presets/1";

/// UTF-8 length limit of a preset's name, license and each source field.
const MAX_TEXT_BYTES: usize = 256;

static BUILT_IN: LazyLock<Result<Vec<Preset>, String>> =
    LazyLock::new(|| parse(include_str!("../../../../../libraries/land-pattern-presets/chip.json")));

/// Package dimension limits from one data sheet, in the calculator's terms. Format 1 describes
/// chips only: a gull-wing preset is refused because it has no pitch, pin count or body width.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageDimensions {
    pub family: PackageFamily,
    /// Nominal body length of the chip's metric size code; it selects the IPC-7351 table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nominal_length_nm: Option<i64>,
    /// Terminal-to-terminal length `L`.
    pub lead_span: Limits,
    /// Terminal length `T` on the mounting face.
    pub terminal_length: Limits,
    /// Terminal width `W`.
    pub terminal_width: Limits,
}

/// The data sheet table a preset's dimensions were read from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DataSheet {
    pub manufacturer: String,
    pub document: String,
    pub edition: String,
    /// Page number as printed in the document.
    pub page: u32,
    /// Table and the row in it, such as a series or dimension code.
    pub table: String,
}

/// One reviewed package. A corrected dimension raises `revision`; the ID never changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    /// Stable identity: 1 to 64 lowercase letters, digits and inner hyphens.
    pub id: String,
    pub revision: u32,
    /// Display name; never used as identity.
    pub name: String,
    pub license: String,
    pub dimensions: PackageDimensions,
    pub source: DataSheet,
}

/// The preset a generated footprint started from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PresetReference {
    pub id: String,
    pub revision: u32,
    pub name: String,
}

/// A preset by ID with the values a preset leaves to the request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresetRequest {
    pub id: String,
    pub density: DensityLevel,
    /// Land pattern fabrication tolerance `F`.
    pub fabrication_tolerance_nm: i64,
    /// Placement accuracy `P`, as a diameter of true position.
    pub placement_tolerance_nm: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PresetFile {
    format: String,
    presets: Vec<Preset>,
}

impl Preset {
    /// The calculator input for this package at a density level and process tolerances.
    pub fn input(&self, density: DensityLevel, fabrication_tolerance_nm: i64, placement_tolerance_nm: i64) -> LandPatternInput {
        let dimensions = self.dimensions;
        LandPatternInput {
            family: dimensions.family,
            density,
            nominal_length_nm: dimensions.nominal_length_nm,
            lead_span: dimensions.lead_span,
            terminal_length: dimensions.terminal_length,
            terminal_width: dimensions.terminal_width,
            body_width: None,
            pitch_nm: None,
            pin_count: None,
            fabrication_tolerance_nm,
            placement_tolerance_nm,
        }
    }

    /// The identity recorded with a footprint generated from this preset.
    pub fn reference(&self) -> PresetReference {
        PresetReference { id: self.id.clone(), revision: self.revision, name: self.name.clone() }
    }

    /// Refuse a malformed identity, an empty or oversized text, a zero revision or page, and
    /// dimensions the calculator refuses at any density level.
    fn validate(&self) -> Result<(), String> {
        let source = &self.source;
        if !valid_id(&self.id) {
            return Err("the ID must be 1 to 64 lowercase letters, digits and inner hyphens".into());
        }
        if self.revision == 0 || source.page == 0 {
            return Err("revision and source page start at 1".into());
        }
        for (field, text) in [
            ("name", &self.name),
            ("license", &self.license),
            ("source manufacturer", &source.manufacturer),
            ("source document", &source.document),
            ("source edition", &source.edition),
            ("source table", &source.table),
        ] {
            if text.trim().is_empty() || text.len() > MAX_TEXT_BYTES || text.chars().any(char::is_control) {
                return Err(format!("{field} must be 1 to {MAX_TEXT_BYTES} bytes of text without control characters"));
            }
        }
        for density in [DensityLevel::A, DensityLevel::B, DensityLevel::C] {
            calculate(&self.input(density, 0, 0))?;
        }
        check_plausible(&self.dimensions)
    }
}

/// Refuse a nominal length from another size code, which the calculator accepts but which can
/// select the wrong IPC-7351 table.
///
/// The nominal length may miss the measured `lead_span` limits by a tenth of itself, so a part
/// slightly longer or shorter than its size code still passes. A terminal wider than the body is
/// long is not a mistake: reverse-geometry chips such as 0306 (0816 metric) are built that way.
fn check_plausible(dimensions: &PackageDimensions) -> Result<(), String> {
    let Some(nominal) = dimensions.nominal_length_nm else { return Ok(()) };
    let (span, slack) = (dimensions.lead_span, nominal / 10);
    if nominal + slack < span.min_nm || nominal - slack > span.max_nm {
        return Err(format!("nominal_length_nm {nominal} does not fit the lead_span limits {} to {} nm", span.min_nm, span.max_nm));
    }
    Ok(())
}

/// Read a preset file, keeping its order.
///
/// Errors name the preset and the first refused value: another format, unknown or missing fields,
/// a repeated ID, or a preset whose identity, texts, source or dimensions are invalid.
pub fn parse(text: &str) -> Result<Vec<Preset>, String> {
    let file: PresetFile = serde_json::from_str(text).map_err(|error| format!("invalid land pattern presets: {error}"))?;
    if file.format != FORMAT {
        return Err(format!("unsupported land pattern preset format {:?}; expected {FORMAT:?}", file.format));
    }
    let mut ids = BTreeSet::new();
    for preset in &file.presets {
        preset.validate().map_err(|error| format!("land pattern preset {:?}: {error}", preset.id))?;
        if !ids.insert(preset.id.as_str()) {
            return Err(format!("land pattern preset {:?} is listed twice", preset.id));
        }
    }
    Ok(file.presets)
}

/// The presets compiled into this build, in listing order. An error means the bundled file is
/// invalid, which the engine's tests rule out for a released build.
pub fn built_in() -> Result<&'static [Preset], String> {
    BUILT_IN.as_deref().map_err(Clone::clone)
}

/// Find a compiled-in preset by its exact ID; the error names an unknown one.
pub fn find(id: &str) -> Result<&'static Preset, String> {
    built_in()?
        .iter()
        .find(|preset| preset.id == id)
        .ok_or_else(|| format!("unknown land pattern preset {id:?}; `library.land_pattern_presets` lists the available IDs"))
}

/// Execute `library.land_pattern_presets`: every compiled-in preset with its dimensions and source.
pub(crate) fn list() -> Result<Value, String> {
    Ok(json!({"format": FORMAT, "presets": built_in()?}))
}

/// JSON schema of the `preset` parameter.
pub(crate) fn request_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["id", "density", "fabrication_tolerance_nm", "placement_tolerance_nm"],
        "properties": {
            "id": {"type": "string", "minLength": 1, "maxLength": 64, "pattern": "^[a-z0-9]([a-z0-9-]*[a-z0-9])?$"},
            "density": {"type": "string", "enum": ["a", "b", "c"]},
            "fabrication_tolerance_nm": {"type": "integer", "minimum": 0, "maximum": MAX_OFFSET_NM},
            "placement_tolerance_nm": {"type": "integer", "minimum": 0, "maximum": MAX_OFFSET_NM}
        }
    })
}

/// Parse the `preset` parameter under the same rules as [`request_schema`]. Integer-valued JSON
/// numbers such as `100000.0` are accepted for the tolerances, as in the land pattern input.
/// Whether the ID exists is checked on execution.
pub(crate) fn validate_request_value(value: &Value) -> Result<PresetRequest, String> {
    let mut normalized = value.as_object().ok_or("must be an object")?.clone();
    // Serde also reads `{"b": null}` as a density; the schema takes only its string form.
    if normalized.get("density").is_some_and(|density| !density.is_string()) {
        return Err("density must be a string".into());
    }
    for field in ["fabrication_tolerance_nm", "placement_tolerance_nm"] {
        if let Some(number) = normalized.get_mut(field) {
            normalize_number(number);
        }
    }
    let request: PresetRequest = serde_json::from_value(Value::Object(normalized)).map_err(|error| error.to_string())?;
    if !valid_id(&request.id) {
        return Err("id must be 1 to 64 lowercase letters, digits and inner hyphens".into());
    }
    for (name, tolerance) in
        [("fabrication_tolerance_nm", request.fabrication_tolerance_nm), ("placement_tolerance_nm", request.placement_tolerance_nm)]
    {
        if !(0..=MAX_OFFSET_NM).contains(&tolerance) {
            return Err(format!("{name} must be between 0 and {MAX_OFFSET_NM}"));
        }
    }
    Ok(request)
}

/// The native library item ID rule: 1 to 64 lowercase letters, digits and inner hyphens.
fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && !id.starts_with('-')
        && !id.ends_with('-')
}

#[cfg(test)]
mod tests;
