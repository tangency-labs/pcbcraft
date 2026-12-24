//! Change or reset the shared reference text settings of several footprints in one edit.
//!
//! `pcb.set_footprint_reference_settings` touches only the settings a request names. Every other
//! setting, each reference's position and each footprint's own printed words stay as they are, so
//! one request can restyle footprints that already differ. The edit is atomic: when one footprint
//! cannot take the result, nothing changes and the refusal names every such footprint.
use super::{Size, Text};
use crate::{CommandError, Session, schematic::TextAlign};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};

#[cfg(test)]
mod tests;

/// Change or reset visibility, font, size, rotation and alignment on several footprints, in one undo step.
pub const SET_REFERENCE_SETTINGS: &str = "pcb.set_footprint_reference_settings";

/// Values to set on every addressed footprint. An absent value leaves that setting alone.
/// Height and stroke width are separate here; a footprint keeps its own other half of the pair.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default, deserialize_with = "super::present")]
    pub visible: Option<bool>,
    #[serde(default, deserialize_with = "super::present")]
    pub font: Option<String>,
    #[serde(default, deserialize_with = "super::present")]
    pub height_nm: Option<i64>,
    #[serde(default, deserialize_with = "super::present")]
    pub stroke_width_nm: Option<i64>,
    #[serde(default, deserialize_with = "super::present")]
    pub rotation: Option<u16>,
    #[serde(default, deserialize_with = "super::present")]
    pub align: Option<TextAlign>,
}

/// A setting a request can return to its inherited value. Height and stroke width are stored
/// as one pair, so `size` resets both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Setting {
    Visible,
    Font,
    Size,
    Rotation,
    Align,
}

impl Setting {
    /// The name used in requests and refusals.
    fn name(self) -> &'static str {
        match self {
            Self::Visible => "visible",
            Self::Font => "font",
            Self::Size => "size",
            Self::Rotation => "rotation",
            Self::Align => "align",
        }
    }
}

impl Settings {
    /// Describe the values a request may set. Each footprint's height and stroke pair is checked on apply.
    pub(crate) fn schema() -> Value {
        let text = Text::schema();
        let (shared, size) = (&text["properties"], &text["properties"]["size"]["properties"]);
        json!({
            "type": "object",
            "minProperties": 1,
            "additionalProperties": false,
            "properties": {
                "visible": shared["visible"],
                "font": shared["font"],
                "height_nm": size["height_nm"],
                "stroke_width_nm": size["stroke_width_nm"],
                "rotation": shared["rotation"],
                "align": shared["align"]
            }
        })
    }

    /// Describe the settings a request may reset.
    pub(crate) fn reset_schema() -> Value {
        json!({
            "type": "array",
            "minItems": 1,
            "maxItems": 5,
            "uniqueItems": true,
            "items": {"type": "string", "enum": ["visible", "font", "size", "rotation", "align"]}
        })
    }

    /// The cross-field rules of a request, as the `anyOf` and `not` members of the published
    /// parameter schema: at least one of `set` and `reset`, and no setting in both. A height or a
    /// stroke width in `set` collides with `size` in `reset`. The handler refuses the same requests.
    pub(crate) fn request_rules() -> (Value, Value) {
        let overlaps: Vec<Value> = [
            (Setting::Visible, &["visible"][..]),
            (Setting::Font, &["font"]),
            (Setting::Size, &["height_nm", "stroke_width_nm"]),
            (Setting::Rotation, &["rotation"]),
            (Setting::Align, &["align"]),
        ]
        .into_iter()
        .map(|(setting, values)| {
            let set: Vec<Value> = values.iter().map(|value| json!({"required":[value]})).collect();
            json!({"required":["set","reset"],"properties":{"set":{"anyOf":set},"reset":{"contains":{"const":setting.name()}}}})
        })
        .collect();
        (json!([{"required":["set"]},{"required":["reset"]}]), json!({"anyOf": overlaps}))
    }

    /// Decode a `set` value and reject an empty one, an unknown or null setting and any value
    /// that no footprint could take. A height and stroke width given together must fit each other.
    pub(crate) fn parse(value: &Value) -> Result<Self, String> {
        let settings: Self = serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
        if settings == Self::default() {
            return Err("Give at least one reference setting to change.".into());
        }
        // Reuse the single-footprint rules for every setting that does not depend on a footprint.
        let height_nm = settings.height_nm.unwrap_or(10_000_000);
        let probe = Text {
            text: None,
            font: settings.font.clone(),
            size: Some(Size { height_nm, stroke_width_nm: settings.stroke_width_nm.unwrap_or(1) }),
            rotation: settings.rotation,
            align: settings.align,
            visible: settings.visible,
        };
        probe.validate()?;
        Ok(settings)
    }

    /// Decode a `reset` list and reject an empty list, an unknown name or a repeated one.
    pub(crate) fn parse_reset(value: &Value) -> Result<BTreeSet<Setting>, String> {
        let names: Vec<Setting> = serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
        let reset: BTreeSet<Setting> = names.iter().copied().collect();
        if reset.is_empty() || reset.len() != names.len() {
            return Err("Give each reference setting to reset once.".into());
        }
        Ok(reset)
    }

    /// The settings this request sets, with height or stroke width counted as `size`.
    fn touched(&self) -> BTreeSet<Setting> {
        [
            (self.visible.is_some(), Setting::Visible),
            (self.font.is_some(), Setting::Font),
            (self.height_nm.is_some() || self.stroke_width_nm.is_some(), Setting::Size),
            (self.rotation.is_some(), Setting::Rotation),
            (self.align.is_some(), Setting::Align),
        ]
        .into_iter()
        .filter_map(|(set, setting)| set.then_some(setting))
        .collect()
    }

    /// Apply the resets, then the set values, to one footprint's overrides. `inherited` is the size
    /// the footprint prints with when it has no size override; it supplies the half of the pair
    /// the request did not give. The footprint's own printed words always stay. Returns `None`
    /// when no override is left, so the footprint saves as if it was never edited.
    fn applied(&self, reset: &BTreeSet<Setting>, current: Option<&Text>, inherited: Size) -> Option<Text> {
        let mut text = current.cloned().unwrap_or_default();
        for setting in reset {
            match setting {
                Setting::Visible => text.visible = None,
                Setting::Font => text.font = None,
                Setting::Size => text.size = None,
                Setting::Rotation => text.rotation = None,
                Setting::Align => text.align = None,
            }
        }
        if self.visible.is_some() {
            text.visible = self.visible;
        }
        if self.font.is_some() {
            text.font.clone_from(&self.font);
        }
        if self.height_nm.is_some() || self.stroke_width_nm.is_some() {
            let size = text.size.unwrap_or(inherited);
            text.size = Some(Size {
                height_nm: self.height_nm.unwrap_or(size.height_nm),
                stroke_width_nm: self.stroke_width_nm.unwrap_or(size.stroke_width_nm),
            });
        }
        if self.rotation.is_some() {
            text.rotation = self.rotation;
        }
        if self.align.is_some() {
            text.align = self.align;
        }
        (text != Text::default()).then_some(text)
    }
}

/// Read the request's `set` and `reset`, requiring at least one and refusing a setting named in both.
fn requested(params: &Value) -> Result<(Settings, BTreeSet<Setting>), String> {
    let set = params.get("set").map(Settings::parse).transpose()?.unwrap_or_default();
    let reset = params.get("reset").map(Settings::parse_reset).transpose()?.unwrap_or_default();
    if set == Settings::default() && reset.is_empty() {
        return Err("Give at least one reference setting to change or reset.".into());
    }
    if let Some(both) = set.touched().intersection(&reset).next() {
        return Err(format!("A reference setting cannot be changed and reset in one edit: {}.", both.name()));
    }
    Ok((set, reset))
}

/// Join every refused footprint into one message. None is cut or counted, so a caller can fix or
/// deselect each of them before it repeats the edit; the request's footprint limit bounds the text.
fn named(entries: Vec<String>) -> String {
    entries.join("; ")
}

impl Session {
    /// Change or reset shared reference text settings on every addressed footprint as one undo step.
    /// Positions and custom printed words are never changed. A stale revision, an unknown board or
    /// footprint, an invalid request, or a footprint that cannot take the result refuses the whole
    /// edit; one refusal names every unknown ID and every such footprint with its reason. A request that changes nothing is
    /// accepted without an undo step.
    pub(crate) fn set_footprint_reference_settings(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let (set, reset) = requested(params).map_err(CommandError::InvalidParams)?;
        let requested_ids =
            params["footprints"].as_array().filter(|ids| !ids.is_empty()).ok_or_else(|| CommandError::NotFound("unknown footprint ID".into()))?;
        let placements = &project.board.footprints;
        let mut indexes = BTreeSet::new();
        let mut unknown = Vec::new();
        for id in requested_ids {
            let index = id
                .as_str()
                .and_then(|id| crate::schematic::wiring::parse_id(id, "footprint-"))
                .and_then(|id| placements.binary_search_by_key(&id, |footprint| footprint.id).ok());
            match index {
                Some(index) => {
                    indexes.insert(index);
                }
                None => unknown.push(id.as_str().map_or_else(|| id.to_string(), str::to_owned)),
            }
        }
        let style = project.board.silkscreen.unwrap_or_default();
        let inherited = Size { height_nm: style.text_height_nm, stroke_width_nm: style.stroke_width_nm };
        let mut edited = Vec::new();
        let mut refused = Vec::new();
        for index in indexes {
            let current = &placements[index];
            let mut footprint = current.clone();
            footprint.reference_text = set.applied(&reset, current.reference_text.as_ref(), inherited);
            if footprint.reference_text == current.reference_text {
                continue;
            }
            let problem = match &footprint.reference_text {
                Some(_) if project.board.definition_for(current).is_none() => Some("it has no native footprint definition".to_owned()),
                Some(text) => text.validate().err().or_else(|| (!footprint.valid()).then(|| "its reference appearance is invalid".to_owned())),
                None => None,
            };
            match problem {
                Some(problem) => refused.push((current.id, problem)),
                None => edited.push((index, footprint)),
            }
        }
        let board = project.board_view(target);
        let entries: Vec<String> = refused
            .into_iter()
            .map(|(id, problem)| {
                let id = format!("footprint-{id}");
                let reference = board.and_then(|board| board.footprint(&id)).map(|footprint| footprint.reference.into_owned()).unwrap_or_default();
                format!("{reference} ({id}): {problem}")
            })
            .collect();
        // Unknown IDs and footprints that cannot take the result go into one refusal, so it is the whole list.
        if !unknown.is_empty() {
            let also = if entries.is_empty() { String::new() } else { format!(". These footprints cannot take the result: {}", named(entries)) };
            return Err(CommandError::NotFound(format!("unknown footprint ID: {}{also}", named(unknown))));
        }
        if !entries.is_empty() {
            return Err(CommandError::InvalidParams(format!("No reference settings were changed. {}", named(entries))));
        }
        if edited.is_empty() {
            return Ok(());
        }
        let mut next = project.clone();
        let footprints = &mut Arc::make_mut(&mut next.board).footprints;
        for (index, footprint) in edited {
            footprints[index] = footprint;
        }
        self.change(next)?;
        Ok(())
    }
}
