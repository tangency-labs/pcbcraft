//! Read-only package presets: reviewed data sheet limits a land pattern can start from.
//!
//! A preset supplies the package dimensions of a [`LandPatternInput`] under a stable ID and
//! revision, with the data sheet they come from. It holds no lands: density level and process
//! tolerances stay part of each request, and [`calculate()`](super::calculate) computes the pattern.
//!
//! [`parse()`] reads the `pcbcraft-land-pattern-presets/2` format and its chip-only version 1. The
//! bundled files under `libraries/land-pattern-presets`, one per package family, are compiled in,
//! so desktop, browser and headless MCP list the same presets. The records hold no app or UI types,
//! so another provider can load the same format.

use std::{collections::BTreeSet, sync::LazyLock};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{DensityLevel, LandPatternInput, Limits, MAX_OFFSET_NM, PackageFamily, calculate, generate};
use crate::board::assembly_profile::normalize_number;

/// Current format identifier, which covers every version 1 preset too.
pub const FORMAT: &str = "pcbcraft-land-pattern-presets/2";

/// The first format, which describes chips only.
const CHIP_FORMAT: &str = "pcbcraft-land-pattern-presets/1";

/// The bundled preset files in listing order.
const BUNDLED: [&str; 2] = [
    include_str!("../../../../../libraries/land-pattern-presets/chip.json"),
    include_str!("../../../../../libraries/land-pattern-presets/gull-wing.json"),
];

/// UTF-8 length limit of a preset's name, license and each source field.
const MAX_TEXT_BYTES: usize = 256;

static BUILT_IN: LazyLock<Result<Vec<Preset>, String>> = LazyLock::new(|| combine(&BUNDLED));

/// Package dimension limits from one data sheet, in the calculator's terms. A gull-wing preset
/// needs all four fields after `terminal_width`; a chip preset takes none of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageDimensions {
    pub family: PackageFamily,
    /// Nominal body length of the chip's metric size code; it selects the IPC-7351 table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nominal_length_nm: Option<i64>,
    /// Terminal-to-terminal length `L`, or the lead span of a gull-wing package.
    pub lead_span: Limits,
    /// Terminal length `T` on the mounting face, or the length of a gull-wing lead's flat foot.
    pub terminal_length: Limits,
    /// Terminal or lead width `W`.
    pub terminal_width: Limits,
    /// Body width `A` across the lead rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_width: Option<Limits>,
    /// Body length `D` along the lead rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_length: Option<Limits>,
    /// Lead pitch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch_nm: Option<i64>,
    /// Total lead count, split evenly between the two rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin_count: Option<u16>,
}

/// The data sheet table a preset's dimensions were read from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DataSheet {
    pub manufacturer: String,
    pub document: String,
    pub edition: String,
    /// Page number as printed in the document, or counted from its first page where none is printed.
    pub page: u32,
    /// Table and the row in it, such as a series or dimension code, or the package drawing. It also
    /// says which limits were calculated from the drawing's tolerances instead of read from it.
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
            body_width: dimensions.body_width,
            pitch_nm: dimensions.pitch_nm,
            pin_count: dimensions.pin_count,
            fabrication_tolerance_nm,
            placement_tolerance_nm,
        }
    }

    /// The identity recorded with a footprint generated from this preset.
    pub fn reference(&self) -> PresetReference {
        PresetReference { id: self.id.clone(), revision: self.revision, name: self.name.clone() }
    }

    /// Refuse a malformed identity, an empty or oversized text, a zero revision or page, and
    /// dimensions the calculator refuses at any density level or a footprint can't be drawn from.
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
            let input = self.input(density, 0, 0);
            calculate(&input)?;
            generate::body(&input, self.dimensions.body_length)?;
        }
        check_plausible(&self.dimensions)
    }
}

/// Refuse dimensions the calculator accepts but that can't belong to one package: a chip's nominal
/// length from another size code, which can select the wrong IPC-7351 table, or gull-wing leads
/// that reach past the end of the body, as a wrong pitch, pin count or body length makes them.
///
/// The nominal length may miss the measured `lead_span` limits by a tenth of itself, so a part
/// slightly longer or shorter than its size code still passes. A terminal wider than the body is
/// long is not a mistake: reverse-geometry chips such as 0306 (0816 metric) are built that way.
fn check_plausible(dimensions: &PackageDimensions) -> Result<(), String> {
    if let (Some(pitch), Some(pins), Some(body)) = (dimensions.pitch_nm, dimensions.pin_count, dimensions.body_length) {
        let row = (i64::from(pins / 2) - 1) * pitch + dimensions.terminal_width.max_nm;
        if row > body.max_nm {
            return Err(format!("a row of {} leads is {row} nm long, past the {} nm maximum body_length", pins / 2, body.max_nm));
        }
    }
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
/// a repeated ID, a gull-wing preset in the chip-only format 1, or a preset whose identity, texts,
/// source or dimensions are invalid.
pub fn parse(text: &str) -> Result<Vec<Preset>, String> {
    let file: PresetFile = serde_json::from_str(text).map_err(|error| format!("invalid land pattern presets: {error}"))?;
    if file.format != FORMAT && file.format != CHIP_FORMAT {
        return Err(format!("unsupported land pattern preset format {:?}; expected {FORMAT:?}", file.format));
    }
    let mut ids = BTreeSet::new();
    for preset in &file.presets {
        if file.format == CHIP_FORMAT && preset.dimensions.family != PackageFamily::Chip {
            return Err(format!("land pattern preset {:?}: {CHIP_FORMAT:?} describes chips only; use {FORMAT:?}", preset.id));
        }
        preset.validate().map_err(|error| format!("land pattern preset {:?}: {error}", preset.id))?;
        if !ids.insert(preset.id.as_str()) {
            return Err(format!("land pattern preset {:?} is listed twice", preset.id));
        }
    }
    Ok(file.presets)
}

/// Read several preset files as one list in file order, refusing an ID that two of them share.
fn combine(files: &[&str]) -> Result<Vec<Preset>, String> {
    let mut presets: Vec<Preset> = Vec::new();
    for text in files {
        for preset in parse(text)? {
            if presets.iter().any(|listed| listed.id == preset.id) {
                return Err(format!("land pattern preset {:?} is listed in two files", preset.id));
            }
            presets.push(preset);
        }
    }
    Ok(presets)
}

/// The presets compiled into this build, in listing order. An error means a bundled file is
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
