//! Free text notes on schematic sheets and their shared revision-checked commands.
//!
//! A note carries no electrical meaning: it joins no net, takes no wire and is skipped by
//! connectivity, checks and netlists. Its lettering uses the library text geometry, so the
//! canvas, extents and PDF export agree with the text drawn inside symbols.
use crate::library_graphics::{Fill, Geometry, Graphic};
use crate::schematic::{Point, TextAlign};
use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Place a free text note on a sheet.
pub const ADD: &str = "schematic.place_text";
/// Change a note's text, appearance, orientation or position.
pub const SET: &str = "schematic.set_text";
/// Remove a note.
pub const DELETE: &str = "schematic.delete_text";
/// Per-sheet limit independent of component, wire and label counts.
pub const MAX_TEXTS: usize = 256;
/// Height of a new note: the default height of schematic field and net-name text.
pub const DEFAULT_HEIGHT_NM: i64 = 1_270_000;
/// Longest note, in characters; the library text limit.
pub const MAX_CHARS: usize = 128;
/// Smallest and largest letter height; the library text limits.
pub const HEIGHT_RANGE_NM: std::ops::RangeInclusive<i64> = 100_000..=10_000_000;

/// One line of free text anchored on a sheet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Text {
    pub id: u64,
    pub text: String,
    pub at: Point,
    /// Counterclockwise quarter turn on the sheet.
    pub rotation: u16,
    pub height_nm: i64,
    /// Which part of the line sits on the anchor before rotation.
    pub align: TextAlign,
}

impl Text {
    /// Stable command identity independent of the displayed text.
    pub fn object_id(&self) -> String {
        format!("text-{}", self.id)
    }

    /// Editable properties in the shared command format.
    pub fn inspect(&self) -> Value {
        json!({"id":self.object_id(),"text":self.text,"at":self.at,"rotation":self.rotation,"height_nm":self.height_nm,"align":self.align})
    }

    /// The counterclockwise angle and alignment the note is drawn with. A half turn keeps the
    /// lettering upright and moves it to the other side of its anchor instead of turning it
    /// upside down, so 180 and 270 degrees read like 0 and 90.
    pub fn drawn(&self) -> (u16, TextAlign) {
        if self.rotation < 180 {
            return (self.rotation, self.align);
        }
        let align = match self.align {
            TextAlign::Start => TextAlign::End,
            TextAlign::End => TextAlign::Start,
            TextAlign::Middle => TextAlign::Middle,
        };
        (self.rotation - 180, align)
    }

    /// The library lettering this note draws, with a stroke proportional to its height. Library
    /// text turns clockwise on the Y-down sheet, so the angle is negated.
    pub fn graphic(&self) -> Graphic {
        let (degrees, align) = self.drawn();
        Graphic {
            geometry: Geometry::Text { at: self.at, text: self.text.clone(), height_nm: self.height_nm, rotation: (360 - degrees) % 360, align },
            stroke_nm: (self.height_nm / 8).max(1),
            fill: Fill::None,
        }
    }

    /// Apply the library text rules, quarter turns and the schematic coordinate bounds. Text and
    /// height are checked first so their messages say what to change.
    pub fn validate(&self) -> Result<(), String> {
        if self.text.trim().is_empty() || self.text.chars().count() > MAX_CHARS || self.text.chars().any(char::is_control) {
            return Err(format!("Enter 1–{MAX_CHARS} characters of text on one line."));
        }
        if !HEIGHT_RANGE_NM.contains(&self.height_nm) {
            return Err("Text height must be from 0.1 mm to 10 mm.".into());
        }
        if !matches!(self.rotation, 0 | 90 | 180 | 270) {
            return Err("Text rotation must be 0, 90, 180 or 270 degrees.".into());
        }
        if !wire::valid_point(&self.at) || self.graphic().validate(schematic::SHEET_EDGE_NM).is_err() {
            return Err("Text extends outside the schematic area.".into());
        }
        Ok(())
    }

    /// Reflect a note across one screen axis about a doubled pivot. The anchor moves; the
    /// lettering keeps reading left to right or bottom to top, so a line along the mirrored
    /// axis swaps which end sits on its anchor.
    pub(crate) fn mirrored(&self, at: Point, axis: schematic::MirrorAxis) -> Self {
        let along = match axis {
            schematic::MirrorAxis::Horizontal => matches!(self.rotation, 0 | 180),
            schematic::MirrorAxis::Vertical => matches!(self.rotation, 90 | 270),
        };
        let align = match (along, self.align) {
            (true, TextAlign::Start) => TextAlign::End,
            (true, TextAlign::End) => TextAlign::Start,
            (_, align) => align,
        };
        Self { at, align, ..self.clone() }
    }
}

impl Project {
    /// Notes on the addressed schematic sheet, in ascending identity order.
    pub fn texts(&self) -> &[Text] {
        &self.texts
    }

    /// Validate every sheet's notes before adoption; codecs also check IDs against other objects.
    pub(crate) fn validate_texts(&self) -> Result<(), String> {
        for sheet in self.sheets.iter() {
            if sheet.texts.len() > MAX_TEXTS {
                return Err(format!("a sheet holds at most {MAX_TEXTS} text notes"));
            }
            let mut ids = BTreeSet::new();
            for text in sheet.texts.iter() {
                persistence::validate_id(&mut ids, text.id)?;
                text.validate()?;
            }
        }
        Ok(())
    }
}

/// Read an optional parameter, keeping the current value when it is omitted.
fn optional<T: serde::de::DeserializeOwned>(params: &Value, key: &str, current: T) -> Result<T, CommandError> {
    match params.get(key) {
        Some(value) => serde_json::from_value(value.clone()).map_err(|_| CommandError::InvalidParams(format!("invalid text {key}"))),
        None => Ok(current),
    }
}

impl Session {
    /// Place, edit or delete one note as a single undo step. Unknown or foreign IDs, invalid
    /// text and stale revisions leave the snapshot intact; an unchanged edit records nothing.
    pub(crate) fn edit_text(&mut self, command: &str, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let mut project = self.open_project()?.clone();
        let index = if command == ADD {
            None
        } else {
            let id = params["id"].as_str().and_then(|id| schematic::wiring::parse_id(id, "text-"));
            Some(
                project
                    .texts
                    .iter()
                    .position(|text| Some(text.id) == id)
                    .ok_or_else(|| CommandError::NotFound("unknown text on this sheet".into()))?,
            )
        };
        match index {
            Some(index) if command == DELETE => {
                Arc::make_mut(&mut project.sheet_mut().texts).remove(index);
            }
            _ => {
                if index.is_none() && project.texts.len() >= MAX_TEXTS {
                    return Err(CommandError::CapExceeded(format!("sheet already has {MAX_TEXTS} text notes")));
                }
                let current = index.map(|index| project.texts[index].clone());
                let text = Text {
                    id: match &current {
                        Some(text) => text.id,
                        None => self.next_object_id()?,
                    },
                    text: params["text"].as_str().unwrap_or_default().into(),
                    at: Point { x_nm: params["x_nm"].as_i64().unwrap_or_default(), y_nm: params["y_nm"].as_i64().unwrap_or_default() },
                    rotation: optional(params, "rotation", current.as_ref().map_or(0, |text| text.rotation))?,
                    height_nm: optional(params, "height_nm", current.as_ref().map_or(DEFAULT_HEIGHT_NM, |text| text.height_nm))?,
                    align: optional(params, "align", current.as_ref().map_or(TextAlign::Start, |text| text.align))?,
                };
                text.validate().map_err(CommandError::InvalidParams)?;
                match index {
                    Some(index) if project.texts[index] == text => return Ok(()),
                    Some(index) => Arc::make_mut(&mut project.sheet_mut().texts)[index] = text,
                    None => Arc::make_mut(&mut project.sheet_mut().texts).push(text),
                }
            }
        }
        self.change(project)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
