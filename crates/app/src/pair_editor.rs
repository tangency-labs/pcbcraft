//! Revision-bound form for authored differential relationships, hosted by the owning editor.

use crate::{Dialog, PcbApp, board_drc::jobs, editor_view::ViewInput};
use pcbcraft_chrome::{automation, catalog, controls, properties, rule_form as form, shell};
use pcbcraft_engine::{Project, nets};
use serde_json::json;
use std::{sync::Arc, time::Duration};
use uuid::Uuid;

pub(super) mod choices;
mod review;

/// Immutable chooser data and disposable form fields; member names are never command inputs.
#[derive(Debug)]
pub(super) struct Edit {
    source: ViewInput,
    project: Arc<Project>,
    index: Option<Arc<choices::Index>>,
    pages: Option<choices::Pages>,
    query_key: Option<(Option<Uuid>, String)>,
    choice_generation: u64,
    choices: jobs::Queue<choices::Job>,
    choice_failed: bool,
    selected: Option<Uuid>,
    positive: Option<Uuid>,
    negative: Option<Uuid>,
    name: String,
    search: String,
    error: Option<String>,
    preparation: jobs::Queue<nets::PairEditJob>,
    review: Option<review::Review>,
}

impl Edit {
    /// Keep the modal on the view that opened Rules, including detached editor windows.
    pub(super) fn source(&self) -> ViewInput {
        self.source
    }

    /// Keep opening independent of graph size: enqueue only an immutable snapshot handle.
    fn capture(source: ViewInput, project: Arc<Project>) -> Self {
        let mut choices = jobs::Queue::default();
        choices.submit(jobs::Request { id: 0, job: choices::Job::capture(project.clone()) });
        Self {
            source,
            project,
            index: None,
            pages: None,
            query_key: None,
            choice_generation: 0,
            choices,
            choice_failed: false,
            selected: None,
            positive: None,
            negative: None,
            name: String::new(),
            search: String::new(),
            error: None,
            preparation: jobs::Queue::default(),
            review: None,
        }
    }

    /// Poll one slice and start a replacement query only when text or selection changes.
    /// Invalidate the previous page before displaying any rows for the new query.
    fn poll_choices(&mut self, current: bool) {
        if !current {
            if self.choices.busy() {
                self.choices.cancel();
                let _ = self.choices.poll();
            }
            return;
        }
        if let Some(index) = &self.index
            && self.query_key.as_ref().is_none_or(|(selected, query)| *selected != self.selected || query != &self.search)
        {
            let pair = self.current();
            let retained = [pair.map(|p| p.positive), pair.map(|p| p.negative)];
            self.pages = None;
            self.query_key = Some((self.selected, self.search.clone()));
            self.choice_generation += 1;
            self.choices.submit(jobs::Request {
                id: self.choice_generation,
                job: choices::Job::filter(index.clone(), &self.search, self.selected, retained),
            });
            self.choice_failed = false;
        }
        if let Some(done) = self.choices.poll()
            && done.id == self.choice_generation
        {
            match done.report {
                Ok(Some(choices::Output::Index(index))) => self.index = Some(index),
                Ok(Some(choices::Output::Pages(pages))) => self.pages = Some(pages),
                Ok(None) => {}
                Err(error) => {
                    self.choice_failed = true;
                    self.error = Some(error);
                }
            }
        }
    }

    /// Load the unchanged state of the selected record, or clear fields for a new relationship.
    fn select(&mut self, selected: Option<Uuid>) {
        self.selected = selected;
        let pair = self.current();
        let positive = pair.map(|pair| pair.positive);
        let negative = pair.map(|pair| pair.negative);
        self.name = pair.map_or_else(String::new, |pair| pair.name.clone());
        self.positive = positive;
        self.negative = negative;
        self.error = None;
    }

    /// Disable unfilled and same-net submissions; the engine owns all authoritative validation.
    fn complete(&self) -> bool {
        !self.name.trim().is_empty() && self.positive.is_some() && self.negative.is_some() && self.positive != self.negative
    }

    /// Do not switch records over an unsaved draft; Cancel discards it explicitly.
    fn changed(&self) -> bool {
        self.current().map_or_else(
            || !self.name.is_empty() || self.positive.is_some() || self.negative.is_some(),
            |pair| self.name != pair.name || self.positive != Some(pair.positive) || self.negative != Some(pair.negative),
        )
    }

    /// Get the stored record for the selected UUID, independently of draft values.
    fn current(&self) -> Option<&nets::Pair> {
        let id = self.selected?;
        let pairs = self.project.differential_pairs();
        let index = pairs.binary_search_by_key(&id, |pair| pair.id).ok()?;
        Some(pairs[index].as_ref())
    }
}

/// A chooser or table row label, `<name> · <uuid>`. The full stable UUID keeps records with
/// equal display names distinct, both on screen and as accessible names; the pair chooser and
/// the Matching groups window share this format.
pub(super) fn choice_label(name: &str, id: Uuid) -> String {
    format!("{name} · {id}")
}

/// Render only the bounded page prepared outside the editor's popup code.
pub(super) fn chooser(ui: &mut egui::Ui, title: &str, handle: &str, label: &str, rows: &[choices::Entry], selected: &mut Option<Uuid>) {
    let trigger = controls::Choice::from_id_salt(title)
        .width(ui.available_width().min(500.))
        .selected_text(label)
        .show_ui(ui, |ui| {
            for (id, label) in rows.iter().take(choices::VISIBLE) {
                let option = ui.selectable_value(selected, Some(*id), label.as_ref());
                automation::publish(ui, &option, format!("{handle}:{id}"));
            }
            if rows.len() > choices::VISIBLE {
                ui.label("Use Filter choices to narrow this list.");
            }
        })
        .response
        .accessible_name(title);
    automation::publish(ui, &trigger, handle);
}

impl PcbApp {
    /// Navigate from Rules to a disposable pair editor only while its captured source is current.
    pub(super) fn begin_pairs_from(&mut self, source: ViewInput) -> Result<(), String> {
        if !self.views.view(source.view()).is_some_and(|view| view.accepts(source, &self.session)) {
            return Err("The originating view changed.".into());
        }
        let project = self.session.snapshot().ok_or("No project open.")?;
        self.dialog = Dialog::Pairs(Box::new(Edit::capture(source, project)));
        Ok(())
    }

    /// Retain invalid drafts with an error; stale forms cannot submit into a changed view or
    /// revision. One successful action closes the form and leaves history to the shared command.
    pub(super) fn pair_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let Some(view) = self.views.view(edit.source.view()) else { return };
        let current =
            view.accepts(edit.source, &self.session) && self.session.project().is_some_and(|project| std::ptr::eq(project, edit.project.as_ref()));
        edit.poll_choices(current);
        let preparing = edit.preparation.busy();
        let scope = format!("differential_pairs:{}", edit.source.view().0);
        if !preparing && let Some(mut review) = edit.review.take() {
            let review_scope = format!("{scope}:review");
            let (done, review_busy) = review.show(ctx, &self.session, edit.source.revision, current, edit.index.as_deref(), &review_scope);
            if !done {
                edit.review = Some(review);
            } else {
                ctx.request_repaint();
            }
            if review_busy || edit.choices.busy() {
                ctx.request_repaint_after(Duration::from_millis(8));
            }
            self.dialog = Dialog::Pairs(edit);
            return;
        }
        let dirty = edit.changed();
        let mut selected = edit.selected;
        let mut remove = false;
        let mut mark_reviewed = false;
        let mut discard = false;
        let mut open_review = false;
        let current_pair = edit.current().cloned();
        let index = edit.index.clone();
        let can_save = current && !preparing && dirty && edit.complete();
        let action = catalog::settings_form(ctx, crate::dialog_target!("differential_pairs"), "Differential pairs", "Save pair", can_save, |ui| {
            egui::ScrollArea::vertical().id_salt("differential_pair_form").auto_shrink([false, false]).show(ui, |ui| {
                pcbcraft_chrome::workspace::describe_scroll_viewport(ui);
                if !current {
                    ui.label(shell::error("The project or view changed. Close and reopen Differential pairs."));
                }
                if let Some(error) = &edit.error {
                    ui.label(shell::error(error));
                }
                ui.label("Pairs record intent only; they do not change copper or routing rules.");
                if preparing && current {
                    ui.label("Checking native document capacity…");
                } else if current && edit.pages.is_none() && !edit.choice_failed {
                    ui.label("Preparing pair choices…");
                }
                ui.add_enabled_ui(current && !preparing, |ui| {
                    let review_button = controls::button(ui, "Review pair suggestions…");
                    automation::publish(ui, &review_button, format!("{scope}:review"));
                    open_review = review_button.clicked();
                    let filter = controls::search(
                        ui,
                        ui.scope_id().with("pair_filter"),
                        &mut edit.search,
                        "Filter pairs or nets by name or ID",
                        "Filter choices",
                    );
                    automation::publish(ui, &filter, format!("{scope}:filter"));
                    let pages = edit.pages.as_ref().filter(|_| edit.query_key.as_ref().is_some_and(|(_, query)| query == &edit.search));
                    ui.add_enabled_ui(!dirty, |ui| {
                        let label = current_pair.as_ref().map_or_else(|| "Choose pair".into(), |pair| choice_label(&pair.name, pair.id));
                        chooser(
                            ui,
                            "Existing pair",
                            &format!("{scope}:pair"),
                            &label,
                            pages.map_or(&[], |page| page.pairs.as_slice()),
                            &mut selected,
                        );
                        if edit.selected.is_some() {
                            let new_pair = controls::button(ui, "New pair");
                            automation::publish(ui, &new_pair, format!("{scope}:new"));
                            if new_pair.clicked() {
                                selected = None;
                            }
                            let remove_pair =
                                controls::button(ui, "Remove pair").on_hover_text("Remove the relationship, not its nets. Undo restores it.");
                            automation::publish(ui, &remove_pair, format!("{scope}:remove"));
                            remove = remove_pair.clicked();
                        }
                    });
                    if edit.selected.is_none() && index.as_ref().is_some_and(|index| index.active_unpaired < 2) {
                        ui.label("At least two active unpaired nets are needed to create a new pair.");
                    }
                    if let Some(pair) = current_pair.as_ref()
                        && let nets::PairState::NeedsReview { reason } = &pair.state
                    {
                        form::conflict(ui, |ui| {
                            ui.label(format!("Needs review: {reason}"));
                            let both_active = index.as_ref().is_some_and(|index| index.active(pair.positive) && index.active(pair.negative));
                            let reviewed = ui
                                .add_enabled_ui(!dirty && both_active, |ui| controls::button(ui, "Mark reviewed"))
                                .inner
                                .on_hover_text("Confirm the current live endpoints and clear review status.");
                            automation::publish(ui, &reviewed, format!("{scope}:mark_reviewed"));
                            mark_reviewed = reviewed.clicked();
                        });
                    }
                    properties::named_text(ui, "Pair name", &mut edit.name, format!("{scope}:name"));
                    for (title, key, field, rows) in [
                        ("Positive net", "positive", &mut edit.positive, pages.map_or(&[][..], |page| page.positive.as_slice())),
                        ("Negative net", "negative", &mut edit.negative, pages.map_or(&[][..], |page| page.negative.as_slice())),
                    ] {
                        ui.label(title);
                        let label = field.and_then(|id| index.as_ref()?.label(id)).unwrap_or("Choose net");
                        chooser(ui, title, &format!("{scope}:{key}"), label, rows, field);
                    }
                    let discard_button = ui.add_enabled_ui(dirty, |ui| controls::button(ui, "Discard pair changes")).inner;
                    automation::publish(ui, &discard_button, format!("{scope}:discard"));
                    discard = discard_button.clicked();
                });
            });
        });
        if action.close {
            if edit.choices.busy() {
                edit.choices.cancel();
            }
            if let Some(review) = &mut edit.review {
                review.cancel();
            }
            return;
        }
        if preparing {
            if !current {
                edit.preparation.cancel();
            }
            if let Some(done) = edit.preparation.poll() {
                if current && done.source.is_current(&self.session) {
                    let result = done.report.and_then(|prepared| {
                        let prepared = prepared.ok_or_else(|| "Pair preparation canceled".to_owned())?.map_err(|error| error.to_string())?;
                        self.session.complete_pair_edit(prepared, false).map_err(|error| error.to_string())
                    });
                    match result {
                        Ok(_) => {
                            self.file_notice = None;
                            self.message = None;
                            self.views.sync(&self.session);
                            self.repaint_editors(ctx);
                            return;
                        }
                        Err(error) => edit.error = Some(error),
                    }
                }
                ctx.request_repaint();
            }
        } else if current && open_review {
            edit.review = Some(review::Review::default());
            ctx.request_repaint();
        } else if current && (discard || selected != edit.selected) {
            edit.select(selected);
        } else if current && (remove || mark_reviewed || action.primary && dirty && edit.complete()) {
            match self.prepare_pair(&edit, remove, mark_reviewed) {
                Ok(job) => {
                    edit.error = None;
                    edit.preparation.submit(jobs::Request { id: 0, job });
                }
                Err(error) => edit.error = Some(error),
            }
        }
        if edit.preparation.busy() || edit.choices.busy() {
            ctx.request_repaint_after(Duration::from_millis(8));
        } else if current
            && !edit.choice_failed
            && (edit.query_key.as_ref().is_none_or(|(selected, query)| *selected != edit.selected || query != &edit.search))
        {
            ctx.request_repaint();
        }
        self.dialog = Dialog::Pairs(edit);
    }

    /// Capture one shared revision-checked command, with a fresh ID only on creation.
    fn prepare_pair(&self, edit: &Edit, remove: bool, reviewed: bool) -> Result<nets::PairEditJob, String> {
        let pair = edit.selected.map_or_else(nets::new_pair_id, Ok).map_err(|error| error.to_string())?;
        let mut params = json!({"pair":pair, "expected_revision":edit.source.revision});
        let command = if remove {
            nets::REMOVE_PAIR
        } else {
            params["name"] = json!(edit.name);
            params["positive"] = json!(edit.positive);
            params["negative"] = json!(edit.negative);
            if reviewed {
                params["reviewed"] = json!(true);
            }
            if edit.selected.is_some() { nets::UPDATE_PAIR } else { nets::CREATE_PAIR }
        };
        self.session.prepare_pair_edit(command, &params).map_err(|error| error.to_string())
    }
}

// Two attributes so Clippy's `allow-*-in-tests` settings recognise the module as test code.
#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests;
