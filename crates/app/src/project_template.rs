//! File › New from Template…: start a new project from any saved one. The template is read on a
//! worker, a short form asks for the new project's name and title block values, and the copy
//! opens without a saved location.

use std::sync::Arc;

use pcbcraft_chrome::{controls, properties};
use pcbcraft_engine::{
    Project,
    parameters::{PROJECT_STANDARD, Parameters},
};

use crate::{Dialog, PcbApp, project_files::Template, shell, unsaved};

/// The form's fields for [`PROJECT_STANDARD`], in the same order: label and live target. The
/// values that belong to one project start empty; the others start as in the template.
const FIELDS: [(&str, &str, bool); 4] = [
    ("Revision", "project_template:revision", false),
    ("Date", "project_template:date", false),
    ("Company", "project_template:company", true),
    ("Drawn by", "project_template:drawn_by", true),
];

/// The live target that closes the form.
pub(crate) const DISMISS: &str = "project_template:cancel";

/// The form's draft, bound to the open project's revision when it opened.
#[derive(Debug)]
pub(crate) struct Edit {
    template: Arc<Project>,
    revision: u64,
    name: String,
    values: [String; 4],
    focused: bool,
    /// The copy is being made; the form waits for the file job.
    creating: bool,
    error: Option<String>,
}

impl Edit {
    /// Ask for a name; the template's own name would only make two projects look alike.
    fn new(template: Arc<Project>, revision: u64) -> Self {
        let kept = starting_values(&template);
        let values = PROJECT_STANDARD.map(|name| kept.get(name).cloned().unwrap_or_default());
        Self { template, revision, name: String::new(), values, focused: false, creating: false, error: None }
    }

    /// Whether Create started a copy that the form still waits for. Cancel and closing are
    /// refused meanwhile; the caller also checks that the file job still runs, because the flag
    /// is only cleared when the form is next drawn.
    pub(crate) fn creating(&self) -> bool {
        self.creating
    }
}

/// The standard project parameters a new project starts with: the template's, except its
/// revision and date, which are empty.
pub(crate) fn starting_values(template: &Project) -> Parameters {
    let kept = |(name, (_, _, kept)): (&str, (&str, &str, bool))| {
        let value = if kept { template.parameters().get(name).cloned().unwrap_or_default() } else { String::new() };
        (name.to_owned(), value)
    };
    PROJECT_STANDARD.into_iter().zip(FIELDS).map(kept).collect()
}

impl PcbApp {
    /// Use the normal Save, Don't Save and Cancel question before opening the picker.
    pub(super) fn new_from_template(&mut self, ctx: &egui::Context) {
        self.unless_unsaved(unsaved::Then::NewFromTemplate, ctx);
    }

    /// Open the template picker after the unsaved-project decision.
    pub(super) fn pick_template(&mut self, ctx: &egui::Context) {
        self.message = self.files.pick_template(&self.session, ctx).err();
        self.file_notice = None;
    }

    /// Show the form for a template that was read. Another dialog opened meanwhile keeps its
    /// draft, and the status bar says to choose the template again.
    pub(super) fn open_template_form(&mut self, template: Arc<Project>) {
        if !matches!(self.dialog, Dialog::None) {
            self.message = Some("Close the open dialog, then choose New from Template again.".into());
            return;
        }
        self.dialog = Dialog::Template(Box::new(Edit::new(template, self.session.revision())));
    }

    /// Return a refused copy to its form. False when no copy was being made from a form, so the
    /// message belongs in the status bar.
    pub(super) fn refuse_template(&mut self, message: &str) -> bool {
        let Dialog::Template(edit) = &mut self.dialog else { return false };
        edit.creating = false;
        edit.error = Some(message.to_owned());
        true
    }

    /// Edit the name and title block values, and make the copy on Create or Enter. The form
    /// stays open while the copy is made, so a refused name can be corrected.
    pub(super) fn template_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        // Stopping the file job elsewhere leaves the form ready for another try.
        edit.creating &= self.files.busy();
        let (mut create, mut cancel) = (false, false);
        let closing = shell::dialog_width(ctx, "project_template", "New from Template", 420.0, |ui| {
            ui.label(shell::dim(format!("Copies {}, with its sheets, board, rules and outputs.", edit.template.name)));
            let name = properties::named_text(ui, "Name", &mut edit.name, "project_template:name");
            if !edit.focused {
                name.request_focus();
                edit.focused = true;
            }
            create = name.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            for ((label, target, _), value) in FIELDS.into_iter().zip(&mut edit.values) {
                properties::named_text(ui, label, value, target);
            }
            if let Some(error) = &edit.error {
                ui.label(shell::error(error.as_str()));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let ready = !edit.creating && !self.files.busy() && !edit.name.trim().is_empty();
                create &= ready;
                create |= controls::named_button(ui, ready, "Create", "project_template:create").clicked();
                cancel = controls::named_button(ui, !edit.creating, "Cancel", DISMISS).clicked();
            });
        });
        if create {
            let values = PROJECT_STANDARD.into_iter().map(str::to_owned).zip(edit.values.iter().map(|value| value.trim().to_owned())).collect();
            let template = Template::Read(Arc::clone(&edit.template));
            edit.error = self.files.start_from_template(template, edit.name.clone(), Some(values), edit.revision, ctx).err();
            edit.creating = edit.error.is_none();
        }
        if edit.creating || !(closing || cancel) {
            self.dialog = Dialog::Template(edit);
        }
    }
}
