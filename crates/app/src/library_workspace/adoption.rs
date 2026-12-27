//! The Parts Library review uses the same transactions and results as MCP.
use crate::{PcbApp, adoption_work::PanePreparation};
use pcbcraft_chrome::controls;
use pcbcraft_engine::{
    Project,
    library::sources::{APPLY_ADOPTION, AVAILABLE_REVISIONS, PREVIEW_ADOPTION},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    sync::{Arc, Weak},
};

#[derive(Clone, Debug)]
struct CandidateRow {
    id: String,
    label: String,
}

#[derive(Clone, Debug)]
struct ChangeView {
    revision: u64,
    token: String,
    lines: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingKind {
    Discover,
    Preview,
    Apply,
}

impl PendingKind {
    fn command(self) -> &'static str {
        match self {
            Self::Discover => AVAILABLE_REVISIONS,
            Self::Preview => PREVIEW_ADOPTION,
            Self::Apply => APPLY_ADOPTION,
        }
    }
}

/// A pane-local list and its current review. A new list never retains an old confirmation.
#[derive(Debug)]
pub(super) struct Review {
    baseline: Weak<Project>,
    revision: u64,
    generation: u64,
    list_revision: Option<u64>,
    candidates: Vec<CandidateRow>,
    selected: BTreeSet<String>,
    preview: Option<ChangeView>,
    result: Option<ChangeView>,
    pending: Option<(PendingKind, PanePreparation)>,
}

impl Clone for Review {
    /// Another pane may copy navigation but does not inherit a running publication.
    fn clone(&self) -> Self {
        Self {
            baseline: self.baseline.clone(),
            revision: self.revision,
            generation: self.generation,
            list_revision: self.list_revision,
            candidates: self.candidates.clone(),
            selected: self.selected.clone(),
            preview: self.preview.clone(),
            result: self.result.clone(),
            pending: None,
        }
    }
}

/// Start asynchronous revision discovery from the live project. This is a query, not an edit.
pub(super) fn start_discover(app: &mut PcbApp, ctx: &egui::Context) -> Result<Review, String> {
    if let Some(reason) = refusal(app, ctx, AVAILABLE_REVISIONS) {
        return Err(reason);
    }
    let project = app.session.snapshot().ok_or("No project is open.")?;
    let job = app.session.prepare_library_adoption(AVAILABLE_REVISIONS, Value::Null).map_err(|error| error.to_string())?;
    let pending = PanePreparation::start(ctx, job)?;
    ctx.request_repaint();
    Ok(Review {
        baseline: Arc::downgrade(&project),
        revision: app.session.revision(),
        generation: app.session.libraries().generation(),
        list_revision: None,
        candidates: Vec::new(),
        selected: BTreeSet::new(),
        preview: None,
        result: None,
        pending: Some((PendingKind::Discover, pending)),
    })
}

/// Display the selectable instances, exact review and confirmation inside the library pane.
/// Returns true when review owns the remaining pane instead of the browser.
pub(super) fn panel(ui: &mut egui::Ui, app: &mut PcbApp, state: &mut Option<Review>) -> bool {
    let project = app.session.snapshot();
    if state.as_ref().is_some_and(|review| {
        review.revision != app.session.revision()
            || review.generation != app.session.libraries().generation()
            || !project.as_ref().is_some_and(|project| review.baseline.ptr_eq(&Arc::downgrade(project)))
    }) {
        *state = None;
    }
    // The ribbon's Project › Updates opens the review and names any refusal; the browser
    // keeps the pane until then.
    if let Some(reason) = app.library_sources.command_refusal(AVAILABLE_REVISIONS) {
        if let Some(review) = state.as_mut()
            && review.cancel_pending()
        {
            app.message = Some(reason.into());
        }
        if state.as_ref().is_some_and(Review::is_empty) {
            *state = None;
        }
        return state.is_some();
    }
    if state.as_ref().is_some_and(Review::is_empty) {
        *state = None;
    }
    if state.is_none() {
        return false;
    }
    let busy = state.as_ref().is_some_and(|review| review.pending.is_some());
    let mut close = false;
    let mut refresh = false;
    ui.horizontal(|ui| {
        close = controls::button(ui, "Back to Parts Library").clicked();
        refresh = controls::enabled_button(ui, !busy, "Reload available revisions").clicked();
    });
    if close {
        *state = None;
        app.message = None;
        return false;
    }
    if refresh && let Some(review) = state.as_mut() {
        review.start(app, ui.ctx(), PendingKind::Discover, Value::Null);
    }
    if let Some(review) = state.as_mut() {
        egui::ScrollArea::vertical().id_salt("library-adoption-review").show(ui, |ui| review.show(ui, app));
    }
    if state.as_ref().is_some_and(Review::is_empty) {
        *state = None;
        ui.ctx().request_repaint();
    }
    true
}

fn refusal(app: &mut PcbApp, ctx: &egui::Context, command: &str) -> Option<String> {
    #[cfg(not(target_arch = "wasm32"))]
    return crate::live_control::adoption_refusal(app, ctx, command);
    #[cfg(target_arch = "wasm32")]
    {
        let _ = ctx;
        app.library_sources.command_refusal(command).map(str::to_owned).or_else(|| {
            (!matches!(app.dialog, crate::Dialog::None) || app.files.busy() || app.project_action_pending() || app.parts.is_modal())
                .then(|| format!("Finish the current dialog or file operation in the editor before running `{command}`"))
        })
    }
}

impl Review {
    pub(super) fn cancel_pending(&mut self) -> bool {
        self.pending.take().is_some()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.list_revision.is_none() && self.result.is_none() && self.pending.is_none()
    }

    #[cfg(test)]
    pub(super) fn select_all_for_test(&mut self) {
        self.selected = self.candidates.iter().map(|row| row.id.clone()).collect();
    }

    /// Take a ready result only while the pane and its command are still eligible.
    fn poll(&mut self, app: &mut PcbApp, ctx: &egui::Context) {
        let Some((kind, pending)) = &mut self.pending else { return };
        let kind = *kind;
        let command = kind.command();
        if let Some(reason) = refusal(app, ctx, command) {
            self.pending = None;
            app.message = Some(reason);
            return;
        }
        let Some(result) = pending.poll(ctx) else {
            return;
        };
        self.pending = None;
        let report = result.and_then(|prepared| {
            app.session.commit_library_adoption::<pcbcraft_engine::CommandError>(prepared, || Ok(())).map_err(|error| error.to_string())
        });
        self.finish(app, ctx, kind, report);
        ctx.request_repaint();
    }

    /// Capture this pane's request; preparation starts on a desktop worker or later web frames.
    fn start(&mut self, app: &mut PcbApp, ctx: &egui::Context, kind: PendingKind, params: Value) {
        let command = kind.command();
        if let Some(reason) = refusal(app, ctx, command) {
            app.message = Some(reason);
            return;
        }
        let pending =
            app.session.prepare_library_adoption(command, params).map_err(|error| error.to_string()).and_then(|job| PanePreparation::start(ctx, job));
        match pending {
            Ok(pending) => {
                self.pending = Some((kind, pending));
                app.message = None;
                ctx.request_repaint();
            }
            Err(error) => app.message = Some(error),
        }
    }

    /// Keep the report tied to the revision it describes, and sync views only after an edit.
    fn finish(&mut self, app: &mut PcbApp, ctx: &egui::Context, kind: PendingKind, report: Result<Value, String>) {
        match (kind, report) {
            (PendingKind::Discover, Ok(report)) => {
                if let Some(project) = app.session.snapshot() {
                    self.baseline = Arc::downgrade(&project);
                }
                self.revision = app.session.revision();
                self.generation = app.session.libraries().generation();
                self.list_revision = report["revision"].as_u64();
                self.candidates = candidate_rows(&report);
                self.selected.clear();
                self.preview = None;
                self.result = None;
                app.message = None;
            }
            (PendingKind::Apply, Ok(report)) => {
                if let Some(project) = app.session.snapshot() {
                    self.baseline = Arc::downgrade(&project);
                }
                self.revision = app.session.revision();
                self.preview = None;
                self.result = Some(change_view(&report));
                app.file_notice = None;
                app.message = None;
                app.views.sync(&app.session);
                app.repaint_editors(ctx);
            }
            (PendingKind::Preview, Ok(report)) => {
                self.preview = Some(change_view(&report));
                app.message = None;
            }
            (PendingKind::Discover, Err(error)) => {
                app.message = Some(error);
            }
            (PendingKind::Preview | PendingKind::Apply, Err(error)) => {
                self.preview = None;
                app.message = Some(error);
            }
        }
    }

    /// Accumulate the chosen instance IDs, then require explicit review before Apply.
    fn show(&mut self, ui: &mut egui::Ui, app: &mut PcbApp) {
        if let Some((kind, _)) = &self.pending {
            ui.label(if *kind == PendingKind::Discover { "Loading available revisions…" } else { "Preparing library adoption…" });
            if controls::button(ui, "Cancel preparation").clicked() {
                self.pending = None;
                ui.ctx().request_repaint();
            } else {
                self.poll(app, ui.ctx());
            }
            return;
        }
        if let Some(result) = &self.result {
            ui.heading("Library revisions adopted");
            show_changes(ui, "library-adoption-result-rows", &result.lines);
            // The pane closes when the revision changes, but a later local edit such as a color
            // change keeps it. Offer Undo only while the adoption is the next entry Undo restores.
            if !app.session.next_undo_is_authored() {
                ui.label("Undo the later edits first to undo this adoption.");
            } else if controls::enabled_button(ui, app.session.available("edit.undo"), "Undo adoption").clicked() {
                app.run("edit.undo", &Value::Null);
                app.repaint_editors(ui.ctx());
            }
            return;
        }
        let Some(list_revision) = self.list_revision else { return };
        ui.heading("Available library revisions");
        ui.label("Choose instances to review their updates. Existing connections stay the same.");
        if self.candidates.is_empty() {
            ui.label("No supported updates from loaded sources.");
        } else {
            let row_height = ui.spacing().interact_size.y.max(ui.text_style_height(&egui::TextStyle::Body));
            let max_height = (ui.available_height() * 0.4).clamp(120., 280.);
            egui::ScrollArea::vertical().id_salt("library-adoption-candidates").max_height(max_height).show_rows(
                ui,
                row_height,
                self.candidates.len(),
                |ui, range| {
                    for row in &self.candidates[range] {
                        let mut checked = self.selected.contains(&row.id);
                        if controls::checkbox(ui, &mut checked, row.label.as_str()).changed() {
                            if checked {
                                self.selected.insert(row.id.clone());
                            } else {
                                self.selected.remove(&row.id);
                            }
                            self.preview = None;
                        }
                    }
                },
            );
        }
        if controls::enabled_button(ui, !self.selected.is_empty(), "Preview selected updates").clicked() {
            let params = json!({"instances":self.selected,"expected_revision":list_revision});
            self.start(app, ui.ctx(), PendingKind::Preview, params);
            return;
        }
        let Some(preview) = self.preview.clone() else { return };
        ui.separator();
        ui.heading("Review selected updates");
        show_changes(ui, "library-adoption-preview-rows", &preview.lines);
        if controls::button(ui, "Apply reviewed updates").clicked() {
            let params = json!({"instances":self.selected,"expected_revision":preview.revision,"preview":preview.token});
            self.start(app, ui.ctx(), PendingKind::Apply, params);
        }
    }
}

/// Extract supported candidate rows once on discovery completion so repaints stay O(visible rows).
fn candidate_rows(list: &Value) -> Vec<CandidateRow> {
    list["instances"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let supported = entry["items"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|item| item["status"] == "Update available" && matches!(item["pinned"]["kind"].as_str(), Some("symbol" | "part")));
            if !supported {
                return None;
            }
            let id = entry["part_instance"].as_str()?;
            let reference = entry["reference"].as_str().unwrap_or(id);
            Some(CandidateRow { id: id.to_owned(), label: format!("{reference} ({id})") })
        })
        .collect()
}

/// Precompute formatted change lines once when preview or apply finishes.
fn change_view(report: &Value) -> ChangeView {
    let mut lines = Vec::new();
    for row in report["changes"].as_array().into_iter().flatten() {
        let text = |key: &str| row[key].as_str().unwrap_or_default();
        let pin = &row["to"];
        lines.push(format!(
            "{}: {}/{} r{} → r{}",
            text("reference"),
            pin["library"].as_str().unwrap_or_default(),
            pin["id"].as_str().unwrap_or_default(),
            row["from"]["revision"],
            pin["revision"]
        ));
        for field in row["fields"].as_array().into_iter().flatten() {
            let text = |key: &str| field[key].as_str().unwrap_or_default();
            // A part can have several packages, each with its own 3D model.
            let name = match (text("field"), field["package"].as_str()) {
                ("model", Some(package)) => format!("3D model, package {package}"),
                (name, _) => name.to_owned(),
            };
            lines.push(format!("{name}: {} → {}", text("before"), text("after")));
        }
        if row["drawing_changed"] == true {
            lines.push("Drawing changed; pins and connection points stay the same.".to_owned());
        }
        for unit in row["added_units"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            lines.push(format!("Adds unit {unit}; it starts unplaced."));
        }
        for terminal in row["added_terminals"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            lines.push(format!("Adds terminal {terminal}."));
        }
    }
    ChangeView { revision: report["revision"].as_u64().unwrap_or(0), token: report["preview"].as_str().unwrap_or_default().to_owned(), lines }
}

#[cfg(test)]
pub(super) fn show_report(ui: &mut egui::Ui, report: &Value) {
    show_changes(ui, "library-adoption-preview-rows", &change_view(report).lines);
}

/// Render only visible change lines inside a bounded viewport.
fn show_changes(ui: &mut egui::Ui, id_salt: &str, lines: &[String]) {
    if lines.is_empty() {
        return;
    }
    let height = ui.text_style_height(&egui::TextStyle::Body);
    let max_height = (ui.available_height() * 0.45).clamp(120., 280.);
    egui::ScrollArea::vertical().id_salt(id_salt).max_height(max_height).show_rows(ui, height, lines.len(), |ui, range| {
        for line in &lines[range] {
            ui.label(line.as_str());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::change_view;
    use serde_json::{Value, json};

    /// The review lists every appended unit and terminal after the revision line, and an
    /// update without additions shows no extra lines.
    #[test]
    fn change_view_lists_appended_units_and_terminals() {
        let row = |added_units: Value, added_terminals: Value| {
            json!({"revision":4,"preview":"token","changes":[{"reference":"U1","from":{"revision":2},
                "to":{"library":"demo","id":"divider","revision":3},"fields":[],"drawing_changed":false,
                "added_units":added_units,"added_terminals":added_terminals}]})
        };
        let view = change_view(&row(json!(["unit-b", "unit-c"]), json!(["3"])));
        assert_eq!(view.revision, 4);
        assert_eq!(view.token, "token");
        assert_eq!(
            view.lines,
            ["U1: demo/divider r2 → r3", "Adds unit unit-b; it starts unplaced.", "Adds unit unit-c; it starts unplaced.", "Adds terminal 3."]
        );
        assert_eq!(change_view(&row(json!([]), json!([]))).lines, ["U1: demo/divider r2 → r3"]);
    }
}
