//! "Arrange on Circle…" puts the selected footprints at even angles around a point. The engine
//! places and checks them; this form edits the request and shows the dry run's places.

use crate::{Dialog, PcbApp, ViewId, Workspace, library_editors::parse_mdeg};
use egui::{Pos2, Stroke, Ui};
use pcbcraft_chrome::{
    automation, controls, properties, shell,
    units::{self, Unit},
};
use pcbcraft_engine::{
    ARRANGE_ON_CIRCLE,
    board::view::{BoardTarget, BoardView},
    footprint_circle::{Facing, MAX_FOOTPRINTS, MAX_RADIUS_NM, Order},
    schematic::{MAX_CENTER_NM, Point},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Shown in place of the result once the view shows another board.
const GONE: &str = "The view no longer shows this board. Cancel and open Arrange on Circle again.";
/// Radius offered when the selected footprints all lie on one point.
const FALLBACK_RADIUS_NM: i64 = 10_000_000;

const SPACINGS: [(bool, &str, &str); 2] = [(false, "even", "Full circle"), (true, "step", "Set angle")];
const DIRECTIONS: [(bool, &str, &str); 2] = [(false, "counterclockwise", "Counterclockwise"), (true, "clockwise", "Clockwise")];
const FACINGS: [(Facing, &str, &str); 3] =
    [(Facing::Keep, "keep", "Keep rotation"), (Facing::Center, "center", "Face the center"), (Facing::Outward, "outward", "Face outward")];
const ORDERS: [(Order, &str, &str); 2] = [(Order::Reference, "reference", "By reference"), (Order::Current, "current", "Current position")];

/// The dry run of one request: its places as outlines to draw, and what it warns about.
#[derive(Debug)]
struct Preview {
    /// Each footprint's pad outlines at its new place, in order around the circle.
    pads: Vec<Vec<[Point; 4]>>,
    center: Point,
    radius_nm: i64,
    overlaps: usize,
}

#[derive(Debug)]
pub(super) struct Edit {
    pub(super) view: ViewId,
    board: BoardTarget,
    footprints: Vec<String>,
    unit: Unit,
    x: String,
    y: String,
    radius: String,
    start: String,
    /// Use `step` between footprints instead of spreading them over the full circle.
    stepped: bool,
    step: String,
    clockwise: bool,
    facing: Facing,
    turn: String,
    order: Order,
    /// The revision and request the preview is for.
    key: Option<(u64, Value)>,
    preview: Result<Preview, String>,
}

impl Edit {
    /// The view that opened the form.
    pub(super) fn view(&self) -> ViewId {
        self.view
    }

    /// The live target prefix `arrange_circle:<view>` of this form's controls.
    fn scope(&self) -> String {
        format!("arrange_circle:{}", self.view.0)
    }

    /// The form's Cancel target, which `editor.inspect` reports as the dialog's dismiss.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }

    /// The command parameters the fields describe, without revision, or the first field that
    /// cannot be read.
    fn request(&self) -> Result<Value, String> {
        let center = json!({"x_nm":length(&self.x, self.unit, "X", -MAX_CENTER_NM..=MAX_CENTER_NM)?,
            "y_nm":length(&self.y, self.unit, "Y", -MAX_CENTER_NM..=MAX_CENTER_NM)?});
        let mut params = json!({"board":self.board.board,"footprints":self.footprints,"center":center,
            "radius_nm":length(&self.radius, self.unit, "Radius", 1..=MAX_RADIUS_NM)?,
            "start_mdeg":parse_mdeg(&self.start).map_err(|error| format!("Start angle {error}"))?,
            "clockwise":self.clockwise,"facing":self.facing,"order":self.order});
        if self.stepped {
            let step = parse_mdeg(&self.step).map_err(|error| format!("Angle between {error}"))?;
            if step == 0 {
                return Err("Angle between must be greater than 0°.".into());
            }
            params["step_mdeg"] = json!(step);
        }
        if self.facing != Facing::Keep {
            let turn = self.turn.trim().trim_end_matches('°').trim_end().parse::<u16>().ok().filter(|turn| *turn < 360);
            params["rotation"] = json!(turn.ok_or("Extra turn must be a whole number of degrees from 0 to 359.")?);
        }
        Ok(params)
    }
}

/// A length in the form's display units, within `range`.
fn length(text: &str, unit: Unit, name: &str, range: std::ops::RangeInclusive<i64>) -> Result<i64, String> {
    let value = units::parse_length(text.trim(), unit).map_err(|error| format!("{name}: {error}"))?;
    if range.contains(&value) {
        Ok(value)
    } else if *range.start() > 0 {
        Err(format!("{name} must be greater than 0 and at most {}.", units::label(*range.end(), unit)))
    } else {
        Err(format!("{name} must be within ±{}.", units::label(*range.end(), unit)))
    }
}

/// The middle of `points` and their mean distance from it, both rounded to hundredths of a
/// millimetre or whole mils so that the fields start with short numbers.
fn fitted(points: &[Point], unit: Unit) -> (Point, i64) {
    let count = points.len().max(1) as i128;
    let mean = |axis: fn(&Point) -> i64| (points.iter().map(|point| i128::from(axis(point))).sum::<i128>() / count) as i64;
    let grain = match unit {
        Unit::Mm => 10_000,
        Unit::Mil => 25_400,
    };
    let round = |nm: i64| (nm as f64 / grain as f64).round() as i64 * grain;
    let center = Point { x_nm: round(mean(|point| point.x_nm)), y_nm: round(mean(|point| point.y_nm)) };
    let distance = |point: &Point| ((point.x_nm - center.x_nm) as f64).hypot((point.y_nm - center.y_nm) as f64);
    let radius = round((points.iter().map(distance).sum::<f64>() / count as f64) as i64);
    (center, if radius == 0 { round(FALLBACK_RADIUS_NM) } else { radius })
}

/// Half the side of the square that stands for a pad without copper, or a footprint without pads.
const MARKER_HALF_NM: i64 = 250_000;

/// A small square around `at`.
fn marker(at: Point) -> [Point; 4] {
    [(-1, -1), (1, -1), (1, 1), (-1, 1)].map(|(x, y)| Point { x_nm: at.x_nm + x * MARKER_HALF_NM, y_nm: at.y_nm + y * MARKER_HALF_NM })
}

/// The pads of each placed footprint in a dry run's reply, moved to where it puts them. A pad
/// without copper, and the origin of a footprint without pads, get a [`marker`].
fn moved_pads(board: BoardView<'_>, reply: &Value) -> Vec<Vec<[Point; 4]>> {
    let footprints: BTreeMap<_, _> = board.footprints().map(|footprint| (footprint.id.clone(), footprint)).collect();
    let places = reply["placement"]["footprints"].as_array().map_or(&[][..], Vec::as_slice);
    places
        .iter()
        .filter_map(|place| {
            let footprint = footprints.get(place["footprint"].as_str()?)?;
            let (x, y, rotation) = (place["x_nm"].as_i64()?, place["y_nm"].as_i64()?, place["rotation"].as_i64()?);
            // Rotations count counterclockwise while board Y points down.
            let (sin, cos) = ((rotation - i64::from(footprint.rotation)) as f64).to_radians().sin_cos();
            let moved = |point: Point| {
                let [dx, dy] = [point.x_nm - footprint.position.x_nm, point.y_nm - footprint.position.y_nm].map(|n| n as f64);
                Point { x_nm: x + (dx * cos + dy * sin).round() as i64, y_nm: y + (dy * cos - dx * sin).round() as i64 }
            };
            let mut pads: Vec<_> =
                footprint.pads.iter().map(|pad| pad.copper.map_or_else(|| marker(moved(pad.center)), |corners| corners.map(moved))).collect();
            if pads.is_empty() {
                pads.push(marker(moved(footprint.position)));
            }
            Some(pads)
        })
        .collect()
}

impl PcbApp {
    /// Open the form for the active board view's selected footprints, with the circle that
    /// already runs closest to them. Does nothing with fewer than two selected or another
    /// dialog open.
    pub(super) fn begin_arrange_circle(&mut self) {
        let view = &self.views.active;
        if !matches!(self.dialog, Dialog::None) || view.workspace != Workspace::Board {
            return;
        }
        let Some(target) = view.board.target else { return };
        let Some(board) = self.session.project().and_then(|project| project.board_view(target)) else { return };
        let selected: Vec<_> = board.footprints().filter(|footprint| view.board.selection.contains(&footprint.id)).collect();
        if selected.len() < 2 {
            return;
        }
        let unit = self.preferences.units;
        let (center, radius) = fitted(&selected.iter().map(|footprint| footprint.position).collect::<Vec<_>>(), unit);
        self.message = None;
        self.dialog = Dialog::ArrangeCircle(Box::new(Edit {
            view: view.id(),
            board: target,
            footprints: selected.into_iter().map(|footprint| footprint.id).collect(),
            unit,
            x: units::edit_label(center.x_nm, unit),
            y: units::edit_label(center.y_nm, unit),
            radius: units::edit_label(radius, unit),
            start: "0".into(),
            stepped: false,
            step: "30".into(),
            clockwise: false,
            facing: Facing::Keep,
            turn: "0".into(),
            order: Order::Reference,
            key: None,
            preview: Err(String::new()),
        }));
    }

    /// Dry-run the request again when a field or the project changed, and return whether it
    /// was. Never changes the project or its history.
    fn refresh_arrange_circle(&mut self, edit: &mut Edit) -> bool {
        let revision = self.session.revision();
        let request = match edit.request() {
            Ok(request) => request,
            Err(error) => {
                let changed = edit.preview.as_ref().err() != Some(&error);
                (edit.key, edit.preview) = (None, Err(error));
                return changed;
            }
        };
        let key = (revision, request);
        if edit.key.as_ref() == Some(&key) {
            return false;
        }
        let mut params = key.1.clone();
        params["dry_run"] = json!(true);
        params["expected_revision"] = json!(revision);
        let reply = self.session.execute(ARRANGE_ON_CIRCLE, &params).map_err(|error| error.to_string());
        edit.preview = reply.map(|reply| {
            let board = self.session.project().and_then(|project| project.board_view(edit.board));
            Preview {
                pads: board.map(|board| moved_pads(board, &reply)).unwrap_or_default(),
                center: Point {
                    x_nm: params["center"]["x_nm"].as_i64().unwrap_or_default(),
                    y_nm: params["center"]["y_nm"].as_i64().unwrap_or_default(),
                },
                radius_nm: params["radius_nm"].as_i64().unwrap_or_default(),
                overlaps: reply["courtyard_overlaps"]["count"].as_u64().unwrap_or_default() as usize,
            }
        });
        edit.key = Some(key);
        true
    }

    /// Render the form and arrange through the shared engine command at the previewed
    /// revision. An Arrange click in the frame that changed a field is ignored, so only places
    /// that were shown are applied. Cancel and closing change nothing.
    pub(super) fn arrange_circle_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let current = self.views.view(edit.view).is_some_and(|view| view.workspace == Workspace::Board && view.board.target == Some(edit.board));
        let scope = edit.scope();
        let (mut submit, mut cancel) = (false, false);
        let body = |ui: &mut Ui, edit: &mut Box<Edit>| {
            properties::label_column(ui, ui.available_width() * 0.4, |ui| fields(ui, edit, &scope));
            ui.add_space(6.0);
            properties::preview(ui, |painter, rect| {
                if let Ok(preview) = &edit.preview {
                    paint(painter, rect, preview);
                }
            });
        };
        let closing = shell::form_dialog_width(ctx, "arrange_circle_dialog", "Arrange on Circle", 440.0, &mut edit, body, |ui, edit| {
            match &edit.preview {
                _ if !current => {
                    ui.label(shell::error(GONE));
                }
                Err(error) if !error.is_empty() => {
                    ui.label(shell::error(error.as_str()));
                }
                Ok(preview) if preview.overlaps > 0 => {
                    ui.label(format!("Overlapping courtyards: {}", preview.overlaps));
                }
                _ => {}
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let arrange = ui.add_enabled(current && edit.preview.is_ok(), controls::action("Arrange", true));
                let dismiss = ui.add(controls::action("Cancel", false));
                automation::publish(ui, &arrange, format!("{scope}:ok"));
                automation::publish(ui, &dismiss, edit.dismiss_target());
                submit = arrange.clicked();
                cancel = dismiss.clicked();
            });
        });
        if closing || cancel {
            return;
        }
        if current && self.refresh_arrange_circle(&mut edit) {
            ctx.request_repaint();
            submit = false;
        }
        if submit
            && current
            && edit.preview.is_ok()
            && let Some((revision, mut params)) = edit.key.clone()
        {
            params["expected_revision"] = json!(revision);
            match self.run_project_command(ARRANGE_ON_CIRCLE, &params, None) {
                None => return,
                Some(error) => {
                    self.message = None;
                    edit.preview = Err(error.to_string());
                }
            }
        }
        self.dialog = Dialog::ArrangeCircle(edit);
    }
}

/// The circle, the spacing around it and how footprints turn.
fn fields(ui: &mut Ui, edit: &mut Edit, scope: &str) {
    let symbol = edit.unit.symbol();
    properties::named_text(ui, &format!("Center X ({symbol})"), &mut edit.x, format!("{scope}:x"));
    properties::named_text(ui, &format!("Center Y ({symbol})"), &mut edit.y, format!("{scope}:y"));
    properties::named_text(ui, &format!("Radius ({symbol})"), &mut edit.radius, format!("{scope}:radius"));
    properties::named_text(ui, "Start angle (°)", &mut edit.start, format!("{scope}:start"));
    pick(ui, "Spacing", &mut edit.stepped, &SPACINGS, &format!("{scope}:spacing"));
    if edit.stepped {
        properties::named_text(ui, "Angle between (°)", &mut edit.step, format!("{scope}:step"));
    }
    pick(ui, "Direction", &mut edit.clockwise, &DIRECTIONS, &format!("{scope}:direction"));
    pick(ui, "Rotation", &mut edit.facing, &FACINGS, &format!("{scope}:facing"));
    if edit.facing != Facing::Keep {
        properties::named_text(ui, "Extra turn (°)", &mut edit.turn, format!("{scope}:turn"));
    }
    pick(ui, "Order", &mut edit.order, &ORDERS, &format!("{scope}:order"));
}

/// A labelled dropdown over typed choices (value, stable key, label), with each option
/// published as `{handle}:{key}`.
fn pick<T: Copy + PartialEq>(ui: &mut Ui, label: &str, value: &mut T, choices: &[(T, &str, &str)], handle: &str) {
    let options: Vec<(&str, String)> = choices.iter().map(|(_, key, text)| (*key, (*text).to_owned())).collect();
    let mut key = choices.iter().find(|(option, _, _)| option == value).map_or_else(String::new, |(_, key, _)| (*key).to_owned());
    properties::named_choice(ui, label, handle, &mut key, &options, handle);
    if let Some((option, _, _)) = choices.iter().find(|(_, choice, _)| *choice == key) {
        *value = *option;
    }
}

/// The circle with every pad at its new place, scaled to fit. The footprint at the start angle
/// is drawn in the selection colour.
fn paint(painter: &egui::Painter, rect: egui::Rect, preview: &Preview) {
    let scheme = pcbcraft_chrome::canvas_scheme::active();
    let Point { x_nm, y_nm } = preview.center;
    let offset = |point: &Point| [(point.x_nm - x_nm) as f64, (point.y_nm - y_nm) as f64];
    let reach = preview.pads.iter().flatten().flatten().flat_map(offset).map(f64::abs).fold(preview.radius_nm as f64, f64::max);
    let scale = f64::from(rect.width().min(rect.height())) / (2.0 * reach.max(1.0));
    let to_screen = |point: &Point| {
        let [dx, dy] = offset(point);
        rect.center() + egui::vec2((dx * scale) as f32, (dy * scale) as f32)
    };
    painter.circle_stroke(rect.center(), (preview.radius_nm as f64 * scale) as f32, Stroke::new(1.0, scheme.ratsnest));
    painter.circle_filled(rect.center(), 2.0, scheme.ratsnest);
    for (index, pads) in preview.pads.iter().enumerate() {
        let color = if index == 0 { scheme.selection } else { scheme.copper_front };
        for pad in pads {
            let corners: Vec<Pos2> = pad.iter().map(to_screen).collect();
            painter.add(egui::Shape::convex_polygon(corners, color, Stroke::NONE));
        }
    }
}

/// Whether the Modify menu offers the form for this many selected footprints.
pub(super) fn can_arrange(count: usize) -> bool {
    (2..=MAX_FOOTPRINTS).contains(&count)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The form starts with a circle through the parts, in short numbers, and with a usable
    /// radius when the parts lie on one point.
    #[test]
    fn the_first_circle_runs_through_the_parts() {
        let at = |x_nm, y_nm| Point { x_nm, y_nm };
        let (center, radius) = fitted(&[at(0, 10_000_003), at(20_000_000, 10_000_001)], Unit::Mm);
        assert_eq!((center, radius), (at(10_000_000, 10_000_000), 10_000_000));
        let (center, radius) = fitted(&[at(25_400, 0); 3], Unit::Mil);
        assert_eq!((center, radius), (at(25_400, 0), 394 * 25_400));
    }
}

#[cfg(test)]
mod marker_tests {
    use super::*;

    /// A pad without copper is shown as a square around its centre.
    #[test]
    fn markers_surround_their_point() {
        let at = Point { x_nm: 5, y_nm: -7 };
        let corners = marker(at);
        assert_eq!(corners.iter().map(|corner| corner.x_nm).sum::<i64>(), 4 * at.x_nm);
        assert_eq!(corners.iter().map(|corner| corner.y_nm).sum::<i64>(), 4 * at.y_nm);
        assert_eq!(corners[2].x_nm - corners[0].x_nm, 2 * MARKER_HALF_NM);
    }
}
