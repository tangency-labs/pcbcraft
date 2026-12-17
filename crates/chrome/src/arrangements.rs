//! Menu access to named arrangements of project views and windows.

use egui::Ui;

/// Presentation intents; the host validates identities and owns all layout changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    Select(u64),
    New,
    Duplicate(u64),
    Rename(u64),
    Remove(u64),
}

/// Keep saved layouts reachable in File without persistent title-bar tabs.
/// Selection and management emit intents; the host retains validation and window ownership.
/// Tall lists use the shared scrolling-menu rows within the viewport, including the New action.
pub fn menu(ui: &mut Ui, tabs: &[(u64, String)], active: u64) -> Option<Intent> {
    let mut intent = None;
    crate::menu::MenuItem::new("Layouts").named("file:layouts").enabled(!tabs.is_empty()).submenu(ui, |ui| {
        let t = crate::Tokens::get();
        let room = (ui.ctx().content_rect().height() - 2.0 * t.space_12).max(0.0);
        ui.set_width((t.control_height * 8.0 + t.space_12).min((ui.ctx().content_rect().width() - 2.0 * t.space_12).max(0.0)));
        let estimate = (tabs.len() + 1) as f32 * solidcraft_theme::Tokens::get().control_height + t.space_8 + 1.0;
        let id = ui.scope_id().with(("saved_layout_rows", tabs));
        solidcraft_ui_kit::menu::scroll_rows(ui, id, room, estimate, |ui| {
            for (id, name) in tabs {
                ui.push_id(id, |ui| {
                    let handle = format!("file:layouts:{id}");
                    crate::menu::MenuItem::new(name).named(&handle).choice(*id == active).submenu(ui, |ui| {
                        if crate::menu::MenuItem::new("Activate").named(&format!("{handle}:activate")).show(ui) {
                            intent = Some(Intent::Select(*id));
                        }
                        intent = actions(ui, &handle, *id, tabs.len()).or(intent);
                    });
                });
            }
            crate::menu::separator(ui);
            if crate::menu::MenuItem::new("New arrangement").named("file:layouts:new").show(ui) {
                intent = Some(Intent::New);
            }
        });
    });
    intent
}

/// Use the same full-width Craft rows for active and inactive layout actions.
fn actions(ui: &mut Ui, handle: &str, id: u64, count: usize) -> Option<Intent> {
    let mut intent = None;
    for (key, label, pick) in
        [("rename", "Rename…", Intent::Rename(id)), ("duplicate", "Duplicate…", Intent::Duplicate(id)), ("delete", "Delete…", Intent::Remove(id))]
    {
        if crate::menu::MenuItem::new(label).named(&format!("{handle}:{key}")).enabled(!matches!(pick, Intent::Remove(_)) || count > 1).show(ui) {
            intent = Some(pick);
        }
    }
    intent
}

/// The live target of the form's Cancel button. The host reports it as the arrangement
/// dialog's dismiss target; the button keeps its generic `button:Cancel` name too.
pub const DISMISS: &str = "dialog:arrangement:cancel";

/// A naming or removal form, retained independently of menus and pointer position.
#[derive(Debug)]
pub struct Form {
    pub intent: Intent,
    pub name: String,
    pub single_view: bool,
    pub error: Option<String>,
    focused: bool,
}

/// A modal result never requests closure of an editor or project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Open,
    Submit,
    Cancel,
}

impl Form {
    /// Start with a suggested name selected for replacement on the first rendered frame.
    pub fn new(intent: Intent, name: String) -> Self {
        Self { intent, name, single_view: false, error: None, focused: false }
    }

    /// Keep a rejected draft open and select its name so typing can correct it immediately.
    pub fn reject(&mut self, error: &str) {
        self.error = Some(error.into());
        self.focused = false;
    }

    /// Draw a stable modal with explicit submission and cancellation. Invalid names remain
    /// editable with the host's error, and Enter submits only from the focused name field.
    pub fn show(&mut self, ctx: &egui::Context) -> Outcome {
        let (title, submit_label) = match self.intent {
            Intent::Rename(_) => ("Rename arrangement", "Rename"),
            Intent::Duplicate(_) => ("Duplicate arrangement", "Create"),
            Intent::Remove(_) => ("Delete arrangement", "Delete"),
            _ => ("New arrangement", "Create"),
        };
        let (mut submit, mut cancel) = (false, false);
        let dismissed = crate::shell::dialog(ctx, "arrangement_dialog", title, |ui| {
            if matches!(self.intent, Intent::Remove(_)) {
                ui.label(format!("Delete “{}” and its saved view setup? Project documents are kept.", self.name));
            } else {
                let label = ui.label("Arrangement name");
                let mut field = egui::TextEdit::singleline(&mut self.name).desired_width(f32::INFINITY).show(ui);
                field.response.response = field.response.response.labelled_by(label.id);
                if !self.focused {
                    field.response.request_focus();
                    field.state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(self.name.chars().count()),
                    )));
                    field.state.store(ctx, field.response.id);
                    self.focused = true;
                }
                submit = field.response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if self.intent == Intent::New {
                    ui.label("Start with");
                    ui.radio_value(&mut self.single_view, false, "Current views and windows");
                    ui.radio_value(&mut self.single_view, true, "Single view in one window");
                }
                if let Some(error) = &self.error {
                    ui.label(crate::shell::error(error));
                }
            }
            ui.horizontal(|ui| {
                submit |= crate::controls::button(ui, submit_label).clicked();
                cancel = crate::controls::named_button(ui, true, "Cancel", DISMISS).clicked();
            });
        });
        if cancel || dismissed {
            Outcome::Cancel
        } else if submit {
            Outcome::Submit
        } else {
            Outcome::Open
        }
    }
}
