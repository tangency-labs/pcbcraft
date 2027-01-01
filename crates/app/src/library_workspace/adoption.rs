//! The Parts Library review uses the same transactions and results as MCP.
use crate::{PcbApp, adoption_work::PanePreparation};
use pcbcraft_chrome::{Tokens, controls, library_adoption, workspace};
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
    report: Arc<Value>,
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
    change_page: usize,
    preview: Option<ChangeView>,
    result: Option<ChangeView>,
    refusal: Option<String>,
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
            refusal: self.refusal.clone(),
            change_page: self.change_page,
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
        refusal: None,
        change_page: 0,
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
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum FooterAction {
        None,
        Cancel,
        Apply,
        Undo,
    }
    let Some(review) = state.as_mut() else {
        return false;
    };
    let busy = review.pending.is_some();
    let has_result = review.result.is_some();
    let has_preview = review.preview.is_some();
    let next_undo_authored = app.session.next_undo_is_authored();
    let can_undo = app.session.available("edit.undo");
    let title = if busy {
        "Library Updates"
    } else if has_result {
        "Library revisions adopted"
    } else {
        "Available library revisions"
    };
    let has_footer = busy || has_result || has_preview;
    let mut footer_action = FooterAction::None;
    let header = library_adoption::pane(
        ui,
        title,
        !busy,
        has_footer,
        |ui| review.show_body(ui, app),
        |ui| {
            if busy {
                if library_adoption::footer_button(ui, true, false, "Cancel preparation").clicked() {
                    footer_action = FooterAction::Cancel;
                }
            } else if has_result {
                // The pane closes when the revision changes, but a later local edit such as a color
                // change keeps it. Offer Undo only while the adoption is the next entry Undo restores.
                if !next_undo_authored {
                    ui.label("Undo the later edits first to undo this adoption.");
                } else if library_adoption::footer_button(ui, can_undo, true, "Undo adoption").clicked() {
                    footer_action = FooterAction::Undo;
                }
            } else if has_preview && library_adoption::footer_button(ui, true, true, "Apply reviewed updates").clicked() {
                footer_action = FooterAction::Apply;
            }
        },
    );
    if header.back {
        *state = None;
        app.message = None;
        ui.ctx().request_repaint();
        return true;
    }
    if header.reload {
        review.start(app, ui.ctx(), PendingKind::Discover, Value::Null);
    } else {
        match footer_action {
            FooterAction::Cancel => {
                review.pending = None;
                ui.ctx().request_repaint();
            }
            FooterAction::Undo => {
                app.run("edit.undo", &Value::Null);
                app.repaint_editors(ui.ctx());
            }
            FooterAction::Apply => {
                if let Some(preview) = review.preview.clone() {
                    let params = json!({"instances":review.selected,"expected_revision":preview.revision,"preview":preview.token});
                    review.start(app, ui.ctx(), PendingKind::Apply, params);
                }
            }
            FooterAction::None => {
                if review.pending.is_some() {
                    review.poll(app, ui.ctx());
                }
            }
        }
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

    #[cfg(test)]
    pub(super) fn select_matching_for_test(&mut self, prefix: &str) {
        self.selected = self.candidates.iter().filter(|row| row.label.starts_with(prefix)).map(|row| row.id.clone()).collect();
        self.preview = None;
        self.refusal = None;
    }

    #[cfg(test)]
    pub(super) fn refusal_for_test(&self) -> Option<&str> {
        self.refusal.as_deref()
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
        let pending = app
            .session
            .prepare_library_adoption(command, params)
            .map_err(|error| error.to_string())
            .and_then(|job| PanePreparation::start(ctx, job.with_full_publisher_notes()));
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
        self.refusal = None;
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
                self.change_page = 0;
                self.result = Some(change_view(report));
                app.file_notice = None;
                app.message = None;
                app.views.sync(&app.session);
                app.repaint_editors(ctx);
            }
            (PendingKind::Preview, Ok(report)) => {
                self.change_page = 0;
                self.preview = Some(change_view(report));
                app.message = None;
            }
            (PendingKind::Discover, Err(error)) => {
                app.message = Some(error);
            }
            (PendingKind::Preview | PendingKind::Apply, Err(error)) => {
                self.preview = None;
                self.refusal = Some(error.clone());
                app.message = Some(error);
            }
        }
    }

    /// Accumulate the chosen instance IDs, then render the scrollable review body between
    /// the fixed header and footer.
    fn show_body(&mut self, ui: &mut egui::Ui, app: &mut PcbApp) {
        if let Some((kind, _)) = &self.pending {
            ui.label(if *kind == PendingKind::Discover { "Loading available revisions…" } else { "Preparing library adoption…" });
            return;
        }
        if let Some(result) = &self.result {
            let max_height = ui.available_height().max(120.0);
            show_changes(ui, "library-adoption-result-rows", None, &result.report, &mut self.change_page, max_height);
            return;
        }
        let Some(list_revision) = self.list_revision else { return };
        ui.add(egui::Label::new("Choose instances to review their updates. Existing connections stay the same.").wrap());
        if self.candidates.is_empty() {
            ui.label("No supported updates from loaded sources.");
        } else {
            let row_height = ui.spacing().interact_size.y.max(ui.text_style_height(&egui::TextStyle::Body));
            let max_height = if self.preview.is_some() || self.refusal.is_some() {
                (ui.available_height() * 0.24).clamp(72.0, 128.0)
            } else {
                (ui.available_height() * 0.45).clamp(120.0, 280.0)
            };
            library_adoption::list_frame(ui, "library_adoption_candidates", |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("library-adoption-candidates")
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                    .content_margin(egui::Margin::symmetric(Tokens::get().space_8 as i8, Tokens::get().space_4 as i8))
                    .min_scrolled_height(max_height)
                    .max_height(max_height)
                    .auto_shrink([false, true])
                    .show_rows(ui, row_height, self.candidates.len(), |ui, range| {
                        workspace::describe_scroll_viewport(ui);
                        for row in &self.candidates[range] {
                            let mut checked = self.selected.contains(&row.id);
                            if controls::checkbox(ui, &mut checked, row.label.as_str()).changed() {
                                if checked {
                                    self.selected.insert(row.id.clone());
                                } else {
                                    self.selected.remove(&row.id);
                                }
                                self.preview = None;
                                self.refusal = None;
                            }
                        }
                    });
            });
        }
        if library_adoption::enabled_button(ui, !self.selected.is_empty(), "Preview selected updates").clicked() {
            let params = json!({"instances":self.selected,"expected_revision":list_revision});
            self.start(app, ui.ctx(), PendingKind::Preview, params);
            return;
        }
        if let Some(reason) = &self.refusal {
            library_adoption::list_frame(ui, "library_adoption_refusal", |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("library-adoption-refusal")
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                    .content_margin(egui::Margin::same(Tokens::get().space_8 as i8))
                    .min_scrolled_height(160.0)
                    .max_height(160.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        workspace::describe_scroll_viewport(ui);
                        ui.add(egui::Label::new(reason.as_str()).wrap());
                    });
            });
        }
        let Some(preview) = self.preview.clone() else { return };
        let max_height = ui.available_height().max(120.0);
        show_changes(ui, "library-adoption-preview-rows", Some("Review selected updates"), &preview.report, &mut self.change_page, max_height);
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

/// Keep the immutable review report shared between panes without copying all the notes on repaint.
fn change_view(report: Value) -> ChangeView {
    ChangeView {
        revision: report["revision"].as_u64().unwrap_or(0),
        token: report["preview"].as_str().unwrap_or_default().to_owned(),
        report: Arc::new(report),
    }
}

/// Render the first page of `report`'s adoption changes in widget tests.
#[cfg(test)]
pub(super) fn show_report(ui: &mut egui::Ui, report: &Value) {
    let mut page = 0;
    let max_height = ui.available_height().clamp(120.0, 600.0);
    show_changes(ui, "library-adoption-preview-rows", None, report, &mut page, max_height);
}

// Rows have variable height because notes and field values wrap. Directly index a fixed-size
// page instead of laying out every change (including full notes) on each repaint.
const CHANGES_PER_PAGE: usize = 8;

/// Render one page of exact changes inside a bounded scrollable list frame without truncating
/// the source notes or field values.
fn show_changes(ui: &mut egui::Ui, id_salt: &str, section_title: Option<&str>, report: &Value, page: &mut usize, max_height: f32) {
    let Some(rows) = report["changes"].as_array().filter(|rows| !rows.is_empty()) else { return };
    let t = Tokens::get();
    let page_count = rows.len().div_ceil(CHANGES_PER_PAGE);
    *page = (*page).min(page_count - 1);
    if section_title.is_some() || page_count > 1 {
        library_adoption::section_bar(ui, section_title.unwrap_or("Adopted changes"), |ui| {
            if page_count > 1 {
                let mut changed = false;
                if library_adoption::enabled_button(ui, *page + 1 < page_count, "Next change page").clicked() {
                    *page += 1;
                    changed = true;
                }
                if library_adoption::enabled_button(ui, *page > 0, "Previous change page").clicked() {
                    *page -= 1;
                    changed = true;
                }
                if changed {
                    ui.ctx().request_repaint();
                }
                ui.label(format!("Change page {} of {page_count}", *page + 1));
            }
        });
    }
    let start = *page * CHANGES_PER_PAGE;
    let scroll_height = (ui.available_height() - t.space_16 - 2.0).clamp(120.0, max_height.max(120.0));
    library_adoption::list_frame(ui, id_salt, |ui| {
        egui::ScrollArea::vertical()
            .id_salt((id_salt, *page))
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
            .content_margin(egui::Margin::same(t.space_8 as i8))
            .min_scrolled_height(scroll_height)
            .max_height(scroll_height)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                workspace::describe_scroll_viewport(ui);
                let slice = &rows[start..(start + CHANGES_PER_PAGE).min(rows.len())];
                for (index, row) in slice.iter().enumerate() {
                    if index > 0 {
                        ui.add_space(t.space_8);
                    }
                    ui.push_id(start + index, |ui| show_change_row(ui, report, row));
                }
            });
    });
}

/// Render one part's grouped change card: reference and revision header, wrapped publisher
/// notes, appended units and terminals, drawing notice, and Field / Before / After columns.
fn show_change_row(ui: &mut egui::Ui, report: &Value, row: &Value) {
    let text = |key: &str| row[key].as_str().unwrap_or_default();
    let pin = &row["to"];
    let header = format!(
        "{}: {}/{} r{} → r{}",
        text("reference"),
        pin["library"].as_str().unwrap_or_default(),
        pin["id"].as_str().unwrap_or_default(),
        row["from"]["revision"],
        pin["revision"]
    );
    let fields: Vec<_> = row["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|field| {
            let text = |key: &str| field[key].as_str().unwrap_or_default();
            // A part can have several packages, each with its own 3D model.
            let name = match (text("field"), field["package"].as_str()) {
                ("model", Some(package)) => format!("3D model, package {package}"),
                (name, _) => name.to_owned(),
            };
            library_adoption::FieldChange { field: name, before: text("before"), after: text("after") }
        })
        .collect();
    let note_slice = publisher_notes_after_pin(report, row);
    let additions = |key: &str| row[key].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
    let units = additions("added_units");
    let terminals = additions("added_terminals");
    library_adoption::change_card(
        ui,
        &header,
        row["drawing_changed"] == true && units.is_empty(),
        |ui| {
            let mut offset = note_page_offset(ui, report, row, note_slice.len());
            if note_slice.len() > CHANGES_PER_PAGE {
                let id = note_page_id(ui, report, row);
                let changed = ui.push_id(id, |ui| note_paging_bar(ui, &mut offset, note_slice.len())).inner;
                if changed {
                    ui.data_mut(|data| data.insert_temp(id, offset));
                    ui.ctx().request_repaint();
                }
            }
            let notes: Vec<_> = note_slice.iter().skip(offset).take(CHANGES_PER_PAGE).filter_map(parse_note_entry).collect();
            library_adoption::notes_box(ui, &notes);
            if !units.is_empty() {
                ui.add(egui::Label::new(format!("Added units (unplaced): {units}")).wrap());
                if !terminals.is_empty() {
                    ui.add(egui::Label::new(format!("Added terminals: {terminals}")).wrap());
                }
                if row["drawing_changed"] == true {
                    ui.add(egui::Label::new("Drawing changed; existing pins and connection points stay the same.").wrap());
                }
            }
        },
        &fields,
    );
}

/// Return the slice of publisher notes strictly after `row`'s pinned revision.
fn publisher_notes_after_pin<'a>(report: &'a Value, row: &Value) -> &'a [Value] {
    let Some(slot) = row["history"].as_u64() else { return &[] };
    let Some(history) = report["publisher_notes"][slot as usize].as_array() else { return &[] };
    let pinned = row["from"]["revision"].as_u64().unwrap_or_default();
    let start = history.partition_point(|entry| entry["revision"].as_u64().unwrap_or_default() <= pinned);
    &history[start..]
}

/// Decode one publisher note JSON object into its heading and wrapped note text.
fn parse_note_entry(entry: &Value) -> Option<library_adoption::NoteEntry<'_>> {
    use pcbcraft_engine::library::revision_change::Reason;
    let reason = serde_json::from_value::<Reason>(entry["reason"].clone()).ok()?;
    let note = entry["note"].as_str()?;
    Some(library_adoption::NoteEntry { heading: format!("Publisher note r{} — {}", entry["revision"], reason.label()), note })
}

/// Stable egui temp-data key for a change row's independent note page offset.
fn note_page_id(ui: &egui::Ui, report: &Value, row: &Value) -> egui::Id {
    ui.make_persistent_id((report["preview"].as_str(), row["part_instance"].as_str()))
}

/// Read the stored note page offset clamped to the available note count.
fn note_page_offset(ui: &egui::Ui, report: &Value, row: &Value, total: usize) -> usize {
    if total <= CHANGES_PER_PAGE {
        return 0;
    }
    let id = note_page_id(ui, report, row);
    ui.data(|data| data.get_temp::<usize>(id)).unwrap_or_default().min(total.saturating_sub(1))
}

/// Draw Previous/Next paging buttons for a change row with more than one page of notes.
fn note_paging_bar(ui: &mut egui::Ui, offset: &mut usize, total: usize) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        if library_adoption::enabled_button(ui, *offset > 0, "Previous notes").clicked() {
            *offset = offset.saturating_sub(CHANGES_PER_PAGE);
            changed = true;
        }
        if library_adoption::enabled_button(ui, *offset + CHANGES_PER_PAGE < total, "Next notes").clicked() {
            *offset += CHANGES_PER_PAGE;
            changed = true;
        }
        ui.label(format!("Notes {}–{} of {total}", *offset + 1, (*offset + CHANGES_PER_PAGE).min(total)));
    });
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };

    /// A row never includes notes at or before its own pin, even with a shared history, and
    /// clicking Next/Previous notes updates both the range label and rendered notes on the
    /// same frame while requesting an immediate repaint.
    #[test]
    fn publisher_notes_start_after_the_placed_revision_and_page_in_order() {
        let notes: Vec<_> = (2..=11).map(|r| json!({"revision":r,"reason":"customer","note":format!("Request {r}")})).collect();
        let report = json!({
            "preview": "tok-1",
            "changes": [{
                "part_instance": "c1",
                "reference": "U1",
                "from": {"revision": 2},
                "to": {"library": "demo", "id": "part", "revision": 11},
                "history": 0
            }],
            "publisher_notes": [notes]
        });
        let mut harness = Harness::builder()
            .with_size(egui::vec2(900., 800.))
            .with_context_setup(pcbcraft_chrome::install)
            .build_ui(move |ui| show_report(ui, &report));
        harness.run();
        assert!(harness.query_by_label("Request 2").is_none());
        harness.get_by_label("Notes 1–8 of 9");
        harness.get_by_label("Publisher note r3 — Customer");
        harness.get_by_label("Request 3");
        harness.get_by_label("Request 10");
        assert!(harness.query_by_label("Request 11").is_none());
        assert!(harness.get_by_label("Previous notes").accesskit_node().is_disabled());
        assert!(!harness.get_by_label("Next notes").accesskit_node().is_disabled());

        let click_once = |harness: &mut Harness<'_>, label: &str| {
            let at = harness.get_by_label(label).rect().center();
            harness.hover_at(at);
            harness.run();
            let button =
                |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
            harness.input_mut().events.extend([button(true), button(false)]);
            harness.step();
        };

        // Single click frame: label and rendered notes advance together and schedule a repaint.
        click_once(&mut harness, "Next notes");
        harness.get_by_label("Notes 9–9 of 9");
        harness.get_by_label("Publisher note r11 — Customer");
        harness.get_by_label("Request 11");
        assert!(harness.query_by_label("Request 3").is_none());
        assert!(harness.query_by_label("Request 10").is_none());
        assert_eq!(harness.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay, std::time::Duration::ZERO);

        harness.step();
        assert!(harness.get_by_label("Next notes").accesskit_node().is_disabled());
        assert!(!harness.get_by_label("Previous notes").accesskit_node().is_disabled());

        click_once(&mut harness, "Previous notes");
        harness.get_by_label("Notes 1–8 of 9");
        harness.get_by_label("Request 3");
        harness.get_by_label("Request 10");
        assert!(harness.query_by_label("Request 11").is_none());
        assert_eq!(harness.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay, std::time::Duration::ZERO);
    }

    /// Exercise the shared preview/result renderer at the 4,096-instance limit with full notes
    /// at a standard desktop height, keeping trailing actions inside the viewport.
    #[test]
    fn large_adoption_review_submits_only_the_current_page_of_notes() {
        let note = |i: usize| format!("{i:04} {}", "x".repeat(1019));
        let rows: Vec<_> = (0..4096)
            .map(|i| {
                json!({"reference":format!("R{i}"),"from":{"revision":1},"to":{"library":"demo","id":"resistor","revision":2},
                       "history":i})
            })
            .collect();
        let histories: Vec<_> = (0..4096).map(|i| json!([{"revision":2,"reason":"other","note":note(i)}])).collect();
        let mut harness = Harness::builder().with_size(egui::vec2(1600., 900.)).with_context_setup(pcbcraft_chrome::install).build_ui_state(
            |ui, (report, page): &mut (Value, usize)| {
                let max_height = (ui.available_height() - 64.0).max(120.0);
                show_changes(ui, "library-adoption-preview-rows", Some("Review selected updates"), report, page, max_height);
                let _ = controls::button(ui, "Apply reviewed updates");
            },
            (json!({"changes":rows,"publisher_notes":histories}), 0_usize),
        );
        harness.run();
        let started = std::time::Instant::now();
        for _ in 0..8 {
            harness.run();
        }
        eprintln!("render 8 harness updates for 4,096 rows, 1,024 scalars per note: {:?}", started.elapsed());
        harness.get_by_label("Change page 1 of 512");
        assert!(harness.get_by_label("Apply reviewed updates").rect().bottom() < 900.0);
        for i in 0..8 {
            harness.get_by_label(&note(i));
        }
        assert!(harness.query_by_label(&note(8)).is_none());
        assert!(harness.query_by_label(&note(4095)).is_none());
        harness.get_by_label("Next change page").click();
        harness.run();
        harness.get_by_label("Change page 2 of 512");
        assert!(harness.get_by_label("Apply reviewed updates").rect().bottom() < 900.0);
        harness.get_by_label(&note(8));
        assert!(harness.query_by_label(&note(0)).is_none());
        harness.state_mut().1 = usize::MAX;
        harness.run();
        harness.get_by_label("Change page 512 of 512");
        assert!(harness.get_by_label("Apply reviewed updates").rect().bottom() < 900.0);
        harness.get_by_label(&note(4095));
        assert!(harness.get_by_label("Next change page").accesskit_node().is_disabled());
    }
}
