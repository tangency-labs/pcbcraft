//! "Place Array…" repeats the selected unlocked footprints in a grid or circular array, creating
//! new footprints with fresh identities and matching schematic counterparts. The engine computes
//! and validates the array; this form edits the request and shows the dry run's places.

use crate::{Dialog, PcbApp, ViewId, Workspace, library_editors::parse_mdeg};
use egui::{Pos2, Stroke, Ui};
use pcbcraft_chrome::{
    automation, controls, properties, shell,
    units::{self, Unit},
};
use pcbcraft_engine::{
    PLACE_FOOTPRINT_ARRAY,
    board::view::{BoardTarget, BoardView},
    footprint_array::{ArrayKind, CoordinateFrame, GridAnchor, MAX_ARRAY_SLOTS, MAX_PITCH_NM, MAX_SOURCE_FOOTPRINTS},
    schematic::{MAX_CENTER_NM, Point},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Shown in place of the result once the view shows another board.
const GONE: &str = "The view no longer shows this board. Cancel and open Place Array again.";
/// Default grid pitch along columns (5.08 mm = 200 mil).
const DEFAULT_COLUMN_PITCH_NM: i64 = 5_080_000;
/// Default grid pitch along rows (2.54 mm = 100 mil).
const DEFAULT_ROW_PITCH_NM: i64 = 2_540_000;
/// Default offset from the first selected footprint to the circular center (10 mm).
const DEFAULT_CIRCULAR_OFFSET_NM: i64 = 10_000_000;

const KINDS: [(ArrayKind, &str, &str); 2] = [(ArrayKind::Grid, "grid", "Grid"), (ArrayKind::Circular, "circular", "Circular")];
const FRAMES: [(CoordinateFrame, &str, &str); 2] =
    [(CoordinateFrame::BoardZero, "board_zero", "Board zero"), (CoordinateFrame::PlacementOrigin, "placement_origin", "Placement origin")];
const ANCHORS: [(GridAnchor, &str, &str); 4] = [
    (GridAnchor::TopLeft, "top_left", "Top-left"),
    (GridAnchor::TopRight, "top_right", "Top-right"),
    (GridAnchor::BottomLeft, "bottom_left", "Bottom-left"),
    (GridAnchor::BottomRight, "bottom_right", "Bottom-right"),
];
const SPACINGS: [(bool, &str, &str); 2] = [(false, "even", "Full circle"), (true, "step", "Set angle")];
const DIRECTIONS: [(bool, &str, &str); 2] = [(false, "counterclockwise", "Counterclockwise"), (true, "clockwise", "Clockwise")];
const ROTATE_COPIES: [(bool, &str, &str); 2] = [(true, "rotate", "Rotate with step"), (false, "keep", "Keep rotation")];

/// One footprint outline in the preview canvas.
#[derive(Debug)]
struct PreviewItem {
    pads: Vec<[Point; 4]>,
    source: bool,
    bottom: bool,
}

/// The dry run of one request: source + planned copy pad outlines to draw, and overlap count.
#[derive(Debug)]
struct Preview {
    items: Vec<PreviewItem>,
    center: Option<Point>,
    added_count: usize,
    overlaps: usize,
}

#[derive(Debug)]
pub(super) struct Edit {
    pub(super) view: ViewId,
    board: BoardTarget,
    footprints: Vec<String>,
    unit: Unit,
    kind: ArrayKind,
    frame: CoordinateFrame,
    // Grid fields
    rows: String,
    columns: String,
    column_pitch: String,
    row_pitch: String,
    anchor: GridAnchor,
    // Circular fields
    count: String,
    center_x: String,
    center_y: String,
    stepped: bool,
    step: String,
    clockwise: bool,
    rotate_copies: bool,
    /// The revision and request the preview is for.
    key: Option<(u64, Value)>,
    preview: Result<Preview, String>,
}

impl Edit {
    /// The view that opened the form.
    pub(super) fn view(&self) -> ViewId {
        self.view
    }

    /// The live target prefix `footprint_array:<view>` of this form's controls.
    fn scope(&self) -> String {
        format!("footprint_array:{}", self.view.0)
    }

    /// The form's Cancel target, which `editor.inspect` reports as the dialog's dismiss.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }

    /// The command parameters the fields describe, without revision, or the first invalid field.
    fn request(&self) -> Result<Value, String> {
        let mut params = json!({
            "board": self.board.board,
            "footprints": self.footprints,
            "kind": self.kind.as_str(),
            "coordinate_frame": self.frame.as_str(),
        });
        match self.kind {
            ArrayKind::Grid => {
                let rows = parse_count(&self.rows, "Rows", 1..=MAX_ARRAY_SLOTS)?;
                let columns = parse_count(&self.columns, "Columns", 1..=MAX_ARRAY_SLOTS)?;
                let col_pitch = length(&self.column_pitch, self.unit, "Column pitch", -MAX_PITCH_NM..=MAX_PITCH_NM)?;
                let row_pitch = length(&self.row_pitch, self.unit, "Row pitch", -MAX_PITCH_NM..=MAX_PITCH_NM)?;
                params["rows"] = json!(rows);
                params["columns"] = json!(columns);
                params["column_pitch_nm"] = json!(col_pitch);
                params["row_pitch_nm"] = json!(row_pitch);
                params["anchor"] = json!(self.anchor.as_str());
            }
            ArrayKind::Circular => {
                let count = parse_count(&self.count, "Count", 2..=MAX_ARRAY_SLOTS)?;
                let x_nm = length(&self.center_x, self.unit, "Center X", -MAX_CENTER_NM..=MAX_CENTER_NM)?;
                let y_nm = length(&self.center_y, self.unit, "Center Y", -MAX_CENTER_NM..=MAX_CENTER_NM)?;
                params["count"] = json!(count);
                params["center"] = json!({"x_nm": x_nm, "y_nm": y_nm});
                if self.stepped {
                    let step = parse_mdeg(&self.step).map_err(|error| format!("Angle step {error}"))?;
                    if step == 0 {
                        return Err("Angle step must be greater than 0°.".into());
                    }
                    params["step_mdeg"] = json!(step);
                }
                params["clockwise"] = json!(self.clockwise);
                params["rotate_copies"] = json!(self.rotate_copies);
            }
        }
        Ok(params)
    }
}

fn parse_count(text: &str, name: &str, range: std::ops::RangeInclusive<usize>) -> Result<usize, String> {
    let value = text.trim().parse::<usize>().ok().filter(|n| range.contains(n));
    value.ok_or_else(|| format!("{name} must be a whole number from {} to {}.", range.start(), range.end()))
}

/// Parse a length in the active units and reject values outside the field's range.
fn length(text: &str, unit: Unit, name: &str, range: std::ops::RangeInclusive<i64>) -> Result<i64, String> {
    let value = units::parse_length(text.trim(), unit).map_err(|error| format!("{name}: {error}"))?;
    if range.contains(&value) { Ok(value) } else { Err(format!("{name} must be within ±{}.", units::label(*range.end(), unit))) }
}

/// Half the side of the square that stands for a pad without copper, or a footprint without pads.
const MARKER_HALF_NM: i64 = 250_000;

fn marker(at: Point) -> [Point; 4] {
    [(-1, -1), (1, -1), (1, 1), (-1, 1)].map(|(x, y)| Point { x_nm: at.x_nm + x * MARKER_HALF_NM, y_nm: at.y_nm + y * MARKER_HALF_NM })
}

/// Source footprints and dry-run copy pad outlines for the preview widget.
fn preview_items(board: BoardView<'_>, source_ids: &[String], reply: &Value) -> Vec<PreviewItem> {
    let footprints: BTreeMap<_, _> = board.footprints().map(|fp| (fp.id.clone(), fp)).collect();
    let mut items = Vec::new();
    for id in source_ids {
        let Some(fp) = footprints.get(id) else { continue };
        let mut pads: Vec<_> = fp.pads.iter().map(|pad| pad.copper.unwrap_or_else(|| marker(pad.center))).collect();
        if pads.is_empty() {
            pads.push(marker(fp.position));
        }
        items.push(PreviewItem { pads, source: true, bottom: fp.bottom });
    }
    let copies = reply["placement"]["footprints"].as_array().map_or(&[][..], Vec::as_slice);
    for copy in copies {
        let Some(source_id) = copy["source_footprint"].as_str() else { continue };
        let Some(fp) = footprints.get(source_id) else { continue };
        let (Some(x), Some(y), Some(rotation)) = (copy["x_nm"].as_i64(), copy["y_nm"].as_i64(), copy["rotation"].as_i64()) else {
            continue;
        };
        let (sin, cos) = ((rotation - i64::from(fp.rotation)) as f64).to_radians().sin_cos();
        let moved = |point: Point| {
            let [dx, dy] = [point.x_nm - fp.position.x_nm, point.y_nm - fp.position.y_nm].map(|n| n as f64);
            Point { x_nm: x + (dx * cos + dy * sin).round() as i64, y_nm: y + (dy * cos - dx * sin).round() as i64 }
        };
        let mut pads: Vec<_> = fp.pads.iter().map(|pad| pad.copper.map_or_else(|| marker(moved(pad.center)), |corners| corners.map(moved))).collect();
        if pads.is_empty() {
            pads.push(marker(moved(fp.position)));
        }
        items.push(PreviewItem { pads, source: false, bottom: fp.bottom });
    }
    items
}

impl PcbApp {
    /// Open the Place Footprint Array form for the active board view's selected footprints.
    /// Does nothing with no footprints selected or another dialog open.
    pub(super) fn begin_footprint_array(&mut self) {
        let view = &self.views.active;
        if !matches!(self.dialog, Dialog::None) || view.workspace != Workspace::Board {
            return;
        }
        let Some(target) = view.board.target else { return };
        let Some(board) = self.session.project().and_then(|project| project.board_view(target)) else { return };
        let selected: Vec<_> = board.footprints().filter(|footprint| view.board.selection.contains(&footprint.id)).collect();
        if !can_array(selected.len()) {
            return;
        }
        let unit = self.preferences.units;
        let first = selected[0].position;
        let default_cx = (first.x_nm - DEFAULT_CIRCULAR_OFFSET_NM).clamp(-MAX_CENTER_NM, MAX_CENTER_NM);
        let default_cy = first.y_nm.clamp(-MAX_CENTER_NM, MAX_CENTER_NM);
        self.message = None;
        self.dialog = Dialog::FootprintArray(Box::new(Edit {
            view: view.id(),
            board: target,
            footprints: selected.into_iter().map(|footprint| footprint.id).collect(),
            unit,
            kind: ArrayKind::Grid,
            frame: CoordinateFrame::BoardZero,
            rows: "2".into(),
            columns: "3".into(),
            column_pitch: units::edit_label(DEFAULT_COLUMN_PITCH_NM, unit),
            row_pitch: units::edit_label(DEFAULT_ROW_PITCH_NM, unit),
            anchor: GridAnchor::TopLeft,
            count: "6".into(),
            center_x: units::edit_label(default_cx, unit),
            center_y: units::edit_label(default_cy, unit),
            stepped: false,
            step: "60".into(),
            clockwise: false,
            rotate_copies: true,
            key: None,
            preview: Err(String::new()),
        }));
    }

    /// Dry-run the request when a field or the project revision changed. Never mutates state.
    fn refresh_footprint_array(&mut self, edit: &mut Edit) -> bool {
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
        let reply = self.session.execute(PLACE_FOOTPRINT_ARRAY, &params).map_err(|error| error.to_string());
        edit.preview = reply.map(|reply| {
            let board = self.session.project().and_then(|project| project.board_view(edit.board));
            let center = reply["placement"].get("center").and_then(|c| Some(Point { x_nm: c["x_nm"].as_i64()?, y_nm: c["y_nm"].as_i64()? }));
            Preview {
                items: board.map(|board| preview_items(board, &edit.footprints, &reply)).unwrap_or_default(),
                center,
                added_count: reply["placement"]["added_count"].as_u64().unwrap_or_default() as usize,
                overlaps: reply["courtyard_overlaps"]["count"].as_u64().unwrap_or_default() as usize,
            }
        });
        edit.key = Some(key);
        true
    }

    /// Render the Place Footprint Array dialog and apply via the shared engine command at the
    /// previewed revision. Cancel and closing change nothing.
    pub(super) fn footprint_array_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let current = self.views.view(edit.view).is_some_and(|view| view.workspace == Workspace::Board && view.board.target == Some(edit.board));
        let scope = edit.scope();
        let (mut submit, mut cancel) = (false, false);
        let body = |ui: &mut Ui, edit: &mut Box<Edit>| {
            properties::label_column(ui, ui.available_width() * 0.42, |ui| fields(ui, edit, &scope));
            ui.add_space(6.0);
            properties::preview(ui, |painter, rect| {
                if let Ok(preview) = &edit.preview {
                    paint(painter, rect, preview);
                }
            });
        };
        let closing = shell::form_dialog_width(ctx, "footprint_array_dialog", "Place Footprint Array", 460.0, &mut edit, body, |ui, edit| {
            match &edit.preview {
                _ if !current => {
                    ui.label(shell::error(GONE));
                }
                Err(error) if !error.is_empty() => {
                    ui.label(shell::error(error.as_str()));
                }
                Ok(preview) if preview.overlaps > 0 => {
                    ui.label(format!("Adds {} footprints · Overlapping courtyards: {}", preview.added_count, preview.overlaps));
                }
                Ok(preview) => {
                    ui.label(format!("Adds {} footprints", preview.added_count));
                }
                _ => {}
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let place = ui.add_enabled(current && edit.preview.is_ok(), controls::action("Place", true));
                let dismiss = ui.add(controls::action("Cancel", false));
                automation::publish(ui, &place, format!("{scope}:ok"));
                automation::publish(ui, &dismiss, edit.dismiss_target());
                submit = place.clicked();
                cancel = dismiss.clicked();
            });
        });
        if closing || cancel {
            return;
        }
        if current && self.refresh_footprint_array(&mut edit) {
            ctx.request_repaint();
            submit = false;
        }
        if submit
            && current
            && edit.preview.is_ok()
            && let Some((revision, mut params)) = edit.key.clone()
        {
            params["expected_revision"] = json!(revision);
            match self.run_project_command(PLACE_FOOTPRINT_ARRAY, &params, None) {
                None => return,
                Some(error) => {
                    self.message = None;
                    edit.preview = Err(error.to_string());
                }
            }
        }
        self.dialog = Dialog::FootprintArray(edit);
    }
}

/// Show only the controls for the selected layout and spacing mode.
fn fields(ui: &mut Ui, edit: &mut Edit, scope: &str) {
    let symbol = edit.unit.symbol();
    pick(ui, "Pattern", &mut edit.kind, &KINDS, &format!("{scope}:kind"));
    pick(ui, "Coordinate frame", &mut edit.frame, &FRAMES, &format!("{scope}:frame"));
    match edit.kind {
        ArrayKind::Grid => {
            properties::named_text(ui, "Rows", &mut edit.rows, format!("{scope}:rows"));
            properties::named_text(ui, "Columns", &mut edit.columns, format!("{scope}:columns"));
            properties::named_text(ui, &format!("Column pitch ({symbol})"), &mut edit.column_pitch, format!("{scope}:column_pitch"));
            properties::named_text(ui, &format!("Row pitch ({symbol})"), &mut edit.row_pitch, format!("{scope}:row_pitch"));
            pick(ui, "Anchor", &mut edit.anchor, &ANCHORS, &format!("{scope}:anchor"));
        }
        ArrayKind::Circular => {
            properties::named_text(ui, "Count", &mut edit.count, format!("{scope}:count"));
            properties::named_text(ui, &format!("Center X ({symbol})"), &mut edit.center_x, format!("{scope}:center_x"));
            properties::named_text(ui, &format!("Center Y ({symbol})"), &mut edit.center_y, format!("{scope}:center_y"));
            pick(ui, "Spacing", &mut edit.stepped, &SPACINGS, &format!("{scope}:spacing"));
            if edit.stepped {
                properties::named_text(ui, "Angle step (°)", &mut edit.step, format!("{scope}:step"));
            }
            pick(ui, "Direction", &mut edit.clockwise, &DIRECTIONS, &format!("{scope}:direction"));
            pick(ui, "Copy rotation", &mut edit.rotate_copies, &ROTATE_COPIES, &format!("{scope}:rotate_copies"));
        }
    }
}

/// Select one of the labelled choices and expose its automation handle.
fn pick<T: Copy + PartialEq>(ui: &mut Ui, label: &str, value: &mut T, choices: &[(T, &str, &str)], handle: &str) {
    let options: Vec<(&str, String)> = choices.iter().map(|(_, key, text)| (*key, (*text).to_owned())).collect();
    let mut key = choices.iter().find(|(option, _, _)| option == value).map_or_else(String::new, |(_, key, _)| (*key).to_owned());
    properties::named_choice(ui, label, handle, &mut key, &options, handle);
    if let Some((option, _, _)) = choices.iter().find(|(_, choice, _)| *choice == key) {
        *value = *option;
    }
}

/// Paint source and planned copy pad outlines scaled to fit `rect`.
fn paint(painter: &egui::Painter, rect: egui::Rect, preview: &Preview) {
    let scheme = pcbcraft_chrome::canvas_scheme::active();
    let mut min_x = i64::MAX;
    let mut min_y = i64::MAX;
    let mut max_x = i64::MIN;
    let mut max_y = i64::MIN;
    let mut include = |point: Point| {
        min_x = min_x.min(point.x_nm);
        min_y = min_y.min(point.y_nm);
        max_x = max_x.max(point.x_nm);
        max_y = max_y.max(point.y_nm);
    };
    for item in &preview.items {
        for pad in &item.pads {
            for &corner in pad {
                include(corner);
            }
        }
    }
    if let Some(center) = preview.center {
        include(center);
    }
    if min_x > max_x || min_y > max_y {
        return;
    }
    let mid_x = (i128::from(min_x) + i128::from(max_x)) as f64 / 2.0;
    let mid_y = (i128::from(min_y) + i128::from(max_y)) as f64 / 2.0;
    let span_x = ((i128::from(max_x) - i128::from(min_x)) as f64).max(1.0);
    let span_y = ((i128::from(max_y) - i128::from(min_y)) as f64).max(1.0);
    let inset = rect.shrink(10.0);
    let scale = (f64::from(inset.width()) / span_x).min(f64::from(inset.height()) / span_y);
    let to_screen = |point: Point| {
        let dx = (point.x_nm as f64 - mid_x) * scale;
        let dy = (point.y_nm as f64 - mid_y) * scale;
        inset.center() + egui::vec2(dx as f32, dy as f32)
    };
    if let Some(center) = preview.center {
        let center_pos = to_screen(center);
        painter.circle_filled(center_pos, 2.5, scheme.ratsnest);
    }
    for item in &preview.items {
        let color = if item.source {
            scheme.selection
        } else if item.bottom {
            scheme.copper_back
        } else {
            scheme.copper_front
        };
        for pad in &item.pads {
            let corners: Vec<Pos2> = pad.iter().map(|&p| to_screen(p)).collect();
            painter.add(egui::Shape::convex_polygon(corners, color, Stroke::NONE));
        }
    }
}

/// Whether the Modify menu offers Place Array… for this many selected footprints.
pub(super) fn can_array(count: usize) -> bool {
    (1..=MAX_SOURCE_FOOTPRINTS).contains(&count)
}
