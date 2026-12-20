//! Revision-local options and stable schematic ordering for annotation previews.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    CommandError, MAX_REFERENCE_NUMBER, Point, Project, SheetTarget,
    schematic::{GRID_NM, SymbolPlacement, check_reference, fields},
};

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Order {
    #[default]
    AcrossThenDown,
    AcrossThenUp,
    UpThenAcross,
    DownThenAcross,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Origin {
    #[default]
    PartCenter,
    Designator,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Numbering {
    pub(super) start: Option<usize>,
    pub(super) suffix: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Options {
    order: Order,
    origin: Origin,
    pub(super) renumber_unlocked: bool,
    pub(super) reset_duplicates: bool,
    pub(super) sheets: BTreeMap<Uuid, Numbering>,
}

/// Contract for disposable settings. Only the preview token, not a second copy of these values,
/// is sent to Apply.
pub(crate) fn schema() -> Value {
    json!({"type":"object", "additionalProperties":false, "properties":{
        "order":{"type":"string", "enum":["across_then_down","across_then_up","up_then_across","down_then_across"],"default":"across_then_down"},
        "origin":{"type":"string", "enum":["part_center","designator"],"default":"part_center"},
        "renumber_unlocked":{"type":"boolean","default":false},
        "reset_duplicates":{"type":"boolean","default":false},
        "sheets":{"type":"object","maxProperties":crate::sheets::MAX_SHEETS,"propertyNames":{"format":"uuid"},"additionalProperties":{
            "type":"object","additionalProperties":false,"properties":{
                "start":{"type":"integer","minimum":1,"maximum":MAX_REFERENCE_NUMBER},
                "suffix":{"type":"string","maxLength":crate::schematic::MAX_REFERENCE}
            }
        }}
    }})
}

/// Parse bounded options and reject null starts, duplicate sheet IDs and invalid suffix text.
/// Final length is also checked after the suffix is joined to an actual prefix and number.
pub(crate) fn parse(value: &Value) -> Result<Options, String> {
    let object = value.as_object().ok_or("annotation options must be an object")?;
    if let Some(sheets) = object.get("sheets") {
        let sheets = sheets.as_object().ok_or("annotation sheet overrides must be an object")?;
        if sheets.len() > crate::sheets::MAX_SHEETS {
            return Err("too many sheet numbering overrides".into());
        }
        let mut ids = BTreeSet::new();
        for (key, numbering) in sheets {
            let id =
                crate::netlist::parse_hyphenated(key).ok_or_else(|| format!("invalid annotation sheet UUID `{key}`: expected hyphenated UUID"))?;
            // Validate the original keys before deserialization can overwrite an equal UUID.
            if !ids.insert(id) {
                return Err(format!("duplicate annotation sheet UUID `{id}`"));
            }
            if numbering.as_object().is_none_or(|numbering| numbering.get("start").is_some_and(Value::is_null)) {
                return Err("invalid sheet numbering override".into());
            }
        }
    }
    let options: Options = serde_json::from_value(value.clone()).map_err(|error| format!("invalid annotation options: {error}"))?;
    if options.renumber_unlocked && options.reset_duplicates {
        return Err("`renumber_unlocked` and `reset_duplicates` cannot be combined".into());
    }
    for numbering in options.sheets.values() {
        if numbering.start.is_some_and(|start| !(1..=MAX_REFERENCE_NUMBER).contains(&start)) {
            return Err(format!("annotation start must be between 1 and {MAX_REFERENCE_NUMBER}"));
        }
        if !numbering.suffix.is_empty() {
            check_reference(&numbering.suffix)?;
        }
    }
    Ok(options)
}

impl Options {
    /// Refuse mistyped or out-of-scope UUIDs instead of silently ignoring sheet overrides.
    pub(super) fn check_scope(&self, project: &Project, scope: Option<SheetTarget>) -> Result<(), CommandError> {
        for id in self.sheets.keys() {
            if !project.sheets().any(|sheet| sheet.target.sheet == *id) {
                return Err(CommandError::NotFound(format!("unknown annotation sheet `{id}`")));
            }
            if scope.is_some_and(|scope| scope.sheet != *id) {
                return Err(CommandError::InvalidParams(format!("annotation sheet `{id}` is outside preview scope")));
            }
        }
        Ok(())
    }

    /// Use the unit center or the same drawing-space reference anchor used by the canvas.
    pub(super) fn point(&self, unit: &SymbolPlacement) -> Point {
        match self.origin {
            Origin::PartCenter => unit.position,
            Origin::Designator => {
                let offset = fields::reference_offset(unit, || fields::field_body_bounds(unit));
                Point { x_nm: unit.position.x_nm + offset.x_nm, y_nm: unit.position.y_nm + offset.y_nm }
            }
        }
    }

    /// Sort by the nearest default schematic grid line on the principal axis, then by the
    /// exact coordinate in each lane. Positive Y points down; stable part ID breaks ties.
    pub(super) fn key(&self, at: Point) -> (i64, i64) {
        match self.order {
            Order::AcrossThenDown => (bin(at.y_nm), at.x_nm),
            Order::AcrossThenUp => (-bin(at.y_nm), at.x_nm),
            Order::UpThenAcross => (bin(at.x_nm), -at.y_nm),
            Order::DownThenAcross => (bin(at.x_nm), at.y_nm),
        }
    }
}

/// Round signed nanometers to the nearest grid line, with exact midpoints toward positive infinity.
fn bin(nm: i64) -> i64 {
    (nm + GRID_NM / 2).div_euclid(GRID_NM)
}
