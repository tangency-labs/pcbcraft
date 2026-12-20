//! Board-coordinate entry and read-only reference navigation.
use crate::{PcbApp, editor_view::ViewId};
use pcbcraft_chrome::units::{self, Unit};
use pcbcraft_engine::{
    board::{
        Pad,
        correspondence::{PadTarget, Source},
        view::{BoardView, FootprintView},
    },
    schematic::{MAX_CENTER_NM, Point},
};

#[derive(Clone, Default)]
struct Polar {
    radius: String,
    degrees: String,
    board_zero: bool,
}

impl Polar {
    fn command(&self, board: BoardView<'_>, footprint: &FootprintView<'_>, unit: Unit) -> Option<(&'static str, serde_json::Value)> {
        let origin = if self.board_zero { Point { x_nm: 0, y_nm: 0 } } else { board.placement_origin().ok()?.at };
        let at = self.target(unit, origin)?;
        (!footprint.locked && at != footprint.position).then(|| {
            (
                pcbcraft_engine::SET_FOOTPRINT_TRANSFORM,
                serde_json::json!({"footprint":footprint.id,"x_nm":at.x_nm,"y_nm":at.y_nm,"rotation":footprint.rotation}),
            )
        })
    }

    fn target(&self, unit: Unit, origin: Point) -> Option<Point> {
        let radius = units::parse_length(&self.radius, unit).ok()?;
        let angle = self.degrees.trim().parse::<f64>().ok()?;
        if radius < 0 || !angle.is_finite() {
            return None;
        }
        let (sin, cos) = (angle % 360.0).to_radians().sin_cos();
        let coordinate = |base: i64, direction: f64| {
            let value = base.checked_add((radius as f64 * direction).round() as i64)?;
            (-MAX_CENTER_NM..=MAX_CENTER_NM).contains(&value).then_some(value)
        };
        Some(Point { x_nm: coordinate(origin.x_nm, cos)?, y_nm: coordinate(origin.y_nm, sin)? })
    }
}

pub(super) fn polar(
    ui: &mut egui::Ui,
    board: BoardView<'_>,
    footprint: &FootprintView<'_>,
    unit: Unit,
    view: ViewId,
    revision: (u64, u64),
) -> Option<(&'static str, serde_json::Value)> {
    let id = ui.make_persistent_id(("polar", view, board.target, &footprint.id, revision, unit == Unit::Mm));
    let mut draft = ui.data_mut(|data| data.get_temp::<Polar>(id)).unwrap_or_default();
    let mut command = None;
    ui.label("Polar move");
    ui.push_id(id, |ui| {
        ui.vertical(|ui| {
            ui.checkbox(&mut draft.board_zero, "From board zero");
            if !draft.board_zero {
                ui.label(if board.placement_origin().is_ok() { "From placement origin" } else { "Placement origin unavailable" });
            }
            for (label, text) in [("Polar radius", &mut draft.radius), ("Polar angle (°)", &mut draft.degrees)] {
                let response = ui.add(egui::TextEdit::singleline(text).desired_width(100.).hint_text(label));
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, ui.is_enabled(), label));
            }
            let pending = draft.command(board, footprint, unit);
            ui.horizontal(|ui| {
                if ui.add_enabled(pending.is_some(), egui::Button::new("Apply polar")).clicked() {
                    command = pending;
                }
                if ui.button("Cancel polar").clicked() {
                    draft = Polar::default();
                }
            });
        });
    });
    ui.end_row();
    ui.data_mut(|data| data.insert_temp(id, draft));
    command
}

pub(super) fn search(ui: &mut egui::Ui, view: ViewId) -> Option<String> {
    let id = ui.make_persistent_id(("part or pin", view));
    let mut query = ui.data_mut(|data| data.get_temp::<String>(id)).unwrap_or_default();
    let submit = ui.horizontal(|ui| {
        let edit = ui.add(egui::TextEdit::singleline(&mut query).id(id).desired_width(130.).hint_text("Go to part or pin"));
        edit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, ui.is_enabled(), "Go to part or pin"));
        ui.button("Go").clicked() || (edit.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)))
    });
    ui.data_mut(|data| data.insert_temp(id, query.clone()));
    submit.inner.then_some(query)
}

impl PcbApp {
    pub(super) fn go_to_part_or_pin(&mut self, id: ViewId, query: &str) -> Result<(), String> {
        if query.chars().nth(80).is_some() || query.trim().is_empty() {
            return Err("Enter a part or pin such as U1 or U1-6 (up to 80 characters)".into());
        }
        let query = query.trim();
        let view = self.views.view(id).ok_or("The addressed view closed")?;
        let Some(crate::editor_view::DocumentTarget::Board(target)) = view.target() else {
            return Err("Choose a PCB Layout view".into());
        };
        let project = self.session.snapshot().ok_or("Open a project first")?;
        let board = project.board_view(target).ok_or("Board unavailable")?;
        let mut matches = board.footprints().filter_map(|footprint| {
            let reference = footprint.reference.as_ref();
            let suffix = query.get(reference.len()..)?;
            if !query.get(..reference.len())?.eq_ignore_ascii_case(reference) {
                return None;
            }
            if suffix.is_empty() {
                return Some((footprint.id, footprint.locked, footprint.position, None));
            }
            let number = suffix.strip_prefix('-')?;
            let pad = footprint.pads.iter().find(|pad| pad.number == number)?;
            let address = Pad::parse(&footprint.id, number)?.on_board(target.board);
            Some((footprint.id, footprint.locked, pad.center, Some(address)))
        });
        let (footprint, locked, at, pad) = matches.next().ok_or("No matching part or pin on this board")?;
        if matches.next().is_some() {
            return Err("Ambiguous part or pin on this board".into());
        }
        if let Some(pad) = pad {
            if !view.filters.pads {
                return Err("Enable Pads in Selection Filters to inspect this pin".into());
            }
            self.select_inspection(id, vec![Source::Pad(PadTarget { board: target, pad })], "replace")?;
        } else {
            if !view.filters.footprints || (locked && !view.filters.include_locked) {
                return Err("Footprint selection is filtered in this view".into());
            }
            let previous = self.views.active.id();
            self.views.bind(id);
            self.views.active.cancel_gesture();
            self.views.select_board([footprint].into(), &self.session, self.preferences.selection_follow);
            self.views.bind(previous);
        }
        self.views.view_mut(id).ok_or("The addressed view closed")?.camera.request_center(at);
        Ok(())
    }
}
