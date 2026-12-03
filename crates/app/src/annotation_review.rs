//! Review proposed schematic designators and apply exactly the reviewed proposal.
use std::collections::BTreeMap;

use crate::{Dialog, PcbApp, ViewId, editor_view::DocumentTarget};
use pcbcraft_chrome::{controls, pcb_update as form, properties, shell};
use pcbcraft_engine::{CommandError, Project, SessionScope, SheetTarget, annotation};
use serde_json::{Value, json};
use uuid::Uuid;

/// One opened review. The engine owns the proposal and its token; this keeps only the
/// opening, the chosen scope and the frozen report, so a reopened project revives nothing.
#[derive(Debug)]
pub(super) struct Edit {
    project: Uuid,
    opening: u64,
    /// The sheet shown when the review opened, offered as the narrower scope.
    sheet: Option<(SheetTarget, String)>,
    sheet_scope: bool,
    review: Option<Review>,
    /// Number of parts renamed by this review's successful Apply.
    applied: Option<usize>,
    error: Option<String>,
    stale: bool,
    filters: form::Filters,
}

/// The report of one preview, with the revision and token that authorize its Apply.
#[derive(Debug)]
struct Review {
    token: String,
    revision: u64,
    renames: usize,
    errors: usize,
    report: Vec<form::Message>,
    /// The engine refused this token; only a new preview can authorize Apply again.
    refused: bool,
}

impl PcbApp {
    /// Open the review from `view` and preview the whole project at once. Previewing is
    /// read-only: opening changes no revision, history, file or selection.
    pub(super) fn begin_annotation(&mut self, view: ViewId) -> Result<(), String> {
        if self.home || self.files.busy() || self.project_action_pending() || !matches!(self.dialog, Dialog::None) {
            return Err("Finish the current dialog or project operation before annotating.".into());
        }
        let project = self.session.project().ok_or("No project is open.")?;
        let sheet = match self.views.view(view).and_then(|view| view.target()) {
            Some(DocumentTarget::Sheet(target)) => project.sheets().find(|sheet| sheet.target == target).map(|sheet| (target, sheet.name.to_owned())),
            _ => None,
        };
        let mut edit = Edit {
            project: project.id(),
            opening: self.session.history_root_revision(),
            sheet,
            sheet_scope: false,
            review: None,
            applied: None,
            error: None,
            stale: false,
            filters: form::Filters::default(),
        };
        self.preview_annotation(&mut edit);
        self.dialog = Dialog::Annotate(Box::new(edit));
        Ok(())
    }

    /// Whether the review still addresses the project opening it was started for.
    fn annotation_context(&self, edit: &Edit) -> bool {
        self.session.history_root_revision() == edit.opening && self.session.project().is_some_and(|project| project.id() == edit.project)
    }

    /// Ask the engine for a fresh proposal in the chosen scope. Its token replaces any earlier
    /// one, including another client's; a failure keeps no report that Apply could use.
    fn preview_annotation(&mut self, edit: &mut Edit) {
        edit.applied = None;
        edit.review = None;
        let mut params = json!({"expected_revision": self.session.revision()});
        if let Some((target, _)) = edit.sheet.as_ref().filter(|_| edit.sheet_scope) {
            params["sheet"] = json!(target.id());
        }
        let result = self.session.execute(annotation::PREVIEW, &params);
        edit.error = match (result, self.session.project()) {
            (Ok(reply), Some(project)) => {
                edit.review = review(project, &reply);
                edit.review.is_none().then(|| "The annotation preview could not be read. Preview again.".into())
            }
            (Ok(_), None) => Some("No project is open.".into()),
            (Err(error), _) => Some(error.to_string()),
        };
    }

    /// Apply the reviewed token once. A refusal changes nothing, is explained in words and
    /// retires the token, keeping the report readable until a new preview.
    fn apply_annotation(&mut self, edit: &mut Edit) {
        let Some(review) = edit.review.as_mut() else { return };
        match self.session.apply(annotation::APPLY, &json!({"token": review.token})) {
            Ok(_) => {
                edit.applied = Some(review.renames);
                edit.error = None;
            }
            Err(error) => {
                review.refused = true;
                edit.error = Some(refusal(&error));
            }
        }
    }

    /// Draw the review. Apply is enabled only for the current preview of this opening with
    /// renames and no errors in an editing session; every other state says why it is not.
    pub(super) fn annotation_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let context = self.annotation_context(&edit);
        let read_only = self.session.scope() == SessionScope::ReadOnly;
        let revision = self.session.revision();
        let reviewed = edit.review.as_ref().is_some_and(|review| context && edit.applied.is_none() && review.revision == revision);
        let stale = context && edit.applied.is_none() && edit.review.is_some() && !reviewed;
        let current = reviewed && edit.review.as_ref().is_some_and(|review| !review.refused);
        let can_apply = current && !read_only && edit.review.as_ref().is_some_and(|review| review.renames > 0 && review.errors == 0);
        if stale != edit.stale {
            edit.stale = stale;
            // An edit made outside the dialog changes the status; show it before the next click.
            self.repaint_editors(ctx);
        }
        let mut sheet_scope = edit.sheet_scope;
        let mut again = false;
        let response = form::review_form(ctx, "annotation_review", "Annotate Schematic", "Annotate", can_apply, true, |ui| {
            if !context {
                ui.label("The project changed. Close this review and open Annotate again.");
                return;
            }
            ui.strong("Scope");
            let sheet_label = edit.sheet.as_ref().map(|(_, name)| format!("Current sheet: {name}"));
            let mut options = vec![(false, "project", "Entire project")];
            if let Some(label) = &sheet_label {
                options.push((true, "sheet", label.as_str()));
            }
            properties::named_tabs(ui, &mut sheet_scope, &options, "annotation_review:scope");
            let space = pcbcraft_chrome::Tokens::get().space_8;
            ui.add_space(space);
            // One status row above the report, always present, so a changed state never
            // moves the report or pushes the reason out of the bounded body.
            ui.horizontal(|ui| {
                again = controls::named_button(ui, true, "Preview again", "annotation_review:preview_again").clicked();
                match (&edit.error, &edit.review) {
                    (Some(error), _) => {
                        ui.label(shell::error(error));
                    }
                    (None, Some(review)) => {
                        ui.label(status(review, edit.applied, stale, read_only));
                    }
                    (None, None) => {}
                }
            });
            ui.add_space(space);
            if let Some(review) = &edit.review {
                let messages: Vec<_> = review.report.iter().collect();
                if form::report(ui, &messages, &mut edit.filters, false, true, "annotation_review:report").copy {
                    ui.ctx().copy_text(review.report.iter().map(|message| message.text.as_str()).collect::<Vec<_>>().join("\n"));
                }
            }
        });
        if response.close {
            self.repaint_editors(ctx);
            return;
        }
        if sheet_scope != edit.sheet_scope {
            edit.sheet_scope = sheet_scope;
            again = true;
        }
        if context && again {
            self.preview_annotation(&mut edit);
            self.repaint_editors(ctx);
        } else if response.primary && can_apply {
            self.apply_annotation(&mut edit);
            self.views.sync(&self.session);
            self.repaint_editors(ctx);
        }
        self.dialog = Dialog::Annotate(edit);
    }
}

/// Say what Annotate will do, or why it is unavailable, in the order a person must act on it.
fn status(review: &Review, applied: Option<usize>, stale: bool, read_only: bool) -> String {
    let plural = |count: usize, one: &str, many: &str| format!("{count} {}", if count == 1 { one } else { many });
    if let Some(count) = applied {
        format!("Annotated {}. Undo restores the previous designators.", plural(count, "part", "parts"))
    } else if stale {
        "The design changed after this preview. Preview again before annotating.".into()
    } else if review.errors > 0 {
        "Fix the errors listed below before annotating.".into()
    } else if review.renames == 0 {
        "Nothing to annotate.".into()
    } else if read_only {
        "This session is read-only. You can review annotation but not apply it.".into()
    } else {
        format!("{} will change.", plural(review.renames, "designator", "designators"))
    }
}

/// Explain an Apply refusal. The dialog never sends a stale or read-only Apply, so the
/// engine refuses only a token another client replaced, or a reason it states itself.
fn refusal(error: &CommandError) -> String {
    match error {
        CommandError::Unavailable(_) => "Another preview replaced this one. Preview again before annotating.".into(),
        CommandError::StaleAnnotation { .. } => "The design changed after this preview. Preview again before annotating.".into(),
        _ => error.to_string(),
    }
}

/// Turn a preview reply into report rows: errors, each proposed rename, and placeholders that
/// stay unnumbered because they are locked. Unchanged numbered parts are not listed. Returns
/// `None` when the reply lacks its token or revision.
fn review(project: &Project, reply: &Value) -> Option<Review> {
    let token = reply["token"].as_str()?.to_owned();
    let revision = reply["revision"].as_u64()?;
    let preview = &reply["annotation_preview"];
    let names: BTreeMap<String, &str> = project.sheets().map(|sheet| (sheet.target.id().to_string(), sheet.name)).collect();
    let rows = preview["rows"].as_array().map(Vec::as_slice).unwrap_or_default();
    let text = |value: &Value, key: &str| value[key].as_str().unwrap_or_default().to_owned();
    // Every sheet the shared designator changes on, not only the representative unit's sheet.
    let sheet_names = |row: &Value| -> Vec<&str> {
        row["sheets"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|id| id.as_str().and_then(|id| names.get(id)).copied())
            .collect()
    };
    let listed = |sheets: Vec<&str>| if sheets.is_empty() { String::new() } else { format!(" · {}", sheets.join(", ")) };
    let sheet = |row: &Value| listed(sheet_names(row));
    let message = |kind, text| form::Message { kind, text, probe: false, action: None };
    let mut report = Vec::new();
    let errors = preview["errors"].as_array().map(Vec::as_slice).unwrap_or_default();
    for error in errors {
        let claimants = |key: &str| rows.iter().filter(|row| row["part_instance"] == error[key]).collect::<Vec<_>>();
        report.push(message(
            form::Kind::Error,
            match error["code"].as_str() {
                Some("duplicate_reference") => {
                    let parts = error["part_instances"].as_array().map_or(0, Vec::len);
                    let mut sheets: Vec<&str> = Vec::new();
                    for row in rows.iter().filter(|row| error["part_instances"].as_array().is_some_and(|ids| ids.contains(&row["part_instance"]))) {
                        for name in sheet_names(row) {
                            if !sheets.contains(&name) {
                                sheets.push(name);
                            }
                        }
                    }
                    format!("{} is used by {parts} parts{}. Rename all but one by hand.", text(error, "reference"), listed(sheets))
                }
                Some("no_available_reference") => match claimants("part_instance").first() {
                    Some(row) => format!("No free number for {}{}.", text(row, "current"), sheet(row)),
                    None => "No free number for a part.".into(),
                },
                _ => format!("The preview reported `{}`.", text(error, "code")),
            },
        ));
    }
    let (mut renames, mut held) = (0, 0);
    for row in rows {
        let (current, proposed) = (text(row, "current"), text(row, "proposed"));
        if current != proposed {
            renames += 1;
            report.push(message(form::Kind::Action, format!("{current} → {proposed}{}", sheet(row))));
        } else if row["locked"] == true && current.ends_with('?') {
            held += 1;
            report.push(message(form::Kind::Info, format!("{current}{} is locked and stays unnumbered.", sheet(row))));
        }
    }
    if renames == 0 && errors.is_empty() {
        // A locked placeholder still lacks a number, so the design is not complete.
        let text = if held > 0 { "No unlocked placeholder can be annotated." } else { "Every part in this scope already has a designator." };
        report.push(message(form::Kind::Info, text.into()));
    }
    Some(Review { token, revision, renames, errors: errors.len(), report, refused: false })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Native files and the editor refuse duplicates, so the report is checked from a reply:
    /// every claimant's sheet is named and the error counts against Apply.
    #[test]
    fn duplicate_and_exhausted_rows_are_reported_as_errors() {
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let project = session.project().unwrap();
        let sheet = project.sheets().next().unwrap();
        let reply = json!({"revision":4,"token":"t","annotation_preview":{
            "rows":[
                {"part_instance":"component-1","sheets":[sheet.target.id()],"locked":false,"current":"R1","proposed":"R1"},
                {"part_instance":"component-2","sheets":[sheet.target.id()],"locked":false,"current":"R1","proposed":"R1"},
                {"part_instance":"component-3","sheets":[sheet.target.id()],"locked":false,"current":"C?","proposed":"C?"},
                {"part_instance":"component-4","sheets":[sheet.target.id()],"locked":true,"current":"D?","proposed":"D?"}],
            "errors":[
                {"code":"duplicate_reference","reference":"R1","part_instances":["component-1","component-2"]},
                {"code":"no_available_reference","part_instance":"component-3"}]}});
        let review = review(project, &reply).unwrap();
        let texts: Vec<_> = review.report.iter().map(|message| (message.kind, message.text.as_str())).collect();
        let name = sheet.name;
        assert_eq!(
            texts,
            [
                (form::Kind::Error, format!("R1 is used by 2 parts · {name}. Rename all but one by hand.").as_str()),
                (form::Kind::Error, format!("No free number for C? · {name}.").as_str()),
                (form::Kind::Info, format!("D? · {name} is locked and stays unnumbered.").as_str()),
            ]
        );
        assert_eq!((review.renames, review.errors), (0, 2));
        assert_eq!(status(&review, None, false, false), "Fix the errors listed below before annotating.");
        assert!(super::review(project, &json!({"annotation_preview":{}})).is_none());
    }
}
