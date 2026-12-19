//! Disposable review state for name-based suggestions. No control applies a suggestion.

use super::choices;
use crate::board_drc::jobs;
use pcbcraft_chrome::{automation, catalog, controls, properties, shell};
use pcbcraft_engine::{
    Session,
    nets::{PairProposal, PairProposalJob, PairSkipReason},
};
use serde_json::json;

const ROWS_PER_PAGE: usize = 8;

/// Availability of the pair editor's chooser index for endpoint labels in the review list.
#[derive(Clone, Copy, Debug)]
pub(super) enum ChooserIndex<'a> {
    Ready(&'a choices::Index),
    Loading,
    Failed(&'a str),
}

/// Outcome of one review frame returned to the hosting pair dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ReviewFrame {
    pub(super) close: bool,
    pub(super) busy: bool,
    pub(super) retry_choices: bool,
}

#[derive(Debug, Default)]
pub(super) struct Review {
    custom: bool,
    positive: String,
    negative: String,
    report: Option<PairProposal>,
    page: usize,
    error: Option<String>,
    generation: u64,
    job: jobs::Queue<PairProposalJob>,
}

/// Human-facing explanations for the engine's stable skip reasons.
fn reason_text(reason: PairSkipReason) -> &'static str {
    match reason {
        PairSkipReason::AlreadyPaired => "Already paired",
        PairSkipReason::NeedsPersistentId => "Net has no persistent ID",
        PairSkipReason::AmbiguousMatch => "Ambiguous match",
        PairSkipReason::InvalidPairName => "Shared name is not a valid pair name",
        PairSkipReason::MissingPartner => "No matching partner",
        PairSkipReason::PartnerAlreadyPaired => "Partner is already paired",
        PairSkipReason::PartnerNeedsPersistentId => "Partner has no persistent ID",
    }
}

impl Review {
    /// Cancel any in-flight suggestion worker without joining.
    pub(super) fn cancel(&mut self) {
        if self.job.busy() {
            self.job.cancel();
            let _ = self.job.poll();
        }
    }

    #[cfg(test)]
    pub(super) fn busy(&self) -> bool {
        self.job.busy()
    }

    #[cfg(test)]
    pub(super) fn progress(&self) -> Option<pcbcraft_engine::board::drc::CheckProgress> {
        self.job.progress()
    }

    /// Build only on explicit input through the bounded worker queue, and discard results
    /// whenever the originating view or revision changes.
    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        session: &Session,
        revision: u64,
        current: bool,
        chooser: ChooserIndex<'_>,
        scope: &str,
    ) -> ReviewFrame {
        if !current {
            self.cancel();
        } else if let Some(done) = self.job.poll()
            && done.id == self.generation
        {
            if done.source.is_current(session) {
                match done.report {
                    Ok(Some(Ok(report))) => {
                        self.report = Some(report);
                        self.error = None;
                    }
                    Ok(Some(Err(error))) => {
                        self.report = None;
                        self.error = Some(error.to_string());
                    }
                    Ok(None) => {}
                    Err(error) => {
                        self.report = None;
                        self.error = Some(error);
                    }
                }
            }
            ctx.request_repaint();
        }
        let busy = self.job.busy();
        let mut back = false;
        let mut changed = false;
        let mut retry_choices = false;
        let target = crate::dialog_target!("differential_pairs");
        let action = catalog::settings_form(ctx, target, "Review pair suggestions", "Build review list", current && !busy, |ui| {
            let back_button = controls::button(ui, "Back to pairs");
            automation::publish(ui, &back_button, format!("{scope}:back"));
            back = back_button.clicked();
            if !current {
                ui.label(shell::error("The project or view changed. Close and reopen Differential pairs."));
            }
            ui.label("Review only. No pairs or net IDs are created.");
            if busy && current {
                ui.label("Building pair review list…");
            }
            if let Some(error) = &self.error {
                ui.label(shell::error(error));
            }
            ui.add_enabled_ui(current && !busy, |ui| {
                let custom_box = controls::checkbox(ui, &mut self.custom, "Use custom suffixes");
                automation::publish(ui, &custom_box, format!("{scope}:custom"));
                changed = custom_box.changed();
                if self.custom {
                    changed |= properties::named_text(ui, "Positive suffix", &mut self.positive, format!("{scope}:positive_suffix")).changed();
                    changed |= properties::named_text(ui, "Negative suffix", &mut self.negative, format!("{scope}:negative_suffix")).changed();
                } else {
                    ui.label("Default suffixes: _P/_N, +/-, _DP/_DN (case-sensitive).");
                }
                if current
                    && !changed
                    && !busy
                    && let Some(report) = &self.report
                {
                    show_report(ui, report, &mut self.page, chooser, scope, &mut retry_choices);
                }
            });
        });
        if changed || !current {
            self.cancel();
            self.report = None;
            self.error = None;
        }
        if back || action.close {
            self.cancel();
            return ReviewFrame { close: true, busy: false, retry_choices: false };
        }
        if current && action.primary && !self.job.busy() {
            self.start(session, revision);
            retry_choices |= matches!(chooser, ChooserIndex::Failed(_));
            ctx.request_repaint();
        }
        ReviewFrame { close: false, busy: self.job.busy(), retry_choices }
    }

    /// Admit the same revision-checked catalog query as MCP on the background worker queue.
    fn start(&mut self, session: &Session, revision: u64) {
        let mut params = json!({"expected_revision":revision});
        if self.custom {
            params["positive_suffix"] = json!(self.positive);
            params["negative_suffix"] = json!(self.negative);
        }
        self.page = 0;
        self.report = None;
        match session.prepare_pair_proposal(&params) {
            Ok(job) => {
                self.error = None;
                self.generation += 1;
                self.job.submit(jobs::Request { id: self.generation, job });
            }
            Err(error) => {
                self.error = Some(error.to_string());
            }
        }
    }
}

/// Page through the whole result without laying out thousands of rows in one frame.
fn show_report(ui: &mut egui::Ui, report: &PairProposal, page: &mut usize, chooser: ChooserIndex<'_>, scope: &str, retry_choices: &mut bool) {
    let total = report.pairs.len() + report.skipped.len();
    ui.label(format!("Suggested pairs: {} · Skipped nets: {}", report.pairs.len(), report.skipped.len()));
    if !report.pairs.is_empty()
        && let ChooserIndex::Failed(error) = chooser
    {
        ui.horizontal_wrapped(|ui| {
            ui.label(shell::error(format!("Chooser labels unavailable: {error}")));
            let retry = controls::button(ui, "Retry chooser labels");
            automation::publish(ui, &retry, format!("{scope}:retry_choices"));
            *retry_choices |= retry.clicked();
        });
    }
    let pages = total.div_ceil(ROWS_PER_PAGE);
    if pages > 1 {
        ui.horizontal_wrapped(|ui| {
            let prev = ui.add_enabled_ui(*page > 0, |ui| controls::button(ui, "Previous page")).inner;
            automation::publish(ui, &prev, format!("{scope}:previous_page"));
            if prev.clicked() {
                *page = page.saturating_sub(1);
            }
            ui.label(format!("Page {} of {pages}", *page + 1));
            let next = ui.add_enabled_ui(*page + 1 < pages, |ui| controls::button(ui, "Next page")).inner;
            automation::publish(ui, &next, format!("{scope}:next_page"));
            if next.clicked() {
                *page += 1;
            }
        });
    }
    let remaining = ui.available_height().clamp(0., 230.);
    egui::ScrollArea::vertical().id_salt("pair_review_results").max_height(remaining).show(ui, |ui| {
        pcbcraft_chrome::workspace::describe_scroll_viewport(ui);
        for row in *page * ROWS_PER_PAGE..((*page + 1) * ROWS_PER_PAGE).min(total) {
            if let Some(pair) = report.pairs.get(row) {
                let [p, n] = &pair.pattern;
                let summary = format!("{}: {}{p} (+), {}{n} (−)", pair.name, pair.name, pair.name);
                ui.label(&summary).on_hover_text(&summary);
                for (role, id) in [("Positive", pair.positive), ("Negative", pair.negative)] {
                    match chooser {
                        ChooserIndex::Ready(index) => {
                            if let Some(label) = index.label(id) {
                                let text = format!("{role} chooser: {label}");
                                ui.label(&text).on_hover_text(&text);
                            }
                        }
                        ChooserIndex::Loading => {
                            ui.label(format!("{role} chooser: Preparing chooser label…"));
                        }
                        ChooserIndex::Failed(_) => {
                            ui.label(format!("{role} chooser: Unavailable"));
                        }
                    }
                }
            } else if let Some(net) = report.skipped.get(row - report.pairs.len()) {
                let skipped_text = format!("Skipped {}: {}", net.name, reason_text(net.reason));
                let identity = net.net.map_or_else(|| format!("Schematic object {}", net.anchor.object), |id| id.to_string());
                ui.label(&skipped_text).on_hover_text(format!("{skipped_text}\n{identity}"));
            }
        }
    });
}
