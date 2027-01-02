//! Complete footprint drafts generated from IPC-7351 land patterns.
//!
//! [`generate()`] turns the lands of [`calculate()`](super::calculate) into a new footprint
//! authoring item in IPC-7351 zero orientation: one rectangular surface pad per land, a
//! fabrication outline of the nominal body, a courtyard and silkscreen lines with a pin 1 mark.
//! The item is a draft returned to the caller; nothing is saved or published.
//!
//! - The fabrication outline is the body at the midpoint of each dimension's limits. A chip's
//!   body is its terminal-to-terminal length `L` by its terminal width `W`; a gull-wing body is
//!   the input's body width `A` across the rows by the request's `body_length` along them.
//! - The courtyard is the rectangle enclosing every land and the maximum body, grown on each side
//!   by the courtyard excess of the IPC-7351 table the calculator selected.
//! - Silkscreen lines run along the two body edges that cross the gap between the land rows,
//!   just outside the maximum body. They stop short of the lands by the board's default silkscreen
//!   pad clearance plus half the board's default silkscreen stroke, so the ink edge keeps that clearance from
//!   copper; a gap too narrow for that leaves the line out. A gull-wing footprint also gets a pin 1
//!   bar the width of land 1, the same clearance outside its outer end along the row.
//!
//! Values stay before the standard's round-off, as in the calculator.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Land, LandPattern, LandPatternInput, Limits, PackageFamily, calculate,
    deviation::validate_input_value,
    presets::{self, Preset, PresetReference, PresetRequest},
};
use crate::{
    authoring::{GeneratedIdentity, Item, Primitive},
    board::assembly_profile::normalize_number,
    board::{
        definition::{CopperBinding, GraphicPurpose, GraphicRect, PadShape, RectPad, SilkPath},
        silkscreen,
    },
    schematic::Point,
};

/// Reference prefix of a generated footprint when the request names none, as for a new footprint.
const DEFAULT_REFERENCE_PREFIX: &str = "U";

/// Native library limits on the UTF-8 length of a reference prefix and a default value.
const MAX_PREFIX_BYTES: usize = 4;
const MAX_VALUE_BYTES: usize = 256;

/// Identity and package data a generated footprint needs beyond the land pattern input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FootprintRequest {
    /// Stable footprint identity: 1 to 64 lowercase letters, digits and inner hyphens.
    pub id: String,
    /// Display name shown in libraries; never used as identity.
    pub name: String,
    /// Body length `D` along the lead rows of a gull-wing package. Chips take none: their body
    /// length is the lead span. Gull-wing presets bring their own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_length: Option<Limits>,
    /// Reference designator prefix, such as `R` or `U`; `U` when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_prefix: Option<String>,
    /// Default value text; the display name when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<String>,
}

/// A generated draft and the land pattern it was built from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GeneratedFootprint {
    pub standard_edition: &'static str,
    /// The package preset the dimensions came from; absent for typed dimensions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset: Option<PresetReference>,
    pub pattern: LandPattern,
    pub item: Item,
    /// Always false: generation never writes a library or project.
    pub saved: bool,
}

/// Generate a footprint draft for `input` named by `request`.
///
/// Errors name the first refused value: any [`calculate()`] refusal, a gull-wing request
/// without `body_width` in the input or `body_length` in the request, a chip request with
/// `body_length`, body limits that are reversed or outside 1 nm to 100 mm, or an identity,
/// name or prefix the native footprint validation refuses.
pub fn generate(input: &LandPatternInput, request: &FootprintRequest) -> Result<GeneratedFootprint, String> {
    build(input, request, request.body_length, None)
}

/// Generate a footprint draft from the built-in package preset `preset` names.
///
/// The draft equals [`generate()`] with the preset's dimensions typed in; its source text and the
/// reply also name the preset. Errors are an unknown preset ID, a `body_length` for a preset that
/// has its own, and any [`generate()`] refusal.
pub fn generate_from_preset(preset: &PresetRequest, request: &FootprintRequest) -> Result<GeneratedFootprint, String> {
    let found = presets::find(&preset.id)?;
    let input = found.input(preset.density, preset.fabrication_tolerance_nm, preset.placement_tolerance_nm);
    let body_length = match (found.dimensions.body_length, request.body_length) {
        (Some(_), Some(_)) => return Err(format!("land pattern preset {:?} sets the body length; omit body_length", found.id)),
        (own, requested) => own.or(requested),
    };
    build(&input, request, body_length, Some(found))
}

/// Build the draft for `input` and the gull-wing body length, recording the preset they came from,
/// if any. `body_length` replaces the request's own.
fn build(
    input: &LandPatternInput,
    request: &FootprintRequest,
    body_length: Option<Limits>,
    preset: Option<&Preset>,
) -> Result<GeneratedFootprint, String> {
    let pattern = calculate(input)?;
    let (body_x, body_y) = body(input, body_length)?;
    let mut primitives: Vec<Primitive> = pattern.lands.iter().map(pad).collect();
    primitives.push(rect(GraphicPurpose::Fabrication, nominal(body_x), nominal(body_y)));
    let (court_x, court_y) = courtyard_half_extents(&pattern, body_x, body_y);
    primitives.push(rect(GraphicPurpose::Courtyard, 2 * court_x, 2 * court_y));
    primitives.extend(silkscreen(input.family, &pattern.lands, body_x, body_y));
    let density = serde_json::to_value(input.density).map_err(|error| error.to_string())?;
    let edition = input.family.standard_edition();
    // Name the goal table's edition only where it differs from that of the equations.
    let goals_edition = if pattern.goals.edition == edition { String::new() } else { format!("{} ", pattern.goals.edition) };
    let mut source = format!(
        "Generated from {edition} land pattern equations, {goals_edition}table {}, density level {}; values before round-off",
        pattern.goals.table,
        density.as_str().unwrap_or_default().to_uppercase()
    );
    if let Some(Preset { id, revision, source: sheet, .. }) = preset {
        source.push_str(&format!(
            "; package preset {id} r{revision} from {} {}, {}, page {}, {}",
            sheet.manufacturer, sheet.document, sheet.edition, sheet.page, sheet.table
        ));
    }
    let identity = GeneratedIdentity {
        id: &request.id,
        name: &request.name,
        source,
        reference_prefix: request.reference_prefix.as_deref().unwrap_or(DEFAULT_REFERENCE_PREFIX),
        default_value: request.default_value.as_deref().unwrap_or(&request.name),
    };
    let item = Item::generated_footprint(identity, primitives).map_err(|error| format!("the generated footprint is invalid: {error}"))?;
    Ok(GeneratedFootprint { standard_edition: input.family.standard_edition(), preset: preset.map(Preset::reference), pattern, item, saved: false })
}

/// Execute `library.generate_land_pattern_footprint` from validated command parameters. Reads no
/// library, document or project state and changes none. Dimensions come from exactly one of
/// `input` and `preset`.
pub(crate) fn generate_from_params(params: &Value) -> Result<Value, String> {
    let request = validate_request_value(&params["footprint"])?;
    let generated = match (params.get("input"), params.get("preset")) {
        (Some(input), None) => generate(&validate_input_value(input)?, &request)?,
        (None, Some(preset)) => generate_from_preset(&presets::validate_request_value(preset)?, &request)?,
        _ => return Err("provide exactly one of `input` and `preset`".into()),
    };
    serde_json::to_value(generated).map_err(|error| error.to_string())
}

/// JSON schema of the `footprint` parameter.
pub(crate) fn request_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["id", "name"],
        "properties": {
            "id": {"type": "string", "minLength": 1, "maxLength": 64, "pattern": "^[a-z0-9]([a-z0-9-]*[a-z0-9])?$"},
            "name": {"type": "string", "minLength": 1, "maxLength": 64},
            "body_length": super::deviation::limits_schema(),
            "reference_prefix": {"type": "string", "minLength": 1, "maxLength": 4},
            "default_value": {"type": "string", "minLength": 1, "maxLength": 256}
        }
    })
}

/// Parse the `footprint` parameter. Optional fields must be omitted rather than set to `null`.
/// Integer-valued JSON numbers such as `4800000.0` are accepted for the `body_length` bounds, as
/// in the land pattern input; fractional nanometers are refused. `reference_prefix` and
/// `default_value` are refused by name when their UTF-8 encoding exceeds the native library
/// limits of 4 and 256 bytes, which the schema's character counts cannot express.
pub(crate) fn validate_request_value(value: &Value) -> Result<FootprintRequest, String> {
    let object = value.as_object().ok_or("footprint must be an object")?;
    if let Some((key, _)) = object.iter().find(|(_, member)| member.is_null()) {
        return Err(format!("{key} must not be null; omit optional fields instead"));
    }
    let mut normalized = object.clone();
    if let Some(body_length) = normalized.get_mut("body_length") {
        let limits = body_length.as_object_mut().ok_or("body_length must be an object")?;
        for bound in ["min_nm", "max_nm"] {
            if let Some(number) = limits.get_mut(bound) {
                normalize_number(number);
            }
        }
    }
    let request: FootprintRequest = serde_json::from_value(Value::Object(normalized)).map_err(|error| error.to_string())?;
    for (field, text, max_bytes) in [
        ("reference_prefix", request.reference_prefix.as_deref(), MAX_PREFIX_BYTES),
        ("default_value", request.default_value.as_deref(), MAX_VALUE_BYTES),
    ] {
        if let Some(text) = text.filter(|text| text.len() > max_bytes) {
            return Err(format!("{field} is {} bytes in UTF-8; the native limit is {max_bytes}", text.len()));
        }
    }
    Ok(request)
}

/// The body limits across (X) and along (Y) the land rows. Refuses a `body_length` for a chip, a
/// gull-wing package without `body_width` or `body_length`, and limits that are reversed or
/// outside 1 nm to 100 mm.
pub(super) fn body(input: &LandPatternInput, body_length: Option<Limits>) -> Result<(Limits, Limits), String> {
    let (body_x, body_y) = match input.family {
        PackageFamily::Chip if body_length.is_some() => {
            return Err("a chip footprint takes no body_length: its body length is the lead span".into());
        }
        PackageFamily::Chip => (input.lead_span, input.terminal_width),
        PackageFamily::GullWing => (
            input.body_width.ok_or("a gull-wing footprint needs the input's body_width")?,
            body_length.ok_or("a gull-wing footprint needs a body_length")?,
        ),
    };
    for (name, limits) in [("body width", body_x), ("body length", body_y)] {
        if !(1..=super::MAX_OFFSET_NM).contains(&limits.min_nm) || !(1..=super::MAX_OFFSET_NM).contains(&limits.max_nm) {
            return Err(format!("{name} limits must be between 1 and {} nm", super::MAX_OFFSET_NM));
        }
        if limits.min_nm > limits.max_nm {
            return Err(format!("{name} minimum {} nm exceeds its maximum {} nm", limits.min_nm, limits.max_nm));
        }
    }
    Ok((body_x, body_y))
}

/// The midpoint of a dimension's limits, halves rounded up.
fn nominal(limits: Limits) -> i64 {
    (limits.min_nm + limits.max_nm + 1) / 2
}

/// One rectangular surface pad on the component side, exactly the computed land.
fn pad(land: &Land) -> Primitive {
    Primitive::Pad {
        pad: RectPad {
            number: land.number.clone(),
            center: land.center,
            width_nm: land.width_nm,
            height_nm: land.height_nm,
            rotation: 0,
            shape: PadShape::Rectangle,
            copper: CopperBinding::ComponentSide,
            corner_radius_nm: 0,
            drill_nm: None,
            plated_slot: None,
            machining: Vec::new(),
            opposite_copper: None,
            pad_stack: None,
            process: None,
            castellated: false,
            finished_hole: None,
        },
    }
}

/// A centered technical rectangle.
fn rect(purpose: GraphicPurpose, width_nm: i64, height_nm: i64) -> Primitive {
    Primitive::Outline {
        graphic: GraphicRect {
            purpose,
            center: Point { x_nm: 0, y_nm: 0 },
            width_nm,
            height_nm,
            rotation: 0,
            height_min_nm: None,
            height_max_nm: None,
        },
    }
}

/// Half extents of the courtyard: the farthest land edge or maximum body edge on each axis plus
/// the table's courtyard excess. Lands are symmetric up to a half nanometer, so the larger side
/// is used on both.
fn courtyard_half_extents(pattern: &LandPattern, body_x: Limits, body_y: Limits) -> (i64, i64) {
    let reach = |center: i64, size: i64| center.abs() + (size + 1) / 2;
    let lands_x = pattern.lands.iter().map(|land| reach(land.center.x_nm, land.width_nm)).max().unwrap_or(0);
    let lands_y = pattern.lands.iter().map(|land| reach(land.center.y_nm, land.height_nm)).max().unwrap_or(0);
    let excess = pattern.goals.courtyard_excess_nm;
    (lands_x.max((body_x.max_nm + 1) / 2) + excess, lands_y.max((body_y.max_nm + 1) / 2) + excess)
}

/// Body edge lines between the land rows and, for gull-wing packages, the pin 1 bar.
fn silkscreen(family: PackageFamily, lands: &[Land], body_x: Limits, body_y: Limits) -> Vec<Primitive> {
    // Footprint silkscreen paths are drawn with the board's silkscreen stroke, so keep the ink
    // edge of the default stroke the default pad clearance from copper.
    let style = silkscreen::Settings::default();
    let half_stroke = style.stroke_width_nm / 2;
    let clearance = style.pad_clearance_nm + half_stroke;
    let line = |from: Point, to: Point| Primitive::Silkscreen { path: SilkPath { points: vec![from, to], closed: false } };
    let point = |x_nm, y_nm| Point { x_nm, y_nm };
    // Every land lies at or beyond this distance from the Y axis.
    let inner_edge = lands.iter().map(|land| land.center.x_nm.abs() - (land.width_nm + 1) / 2).min().unwrap_or(0);
    let half_length = (inner_edge - clearance).min(body_x.max_nm / 2);
    let edge_y = (body_y.max_nm + 1) / 2 + half_stroke;
    let mut paths = Vec::new();
    if half_length > 0 {
        paths.push(line(point(-half_length, -edge_y), point(half_length, -edge_y)));
        paths.push(line(point(-half_length, edge_y), point(half_length, edge_y)));
    }
    if family == PackageFamily::GullWing
        && let Some(first) = lands.iter().find(|land| land.number == "1")
    {
        let y = first.center.y_nm - (first.height_nm + 1) / 2 - clearance;
        let (left, right) = (first.center.x_nm - first.width_nm / 2, first.center.x_nm + first.width_nm / 2);
        paths.push(line(point(left, y), point(right, y)));
    }
    paths
}

#[cfg(test)]
mod tests;
