//! Symbol generation in units from a validated pin table.
//!
//! Each unit in the table becomes one symbol unit: a body rectangle centred on the unit origin
//! with every pin on its stated side, pointing into the body. Native symbols keep each pin on
//! the 1.27 mm grid within 12.7 mm of the unit's centre, so a unit offers 21 x 21 pin positions.
//! A side therefore holds at most [`MAX_PINS_PER_SIDE`] pins when the neighbouring sides also
//! carry pins, and [`MAX_PINS_PER_LONE_SIDE`] when they don't. A larger side is refused with the
//! unit and side named, so the table can split those pins across more units or sides.
//!
//! The layout uses a 2.54 mm pin pitch with 2.54 mm leads when the pins fit, then a 1.27 mm
//! pitch with 2.54 mm leads, then a 1.27 mm pitch with 1.27 mm leads for the densest units.
//! Top and bottom pin names sit inside the body rotated along their leads so long names never
//! overlap neighbouring pins.
//!
//! The pin counts set the pitch, the leads and the smallest body: 10.16 mm wide and high when
//! several sides carry pins, and only what the pins need when they all sit on one side, as on a
//! connector or test point. The body then grows, one grid step at a time and only as far as the
//! 12.7 mm limit allows, until every pin name fits inside it clear of the names on the other
//! sides. Names too long for that still generate a symbol, at the size with the fewest names from
//! different sides running into each other.
//!
//! The Symbol Editor's Generate symbol and the headless `library.generate_symbol_from_pin_table`
//! command share the same action: the command returns the unsaved item and its layout.

use super::{MAX_PIN_NAME_CHARS, MAX_UNITS, PinSide, PlannedPin, Preview, preview_params};
use crate::{
    library::MAX_TERMINALS,
    library_graphics::Geometry,
    schematic::{ElectricalType, GRID_NM, MAX_PIN_OFFSET_NM, PinAppearance, PinNumber, Point},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
mod tests;

/// Most pins one generated symbol holds, matching native symbol validation.
pub const MAX_PINS: usize = MAX_TERMINALS;
/// Most pins one side of a generated unit holds while a neighbouring side also carries pins.
pub const MAX_PINS_PER_SIDE: usize = 17;
/// Most pins one side of a generated unit holds when the neighbouring sides carry none.
pub const MAX_PINS_PER_LONE_SIDE: usize = 21;
/// Grid steps from a unit's centre to the farthest pin position (12.7 mm).
const REACH: i64 = MAX_PIN_OFFSET_NM / GRID_NM;
/// Smallest body half-size in grid steps (a 10.16 mm body) for a unit with pins on several sides.
/// A unit with pins on one side gets a smaller body when its pin names fit inside that.
const MIN_HALF: i64 = 4;
/// Pin pitch and lead length in grid steps, from the roomiest layout to the densest.
const LAYOUTS: [(i64, i64); 3] = [(2, 2), (1, 2), (1, 1)];
/// Name label height for units drawn at a 1.27 mm pitch, so neighbouring labels don't overlap.
const DENSE_NAME_HEIGHT_NM: i64 = 800_000;
/// Number label height for units drawn at a 1.27 mm pitch.
const DENSE_NUMBER_HEIGHT_NM: i64 = 600_000;
/// Body inset for top and bottom pin names so [`PinAppearance::graphics`] rotates them along
/// their leads inside the body instead of drawing horizontal names that overlap neighbours.
const VERTICAL_NAME_OFFSET_NM: i64 = 400_000;
/// Space kept between the names of different sides, the same as between a name and its lead.
const NAME_CLEARANCE_NM: i64 = 400_000;

/// One pin placed by symbol generation, with its connection point and lead.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GeneratedPin {
    pub number: String,
    pub name: Option<String>,
    pub electrical_type: ElectricalType,
    pub side: PinSide,
    /// Wire connection point on the 1.27 mm grid, relative to the unit's centre.
    pub at: Point,
    pub appearance: PinAppearance,
}

/// One generated symbol unit: its body rectangle, the layout used and its pins in table order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GeneratedUnit {
    pub unit: String,
    pub body_min: Point,
    pub body_max: Point,
    /// Distance between neighbouring pins along a side: 2.54 mm, or 1.27 mm for dense units.
    pub pin_pitch_nm: i64,
    /// Lead length of every pin in the unit: 2.54 mm, or 1.27 mm for the densest units.
    pub lead_length_nm: i64,
    pub pins: Vec<GeneratedPin>,
}

impl Preview {
    /// Why this preview, although free of findings, cannot generate a symbol; `None` when it can
    /// or when findings already block it. The preview dialog and the preview command use it to
    /// report a side that holds more pins than a unit can place.
    pub fn generation_error(&self) -> Option<String> {
        let plan = self.into_import_plan(0).ok()?;
        layout_units(&plan.pins).err()
    }
}

/// Lay out every unit of a pin table. Units keep the order in which the table first names them,
/// so the first unit named becomes the symbol's default unit; pins keep their table order.
///
/// The pins are checked again here because the generate action also accepts them from live
/// commands: each needs a valid unique pin number, a name of at most 32 characters and a portable
/// unit ID. More than 1024 pins, more than 32 units or a side over its capacity is refused.
pub fn layout_units(pins: &[PlannedPin]) -> Result<Vec<GeneratedUnit>, String> {
    if pins.is_empty() {
        return Err("A pin table needs at least one pin to generate a symbol.".into());
    }
    if pins.len() > MAX_TERMINALS {
        return Err(format!("A symbol has at most {MAX_TERMINALS} pins, not {}.", pins.len()));
    }
    let mut numbers = BTreeSet::new();
    let mut unit_indices: BTreeMap<&str, usize> = BTreeMap::new();
    let mut grouped: Vec<(&str, Vec<(usize, &PlannedPin)>)> = Vec::new();
    for (index, pin) in pins.iter().enumerate() {
        if PinNumber::new(&pin.number).is_none() {
            return Err(format!("Pin number '{}' must be 1 to 8 ASCII letters, digits, '+', '-' or '_'.", pin.number));
        }
        if !numbers.insert(pin.number.as_str()) {
            return Err(format!("Pin number '{}' appears more than once.", pin.number));
        }
        if let Some(name) = &pin.name
            && (name.is_empty() || name.trim() != name || name.chars().count() > MAX_PIN_NAME_CHARS || name.chars().any(char::is_control))
        {
            return Err(format!(
                "Pin {} name must be 1 to {MAX_PIN_NAME_CHARS} characters with no surrounding spaces or control characters.",
                pin.number
            ));
        }
        if !crate::board::definition::valid_id(&pin.unit) {
            return Err(format!("Unit '{}' must be 1 to 64 lowercase letters, digits and inner hyphens.", pin.unit));
        }
        let slot = *unit_indices.entry(pin.unit.as_str()).or_insert_with(|| {
            let slot = grouped.len();
            grouped.push((pin.unit.as_str(), Vec::new()));
            slot
        });
        grouped[slot].1.push((index, pin));
    }
    if grouped.len() > MAX_UNITS {
        return Err(format!("A symbol has at most {MAX_UNITS} units, not {}.", grouped.len()));
    }
    grouped.into_iter().map(|(unit, unit_pins)| layout_unit(unit, unit_pins.into_iter())).collect()
}

/// Execute `library.generate_symbol_from_pin_table`: preview the table exactly as
/// `library.preview_pin_table` does, stage its pins as the Symbol Editor does, and lay them out
/// with [`layout_units`], the layout of the editor's Generate symbol. Nothing is written.
///
/// `item` is the unsaved authoring symbol; `draft` describes its layout. Both are null on
/// preview findings. A side over capacity is refused with the same message the editor shows.
pub fn generate_from_params(params: &Value) -> Result<Value, String> {
    use crate::authoring::{Action, Item, Kind, Session};

    let preview = preview_params(params)?;
    let header = |draft: Value, item: Option<&Item>, pin_count: usize, unit_count: usize| {
        json!({
            "delimiter": preview.delimiter.as_str(),
            "has_header": preview.has_header,
            "mapping": preview.mapping,
            "guessed_columns": preview.guessed_columns,
            "findings": preview.findings,
            "pin_count": pin_count,
            "unit_count": unit_count,
            "draft": draft,
            "item": item,
            "created": false,
            "saved": false,
        })
    };
    if !preview.findings.is_empty() {
        return Ok(header(Value::Null, None, 0, 0));
    }
    let plan = preview.into_import_plan(0)?;
    let units = layout_units(&plan.pins)?;
    let unit_order: Vec<&str> = units.iter().map(|unit| unit.unit.as_str()).collect();
    let draft = json!({
        "default_unit": unit_order.first(),
        "unit_order": unit_order,
        "units": units,
    });
    let pin_count = plan.pins.len();
    let mut editor = Session::new(Item::new(Kind::Symbol)?, false)?;
    editor.execute(editor.revision(), Action::GenerateFromPinTable { pins: plan.pins })?;
    Ok(header(draft, Some(&editor.snapshot()), pin_count, units.len()))
}

/// Pins of one unit grouped by side, each group in table order with its table index.
#[derive(Default)]
struct Sides<'a> {
    left: Vec<(usize, &'a PlannedPin)>,
    right: Vec<(usize, &'a PlannedPin)>,
    top: Vec<(usize, &'a PlannedPin)>,
    bottom: Vec<(usize, &'a PlannedPin)>,
}

/// Place one unit's pins on the roomiest layout that fits their counts, in a body sized for their
/// names.
///
/// The body grows from the smallest one that holds the pins, at most until the connection points
/// reach [`REACH`], and stops once every name is inside it and clear of the other sides' names.
/// If no size achieves that, [`body_for_names`] picks the one with the fewest conflicts. Names
/// never cause an error; only a side with too many pins does.
fn layout_unit<'a>(unit: &str, pins: impl Iterator<Item = (usize, &'a PlannedPin)>) -> Result<GeneratedUnit, String> {
    let mut sides = Sides::default();
    for (index, pin) in pins {
        match pin.side {
            PinSide::Left => sides.left.push((index, pin)),
            PinSide::Right => sides.right.push((index, pin)),
            PinSide::Top => sides.top.push((index, pin)),
            PinSide::Bottom => sides.bottom.push((index, pin)),
        }
    }
    let vertical = sides.left.len().max(sides.right.len());
    let horizontal = sides.top.len().max(sides.bottom.len());
    let occupied = [&sides.left, &sides.right, &sides.top, &sides.bottom].into_iter().filter(|side| !side.is_empty()).count();
    let floor = if occupied > 1 { MIN_HALF } else { 1 };
    let (pitch, lead, min_half_width, min_half_height) = LAYOUTS
        .iter()
        .find_map(|&(pitch, lead)| fit(vertical, horizontal, pitch, lead, floor).map(|(width, height)| (pitch, lead, width, height)))
        .ok_or_else(|| capacity_message(unit, &sides))?;

    let grid = |steps: i64| steps.checked_mul(GRID_NM).ok_or_else(|| "Symbol generation coordinate overflow.".to_owned());
    let defaults = PinAppearance::default();
    let appearance = |side: PinSide| PinAppearance {
        orientation: side.lead_orientation(),
        length_nm: lead.saturating_mul(GRID_NM),
        name_height_nm: if pitch == 1 { DENSE_NAME_HEIGHT_NM } else { defaults.name_height_nm },
        number_height_nm: if pitch == 1 { DENSE_NUMBER_HEIGHT_NM } else { defaults.number_height_nm },
        name_offset_nm: matches!(side, PinSide::Top | PinSide::Bottom).then_some(VERTICAL_NAME_OFFSET_NM),
        ..defaults.clone()
    };
    let mut slots = Vec::with_capacity(sides.left.len() + sides.right.len() + sides.top.len() + sides.bottom.len());
    let mut labels = Vec::new();
    for (group, side) in [(&sides.left, PinSide::Left), (&sides.right, PinSide::Right), (&sides.top, PinSide::Top), (&sides.bottom, PinSide::Bottom)]
    {
        let appearance = appearance(side);
        for (&(index, pin), along) in group.iter().zip(positions(group.len(), pitch)?) {
            if let Some(ink) = pin.name.as_deref().and_then(|name| name_ink(&appearance, name)) {
                labels.push(NameLabel { side, along, ink });
            }
            slots.push((index, pin, side, along, appearance.clone()));
        }
    }
    let (half_width, half_height) = body_for_names(&labels, (min_half_width, min_half_height), lead);
    let mut placed = Vec::with_capacity(slots.len());
    for (index, pin, side, along, appearance) in slots {
        let (x, y) = connection(side, along, half_width, half_height, lead);
        let generated = GeneratedPin {
            number: pin.number.clone(),
            name: pin.name.clone(),
            electrical_type: pin.electrical_type,
            side,
            at: Point { x_nm: grid(x)?, y_nm: grid(y)? },
            appearance,
        };
        placed.push((index, generated));
    }
    placed.sort_by_key(|(index, _)| *index);
    Ok(GeneratedUnit {
        unit: unit.to_owned(),
        body_min: Point { x_nm: grid(-half_width)?, y_nm: grid(-half_height)? },
        body_max: Point { x_nm: grid(half_width)?, y_nm: grid(half_height)? },
        pin_pitch_nm: grid(pitch)?,
        lead_length_nm: grid(lead)?,
        pins: placed.into_iter().map(|(_, pin)| pin).collect(),
    })
}

/// Grid position of a pin's connection point, `along` its side of a body with these half-sizes.
fn connection(side: PinSide, along: i64, half_width: i64, half_height: i64, lead: i64) -> (i64, i64) {
    match side {
        PinSide::Left => (-half_width - lead, along),
        PinSide::Right => (half_width + lead, along),
        PinSide::Top => (along, -half_height - lead),
        PinSide::Bottom => (along, half_height + lead),
    }
}

/// An axis-aligned box in nanometres, positive Y down.
#[derive(Clone, Copy)]
struct Area {
    min: Point,
    max: Point,
}

impl Area {
    fn shifted(self, by: Point) -> Self {
        let shift = |p: Point| Point { x_nm: p.x_nm.saturating_add(by.x_nm), y_nm: p.y_nm.saturating_add(by.y_nm) };
        Self { min: shift(self.min), max: shift(self.max) }
    }

    /// Whether the boxes come closer than `clearance` to each other on both axes.
    fn crowds(&self, other: &Self, clearance: i64) -> bool {
        self.min.x_nm < other.max.x_nm.saturating_add(clearance)
            && other.min.x_nm < self.max.x_nm.saturating_add(clearance)
            && self.min.y_nm < other.max.y_nm.saturating_add(clearance)
            && other.min.y_nm < self.max.y_nm.saturating_add(clearance)
    }

    /// Whether this box lies inside a body with these half-sizes, centred on the origin.
    fn within(&self, half_width_nm: i64, half_height_nm: i64) -> bool {
        self.min.x_nm >= -half_width_nm && self.max.x_nm <= half_width_nm && self.min.y_nm >= -half_height_nm && self.max.y_nm <= half_height_nm
    }
}

/// A pin name as drawn, with its pin's side and grid offset along that side.
struct NameLabel {
    side: PinSide,
    along: i64,
    /// Drawn extent relative to the pin's connection point.
    ink: Area,
}

/// Extent of the strokes that draw `name` for a pin connected at the origin, or `None` when
/// nothing is drawn. It measures the lettering of [`PinAppearance::graphics`] itself, so narrow
/// and wide characters count at their real width.
fn name_ink(appearance: &PinAppearance, name: &str) -> Option<Area> {
    let origin = Point { x_nm: 0, y_nm: 0 };
    let label = PinAppearance { show_number: false, ..appearance.clone() }
        .graphics(origin, "", Some(name))
        .into_iter()
        .find(|graphic| matches!(graphic.geometry, Geometry::Text { .. }))?;
    let pen = label.stroke_nm / 2;
    label
        .paths()
        .into_iter()
        .flatten()
        .map(|p| Area { min: p, max: p })
        .reduce(|a, b| Area {
            min: Point { x_nm: a.min.x_nm.min(b.min.x_nm), y_nm: a.min.y_nm.min(b.min.y_nm) },
            max: Point { x_nm: a.max.x_nm.max(b.max.x_nm), y_nm: a.max.y_nm.max(b.max.y_nm) },
        })
        .map(|ink| Area {
            min: Point { x_nm: ink.min.x_nm - pen, y_nm: ink.min.y_nm - pen },
            max: Point { x_nm: ink.max.x_nm + pen, y_nm: ink.max.y_nm + pen },
        })
}

/// The smallest body half-width and half-height in grid steps, from `min` up to the pin limit, at
/// which every name lies inside the body and clear of the names on the other sides.
///
/// When no size achieves that, the one with the fewest crowded pairs of names wins, then the one
/// with the fewest names leaving the body, then the smallest. If some name leaves the body anyway,
/// sizes of at least [`MIN_HALF`] go first, so an overlong name doesn't stick out of a tiny body.
/// Between equally small bodies the wider one wins. Names on the same side are not compared,
/// because the body size does not move them relative to each other.
fn body_for_names(labels: &[NameLabel], min: (i64, i64), lead: i64) -> (i64, i64) {
    let limit = REACH - lead;
    let sizes = (min.0..=limit.max(min.0)).flat_map(|width| (min.1..=limit.max(min.1)).map(move |height| (width, height)));
    sizes
        .min_by_key(|&(width, height)| {
            let areas: Vec<(PinSide, Area)> = labels
                .iter()
                .map(|label| {
                    let (x, y) = connection(label.side, label.along, width, height, lead);
                    (label.side, label.ink.shifted(Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM }))
                })
                .collect();
            let crowded: usize = areas
                .iter()
                .enumerate()
                .map(|(index, (side, area))| {
                    areas[index + 1..].iter().filter(|(other, neighbour)| other != side && area.crowds(neighbour, NAME_CLEARANCE_NM)).count()
                })
                .sum();
            let outside = areas.iter().filter(|(_, area)| !area.within(width * GRID_NM, height * GRID_NM)).count();
            let cramped = outside > 0 && width.min(height) < MIN_HALF;
            (crowded, outside, cramped, width + height, height)
        })
        .unwrap_or(min)
}

/// Smallest body half-width and half-height in grid steps when `vertical` pins per left/right side and
/// `horizontal` pins per top/bottom side fit at this pitch and lead length, or `None`. Neither is
/// smaller than `floor`.
///
/// Pins along a side sit at least one grid step inside the body's corners, and every connection
/// point stays within [`REACH`] grid steps of the centre on both axes.
fn fit(vertical: usize, horizontal: usize, pitch: i64, lead: i64, floor: i64) -> Option<(i64, i64)> {
    let floor = floor.min(REACH - lead);
    let vertical_extent = extent(vertical, pitch)?;
    let horizontal_extent = extent(horizontal, pitch)?;
    let half_height = vertical_extent.saturating_add(1).max(floor);
    let half_width = horizontal_extent.saturating_add(1).max(floor);
    let fits_vertical = vertical == 0 || (half_width.saturating_add(lead) <= REACH && vertical_extent <= REACH);
    let fits_horizontal = horizontal == 0 || (half_height.saturating_add(lead) <= REACH && horizontal_extent <= REACH);
    (fits_vertical && fits_horizontal).then_some((half_width, half_height))
}

/// Farthest grid offset from the side's middle used by `count` pins at `pitch`, rounded up.
fn extent(count: usize, pitch: i64) -> Option<i64> {
    let gaps = i64::try_from(count.saturating_sub(1)).ok()?;
    Some(gaps.checked_mul(pitch)?.checked_add(1)? / 2)
}

/// Grid offsets along one side for `count` pins at `pitch`, centred on the side's middle and
/// ordered top to bottom or left to right (positive Y points down).
fn positions(count: usize, pitch: i64) -> Result<Vec<i64>, String> {
    let overflow = || "Symbol generation coordinate overflow.".to_owned();
    let count = i64::try_from(count).map_err(|_| overflow())?;
    let span = count.saturating_sub(1).max(0).checked_mul(pitch).ok_or_else(overflow)?;
    let start = -(span / 2);
    (0..count).map(|step| step.checked_mul(pitch).and_then(|offset| start.checked_add(offset)).ok_or_else(overflow)).collect()
}

/// Name the fullest side of a unit that no layout can place, and how to fix the table.
fn capacity_message(unit: &str, sides: &Sides<'_>) -> String {
    let (count, side) = [(sides.left.len(), "left"), (sides.right.len(), "right"), (sides.top.len(), "top"), (sides.bottom.len(), "bottom")]
        .into_iter()
        .max_by_key(|(count, _)| *count)
        .unwrap_or((0, "left"));
    format!(
        "Unit '{unit}' has {count} pins on its {side} side; a generated unit holds at most {MAX_PINS_PER_SIDE} pins per side \
         ({MAX_PINS_PER_LONE_SIDE} when the neighboring sides have none), because symbol pins stay within 12.7 mm of the unit's center. \
         Split these pins across more units or sides."
    )
}
