//! KiCad buses, bus entries and bus labels (#43), as the public schematic format describes them:
//! a `bus` is a polyline, a `bus_entry` a diagonal from `at` to `at + size`, and a local label
//! whose anchor lies on a bus names it.
//!
//! None of them joins a net, so the wiring and the net check run without them; they are drawn
//! after the wiring. What has no exact native form is refused: diagonal buses, entries other
//! than 2.54 mm on each axis, labels on a bus that are not vector names such as `D[0..7]`,
//! global labels on a bus, buses that collapse to one point, and bus names (vector or brace
//! group) on hierarchical labels and sheet pins, or either of them on a bus.

use super::{Builder, Refusals, exact_mm};
use crate::CommandError;
use crate::buses::{self as native, Direction};
use crate::net_labels::bus;
use pcbcraft_kicad::Point;
use pcbcraft_kicad::schematic::{Label, LabelKind, Schematic};
use serde_json::json;
use std::collections::BTreeSet;

/// What the importer draws after the wiring.
#[derive(Default)]
pub(super) struct Plan {
    buses: Vec<Vec<Point>>,
    /// Each entry's bus end and the way it leaves the bus.
    entries: Vec<(Point, Direction)>,
    /// Local labels on a bus, taken out of the file's labels.
    labels: Vec<Label>,
}

impl Plan {
    /// Where ordinary wires meet the planned entries: a wire end there touches an entry.
    pub(super) fn entry_wire_ends(&self) -> BTreeSet<Point> {
        self.entries
            .iter()
            .map(|(at, direction)| {
                let (x, y) = direction.signs();
                Point { x_nm: at.x_nm + x * native::ENTRY_SIZE_NM, y_nm: at.y_nm + y * native::ENTRY_SIZE_NM }
            })
            .collect()
    }
}

/// Whether a name is a bus name: a vector such as `D[0..7]` or a brace group such as
/// `{SDA SCL}` or `I2C{SDA SCL}`, which KiCad also treats as a bus. This is by syntax alone,
/// so a vector beyond the native member limit (`D[0..127]`) is still a bus name and refused
/// rather than imported as a scalar label. Formatting and variable braces do not introduce
/// group buses: `~{RESET}`, `V_{out}` and `${NET}` are scalar text syntax.
pub(super) fn bus_name(name: &str) -> bool {
    bus::members(name).is_ok() || vector_syntax(name) || group_syntax(name)
}

/// Recognize group braces only outside complete text/variable groups. Braces inside an
/// overbar or script are text, including literal nested braces, rather than a second bus.
fn group_syntax(name: &str) -> bool {
    if !name.ends_with('}') {
        return false;
    }
    let mut text_depth = 0;
    for (index, ch) in name.char_indices() {
        if text_depth > 0 {
            match ch {
                '{' => text_depth += 1,
                '}' => text_depth -= 1,
                _ => {}
            }
        } else if ch == '{' {
            if pcbcraft_text::text_brace(name, index) {
                text_depth = 1;
            } else {
                return true;
            }
        }
    }
    false
}

/// Whether a name has the vector form `PREFIX[A..B]` with whole-number bounds, whatever
/// its member count.
fn vector_syntax(name: &str) -> bool {
    let Some(inner) = name.strip_suffix(']').and_then(|rest| rest.rsplit_once('[')).map(|(_, inner)| inner) else { return false };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    inner.split_once("..").is_some_and(|(from, to)| digits(from) && digits(to))
}

/// A position for refusal messages.
fn mm(p: Point) -> String {
    format!("({} mm, {} mm)", exact_mm(p.x_nm), exact_mm(p.y_nm))
}

/// Whether a point lies on an orthogonal polyline, ends and corners included.
fn on(points: &[Point], at: Point) -> bool {
    points.windows(2).any(|leg| {
        let (a, b) = (leg[0], leg[1]);
        let between = |p: i64, a: i64, b: i64| a.min(b) <= p && p <= a.max(b);
        (a.x_nm == b.x_nm && at.x_nm == a.x_nm && between(at.y_nm, a.y_nm, b.y_nm))
            || (a.y_nm == b.y_nm && at.y_nm == a.y_nm && between(at.x_nm, a.x_nm, b.x_nm))
    })
}

/// The direction with these steps along X (right) and Y (down).
fn direction(x: i64, y: i64) -> Direction {
    match (x > 0, y > 0) {
        (true, false) => Direction::UpRight,
        (true, true) => Direction::DownRight,
        (false, true) => Direction::DownLeft,
        (false, false) => Direction::UpLeft,
    }
}

/// Read the file's buses, entries and bus labels into a plan, taking the bus labels out of
/// `schematic.labels` so the wiring and the net check never see them. Adds a refusal for
/// whatever has no exact native form; `interface` holds the sheet's hierarchical labels and
/// `sheet_pins` the names and positions of its sheet symbols' pins, both already set aside by
/// the caller. A bus name or a position on a bus refuses either kind. Past the bus or entry
/// limit it returns after that refusal, without the per-item checks.
pub(super) fn plan(schematic: &mut Schematic, interface: &[(String, Point)], sheet_pins: &[(String, Point)], refusals: &mut Refusals) -> Plan {
    let mut plan = Plan::default();
    for line in &schematic.buses {
        let mut points: Vec<Point> = Vec::with_capacity(line.points.len());
        for &p in &line.points {
            if points.last() != Some(&p) {
                points.push(p);
            }
        }
        if points.len() < 2 {
            if let Some(&at) = points.first() {
                refusals.add(format!("a bus at {} has no length", mm(at)));
            }
            continue;
        }
        if let Some(leg) = points.windows(2).find(|leg| leg[0].x_nm != leg[1].x_nm && leg[0].y_nm != leg[1].y_nm) {
            refusals.add(format!("a bus from {} to {} is diagonal", mm(leg[0]), mm(leg[1])));
            continue;
        }
        if points.len() > native::MAX_POINTS {
            refusals.add(format!("a bus from {} has more than {} points", mm(points[0]), native::MAX_POINTS));
            continue;
        }
        plan.buses.push(points);
    }
    if plan.buses.len() > native::MAX_BUSES {
        refusals.add(format!("it has {} bus lines; a sheet holds at most {}", plan.buses.len(), native::MAX_BUSES));
    }
    if schematic.bus_entries.len() > native::MAX_ENTRIES {
        refusals.add(format!("it has {} bus entries; a sheet holds at most {}", schematic.bus_entries.len(), native::MAX_ENTRIES));
    }
    // Past a size limit the import is already refused: stop before the per-item geometry
    // searches, so their work stays bounded. The labels stay as they were.
    if plan.buses.len() > native::MAX_BUSES || schematic.bus_entries.len() > native::MAX_ENTRIES {
        return plan;
    }
    // Search the normalized buses that will import: duplicate points removed, within the
    // native point limit. A refused line is never scanned.
    let buses = plan.buses.clone();
    let on_bus = |at: Point| buses.iter().any(|points| on(points, at));
    for entry in &schematic.bus_entries {
        if entry.size.x_nm.abs() != native::ENTRY_SIZE_NM || entry.size.y_nm.abs() != native::ENTRY_SIZE_NM {
            refusals.add(format!("the bus entry at {} isn't 2.54 mm along each axis", mm(entry.at)));
            continue;
        }
        let end = Point { x_nm: entry.at.x_nm + entry.size.x_nm, y_nm: entry.at.y_nm + entry.size.y_nm };
        // The end on a bus is the bus end; an entry on no bus keeps `at` there and is reported
        // by the bus check, as KiCad's own check reports it.
        plan.entries.push(if on_bus(end) && !on_bus(entry.at) {
            (end, direction(-entry.size.x_nm, -entry.size.y_nm))
        } else {
            (entry.at, direction(entry.size.x_nm, entry.size.y_nm))
        });
    }
    let mut labels = Vec::with_capacity(schematic.labels.len());
    for label in std::mem::take(&mut schematic.labels) {
        let vector = bus::members(&label.name).is_ok();
        match (on_bus(label.at), label.kind) {
            (true, LabelKind::Local) if vector => plan.labels.push(label),
            (true, LabelKind::Local) => {
                refusals.add(format!("label `{}` is on a bus but isn't a vector bus name such as D[0..7]", truncated(&label.name)));
            }
            (true, _) => refusals.add(format!("global label `{}` is on a bus; only local bus labels import", truncated(&label.name))),
            (false, _) if vector || bus_name(&label.name) => {
                refusals.add(format!("label `{}` has a bus name but isn't on a bus", truncated(&label.name)));
            }
            (false, _) => labels.push(label),
        }
    }
    schematic.labels = labels;
    for (name, at) in interface {
        if bus_name(name) || on_bus(*at) {
            refusals.add(format!("hierarchical label `{}` carries a bus, which hierarchical sheets don't pass yet", truncated(name)));
        }
    }
    for (name, at) in sheet_pins {
        if bus_name(name) || on_bus(*at) {
            refusals.add(format!("sheet pin `{}` carries a bus, which hierarchical sheets don't pass yet", truncated(name)));
        }
    }
    plan
}

/// A name cut to 40 characters for a refusal.
fn truncated(name: &str) -> String {
    name.chars().take(40).collect()
}

impl Builder {
    /// Draw the planned buses and entries and place the bus labels, in file order.
    pub(super) fn buses(&mut self, plan: &Plan, report: &mut super::Report) -> Result<(), CommandError> {
        for points in &plan.buses {
            let points: Vec<_> = points.iter().map(|p| json!({"x_nm": p.x_nm, "y_nm": p.y_nm})).collect();
            self.apply(native::DRAW, json!({"points": points}), "drawing a bus")?;
        }
        for (at, direction) in &plan.entries {
            self.apply(native::PLACE_ENTRY, json!({"x_nm": at.x_nm, "y_nm": at.y_nm, "direction": direction}), "placing a bus entry")?;
        }
        for label in &plan.labels {
            let rotation = super::label_rotation(label, report);
            let params = json!({"name": label.name, "style": "bus", "x_nm": label.at.x_nm, "y_nm": label.at.y_nm, "rotation": rotation,
                "text": super::label_layout(label, rotation)});
            self.apply(crate::net_labels::ADD, params, &format!("placing bus label {}", label.name))?;
        }
        Ok(())
    }
}
