//! Sheet lifecycle forms capture their originating view and revision; engine commands own edits.

use crate::{Dialog, PcbApp, ViewId, ViewInput, editor_view::DocumentTarget};
use pcbcraft_chrome::shell;
use pcbcraft_engine::{
    SheetTarget,
    sheets::{CREATE_SHEET, DELETE_SHEET, RENAME_SHEET},
};
use serde_json::json;

#[derive(Debug)]
pub(super) struct Edit {
    source: ViewInput,
    command: &'static str,
    sheet: Option<SheetTarget>,
    text: String,
    error: Option<String>,
    focused: bool,
}

impl Edit {
    /// The live target prefix `sheet_edit:<view>:<command>:<sheet|new>` of this form's controls.
    fn scope(&self) -> String {
        let sheet = self.sheet.map_or_else(|| "new".to_owned(), |sheet| sheet.id().to_string());
        format!("sheet_edit:{}:{}:{sheet}", self.source.view().0, self.command)
    }

    /// The form's Cancel target, which `editor.inspect` reports as the dialog's dismiss.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }
}

impl PcbApp {
    /// Open a lifecycle form only for a live source and known target. The captured address
    /// prevents a delayed rename/delete from applying after an edit, reopen or view change.
    pub(super) fn begin_sheet_edit(&mut self, source: ViewId, command: &'static str, sheet: Option<SheetTarget>) {
        let Some(input) = self.views.view(source).and_then(|view| view.control_input(&self.session)) else {
            return;
        };
        let Some(project) = self.session.project() else {
            return;
        };
        let text = if let Some(target) = sheet {
            let Some(sheet) = project.sheets().find(|s| s.target == target) else {
                return;
            };
            sheet.name.to_owned()
        } else {
            let mut number = project.sheets().len() + 1;
            while project.sheets().any(|sheet| sheet.name.eq_ignore_ascii_case(&format!("Sheet {number}"))) {
                number += 1;
            }
            format!("Sheet {number}")
        };
        self.dialog = Dialog::Sheet(Edit { source: input, command, sheet, text, error: None, focused: false });
    }

    /// Render a captured create/rename form or deletion confirmation, keeping engine validation
    /// errors editable. Cancel is inert; stale forms close without changing project or history.
    /// The name opens focused and selected, so typing replaces the suggestion or current name;
    /// with an empty name OK is disabled and Enter submits nothing.
    pub(super) fn sheet_dialog(&mut self, ctx: &egui::Context, mut edit: Edit) {
        let deletion = edit.command == DELETE_SHEET;
        let scope = edit.scope();
        let title = match edit.command {
            CREATE_SHEET => "New Sheet",
            RENAME_SHEET => "Rename Sheet",
            _ => "Delete Sheet",
        };
        let (mut submit, mut cancel) = (false, false);
        let closing = shell::dialog(ctx, "sheet_dialog", title, |ui| {
            if deletion {
                ui.label(format!("Delete sheet “{}”?", edit.text));
                ui.label("This removes the sheet’s symbols, wires and connections to parent pins. For parts that lose their last placed symbol, footprints are removed now or, if already accepted, when you apply Update PCB. Child sheets become top-level sheets. You can undo the deletion.");
            } else {
                let label = ui.label("Name");
                let field =
                    ui.add(egui::TextEdit::singleline(&mut edit.text).desired_width(f32::INFINITY).hint_text("Sheet name")).labelled_by(label.id);
                pcbcraft_chrome::automation::publish(ui, &field, format!("{scope}:name"));
                if !edit.focused {
                    pcbcraft_chrome::controls::focus_and_select_all(ui, &field, &edit.text);
                    edit.focused = true;
                }
                submit = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                // A blocked Enter on an empty name keeps typing in the field.
                if submit && edit.text.trim().is_empty() {
                    field.request_focus();
                }
            }
            if let Some(error) = &edit.error {
                ui.label(shell::error(error.as_str()));
            }
            ui.horizontal(|ui| {
                let named = deletion || !edit.text.trim().is_empty();
                submit |=
                    pcbcraft_chrome::controls::named_button(ui, named, if deletion { "Delete Sheet" } else { "OK" }, format!("{scope}:ok")).clicked();
                cancel = pcbcraft_chrome::controls::named_button(ui, true, "Cancel", edit.dismiss_target()).clicked();
            });
        });
        submit &= deletion || !edit.text.trim().is_empty();
        if submit {
            if !self.views.view(edit.source.view()).is_some_and(|view| view.control_input(&self.session) == Some(edit.source)) {
                self.message = Some("View or project changed; reopen the sheet action to continue.".into());
                return;
            }
            let before: Vec<_> = self.session.project().into_iter().flat_map(|p| p.sheets()).map(|s| s.target).collect();
            let mut params = json!({"expected_revision":edit.source.revision});
            if !deletion {
                params["name"] = json!(edit.text);
            }
            if let Some(sheet) = edit.sheet {
                params["sheet"] = json!(sheet.id());
            }
            match self.session.apply(edit.command, &params) {
                Ok(_) => {
                    self.views.sync(&self.session);
                    let destination = self.session.project().and_then(|project| {
                        if edit.command == CREATE_SHEET {
                            project.sheets().find(|s| !before.contains(&s.target)).map(|s| s.target)
                        } else if deletion && self.views.view(edit.source.view()).is_some_and(|view| view.unavailable()) {
                            project.sheets().next().map(|s| s.target)
                        } else {
                            None
                        }
                    });
                    if let Some(sheet) = destination {
                        self.views.open_document(edit.source.view(), DocumentTarget::Sheet(sheet), &self.session);
                    }
                    self.message = None;
                    self.file_notice = None;
                    self.repaint_editors(ctx);
                }
                Err(error) => {
                    edit.error = Some(error.to_string());
                    self.dialog = Dialog::Sheet(edit);
                }
            }
        } else if !(closing || cancel) {
            self.dialog = Dialog::Sheet(edit);
        }
    }
}
