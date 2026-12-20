//! Shared connection setup flow for persistent library providers (#93, #94).
//!
//! Adding another provider later adds one entry to [`Provider`] and [`PROVIDERS`].
//! Provider-specific fields, authentication, caching and pinning stay in each provider's module.
use super::git;
use crate::{Dialog, PcbApp, ViewId, dialog_target};
use pcbcraft_chrome::{Tokens, controls, library_workspace as chrome, shell};
use std::sync::Arc;

/// Available persistent library providers in **Add connection**.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Provider {
    Git,
}

pub(crate) const PROVIDERS: [Provider; 1] = [Provider::Git];
pub(crate) const PROVIDER_CHOICES: [(&str, &str); 1] = [("Git", "add_connection:provider:git")];

impl Provider {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Git => "Git",
        }
    }

    /// Stable live MCP target for selecting this provider in the menu and provider chooser.
    pub(crate) const fn handle(self) -> &'static str {
        match self {
            Self::Git => "add_connection:provider:git",
        }
    }

    pub(crate) const fn summary(self) -> &'static str {
        match self {
            Self::Git => "Native PCBcraft library in a Git repository with pinned commits.",
        }
    }

    fn default_form(self) -> ProviderForm {
        match self {
            Self::Git => ProviderForm::Git(git::default_selection()),
        }
    }
}

/// Provider-specific form entries kept editable across validation errors and preview edits.
#[derive(Clone, Debug)]
enum ProviderForm {
    Git(pcbcraft_storage::library::git::Selection),
}

impl ProviderForm {
    fn provider(&self) -> Provider {
        match self {
            Self::Git(_) => Provider::Git,
        }
    }

    fn show(&mut self, ui: &mut egui::Ui, enabled: bool, picker: &mut git::Picker, error: &mut Option<String>) {
        match self {
            Self::Git(selection) => picker.show(ui, selection, enabled, error),
        }
    }
}

/// Verified pre-save preview shown before registering a connection.
#[derive(Debug)]
pub(crate) struct Preview {
    pub(crate) library_name: String,
    pub(crate) library_id: String,
    pub(crate) origin: String,
    pub(crate) folder: String,
    pub(crate) reference: String,
    pub(crate) revision: String,
    pub(crate) item_count: usize,
    pub(crate) shared_origin_note: &'static str,
    pub(crate) error: Option<String>,
    pub(crate) staged: Staged,
}

#[derive(Debug)]
pub(crate) enum Staged {
    Git(git::StagedConnection),
}

/// Outcome delivered from a background provider test/preview worker.
#[derive(Debug)]
pub(crate) enum PreviewOutcome {
    Ready(Box<Preview>),
    Failed(String),
    Cancelled,
}

/// Outcome delivered from a background pre-save cache verification worker.
#[derive(Debug)]
pub(crate) enum SaveOutcome {
    Ready { source_id: String, source: Arc<pcbcraft_engine::library::sources::NativeSource>, locator: String, generation: u64 },
    Failed(String),
    Cancelled,
}

#[derive(Debug)]
enum Step {
    ChooseProvider,
    Configure { form: ProviderForm, testing: bool, error: Option<String> },
    Preview { form: ProviderForm, preview: Box<Preview>, saving: bool, save_error: Option<String> },
}

/// Shared connection setup dialog state: choose provider, provider form, test and preview,
/// save, and cancel.
#[derive(Debug)]
pub(crate) struct Flow {
    step: Step,
    view: Option<ViewId>,
    picker: git::Picker,
    auto_save: bool,
}

impl Flow {
    pub(crate) fn choose_provider() -> Self {
        Self { step: Step::ChooseProvider, view: None, picker: git::Picker::default(), auto_save: false }
    }

    pub(crate) fn for_provider(provider: Provider) -> Self {
        Self { step: Step::Configure { form: provider.default_form(), testing: false, error: None }, ..Self::choose_provider() }
    }

    pub(crate) fn with_view(mut self, view: ViewId) -> Self {
        self.view = Some(view);
        self
    }

    pub(crate) fn view(&self) -> Option<ViewId> {
        self.view
    }

    pub(crate) fn has_staged_preview(&self) -> bool {
        matches!(self.step, Step::Preview { .. })
    }

    /// Whether the preview step is waiting on a background cache verification worker to save.
    pub(crate) fn is_saving(&self) -> bool {
        matches!(self.step, Step::Preview { saving: true, .. })
    }

    /// Record a background save failure or cancellation on the preview step so the user can
    /// inspect the reason, retry Save, return to the form, or cancel.
    pub(crate) fn on_save_error(&mut self, message: String) {
        if let Step::Preview { saving, save_error, .. } = &mut self.step {
            *saving = false;
            *save_error = Some(message);
        }
    }

    #[cfg(test)]
    pub(crate) fn save_error(&self) -> Option<&str> {
        match &self.step {
            Step::Preview { save_error, .. } => save_error.as_deref(),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn begin_save_for_test(&mut self) {
        if let Step::Preview { saving, save_error, .. } = &mut self.step {
            *saving = true;
            *save_error = None;
        }
    }

    pub(crate) fn on_preview_outcome(&mut self, outcome: PreviewOutcome) {
        let Step::Configure { form, testing, error } = &mut self.step else {
            return;
        };
        *testing = false;
        match outcome {
            PreviewOutcome::Ready(preview) => {
                if let Some(discovery) = self.picker.preview() {
                    let Staged::Git(staged) = &preview.staged;
                    if !discovery.matches_snapshot(&staged.snapshot) {
                        *error = Some("Git revision changed. Go back and preview again before connecting.".into());
                        return;
                    }
                    self.auto_save = preview.error.is_none();
                }
                let kept = form.clone();
                self.step = Step::Preview { form: kept, preview, saving: false, save_error: None };
            }
            PreviewOutcome::Failed(message) => {
                *error = Some(message);
            }
            PreviewOutcome::Cancelled => {
                *error = Some("Connection test cancelled".into());
            }
        }
    }
}

impl PcbApp {
    pub(crate) fn open_connection_flow(&mut self, provider: Option<Provider>) {
        if self.library_sources.busy() || self.library_mutation_busy() {
            self.message = Some("Finish the current library operation first".into());
            return;
        }
        self.library_sources.clear_staged_git_preview();
        let view = self.views.active.id();
        let flow = provider.map_or_else(Flow::choose_provider, Flow::for_provider).with_view(view);
        self.dialog = Dialog::AddConnection(Box::new(flow));
    }

    fn start_connection_preview(&mut self, ctx: &egui::Context, form: &ProviderForm) -> Result<(), String> {
        if self.library_mutation_busy() {
            return Err("Finish the library operation first".into());
        }
        match form {
            ProviderForm::Git(selection) => {
                selection.validate()?;
                let id = self.library_sources.next_source(&self.session);
                self.library_sources.start_git_preview(ctx, self.session.libraries().generation(), id, selection.clone())
            }
        }
    }

    /// Start background verification of a staged preview snapshot so clicking Save never blocks
    /// the UI thread with disk I/O, hashing, or document decoding.
    fn start_connection_save(&mut self, ctx: &egui::Context, staged: &Staged) -> Result<(), String> {
        match staged {
            Staged::Git(staged) => self.start_git_save(ctx, staged),
        }
    }

    /// Apply a completed background save verification only while the Add connection preview is
    /// still actively waiting for it; orphaned or cancelled completions leave the catalog intact.
    pub(crate) fn finish_connection_save(&mut self, ctx: &egui::Context, outcome: SaveOutcome) {
        let initiating_view = match &self.dialog {
            Dialog::AddConnection(flow) if flow.is_saving() => flow.view(),
            _ => return,
        };
        match outcome {
            SaveOutcome::Ready { source_id, source, locator, generation } => {
                match self.commit_verified_git_connection(ctx, source_id, source, locator, generation) {
                    Ok(source_id) => {
                        self.dialog = Dialog::None;
                        self.select_library_source(initiating_view, source_id);
                        self.repaint_editors(ctx);
                        self.message = None;
                    }
                    Err(error) => {
                        if let Dialog::AddConnection(flow) = &mut self.dialog {
                            flow.on_save_error(error);
                        }
                    }
                }
            }
            SaveOutcome::Failed(error) => {
                if let Dialog::AddConnection(flow) = &mut self.dialog {
                    flow.on_save_error(error);
                }
            }
            SaveOutcome::Cancelled => {
                if let Dialog::AddConnection(flow) = &mut self.dialog {
                    flow.on_save_error("Connection save cancelled".into());
                }
            }
        }
    }

    /// Render the shared **Add connection** flow. Cancellation or closing leaves existing
    /// registrations and the catalog unchanged and cancels any active test fetch or save check.
    pub(crate) fn add_connection_dialog(&mut self, ctx: &egui::Context, mut flow: Flow) {
        struct UiAction {
            picked: Option<Provider>,
            back: bool,
            test: bool,
            cancel_fetch: bool,
            save: bool,
            cancel_save: bool,
            cancel: bool,
        }
        let mut actions = UiAction { picked: None, back: false, test: false, cancel_fetch: false, save: false, cancel_save: false, cancel: false };
        flow.picker.slot = self.library_sources.git.picker_busy.clone();
        actions.save = std::mem::take(&mut flow.auto_save);
        let active_stage = self.library_sources.git.active.as_ref().map(|progress| {
            let cancelling = progress.cancelled.load(std::sync::atomic::Ordering::Relaxed);
            let stage = progress.stage_text();
            (cancelling, stage)
        });
        let busy = self.library_sources.busy() || self.library_mutation_busy();
        let closing = shell::form_dialog_width(
            ctx,
            "add_connection",
            "Add connection",
            460.0,
            &mut flow,
            |ui, flow| match &mut flow.step {
                Step::ChooseProvider => {
                    ui.label("Choose a provider for a persistent library connection.");
                    ui.add_space(Tokens::get().space_8);
                    for provider in PROVIDERS {
                        ui.horizontal(|ui| {
                            if controls::named_button(ui, true, provider.label(), provider.handle()).clicked() {
                                actions.picked = Some(provider);
                            }
                            ui.label(egui::RichText::new(provider.summary()).small().color(Tokens::get().text_dim));
                        });
                    }
                }
                Step::Configure { form, testing, error } => {
                    chrome::detail(ui, "Provider", form.provider().label());
                    ui.add_space(Tokens::get().space_4);
                    form.show(ui, !*testing, &mut flow.picker, error);
                    if *testing {
                        ui.add_space(Tokens::get().space_8);
                        ui.horizontal(|ui| {
                            ui.spinner();
                            let (cancelling, stage) = active_stage.as_ref().map_or((false, "Testing connection…"), |(c, s)| {
                                (*c, if s.is_empty() { "Testing connection…" } else { s.as_str() })
                            });
                            ui.label(if cancelling { "Cancelling…" } else { stage });
                            if controls::named_button(ui, !cancelling, "Cancel fetch", "add_connection:cancel_fetch").clicked() {
                                actions.cancel_fetch = true;
                            }
                        });
                    }
                    if let Some(error) = error {
                        ui.add_space(Tokens::get().space_8);
                        ui.label(shell::error(error.as_str()));
                    }
                }
                Step::Preview { form, preview, saving, save_error } => {
                    chrome::detail(ui, "Provider", form.provider().label());
                    let items = if preview.item_count == 1 { "item" } else { "items" };
                    chrome::detail(ui, "Library", &format!("{} ({} · {} {items})", preview.library_name, preview.library_id, preview.item_count));
                    chrome::detail(ui, "Origin", &preview.origin);
                    if !preview.folder.is_empty() {
                        chrome::detail(ui, "Subfolder", &preview.folder);
                    }
                    chrome::detail(ui, "Resolved revision", &format!("{} ({})", preview.revision, preview.reference));
                    ui.add_space(Tokens::get().space_8);
                    ui.label(egui::RichText::new(preview.shared_origin_note).small().color(Tokens::get().text_dim));
                    if *saving {
                        ui.add_space(Tokens::get().space_8);
                        ui.horizontal(|ui| {
                            ui.spinner();
                            let (cancelling, stage) = active_stage.as_ref().map_or((false, "Verifying cached snapshot…"), |(c, s)| {
                                (*c, if s.is_empty() { "Verifying cached snapshot…" } else { s.as_str() })
                            });
                            ui.label(if cancelling { "Cancelling…" } else { stage });
                            if controls::named_button(ui, !cancelling, "Cancel save", "add_connection:cancel_save").clicked() {
                                actions.cancel_save = true;
                            }
                        });
                    }
                    if let Some(error) = preview.error.as_deref().or(save_error.as_deref()) {
                        ui.add_space(Tokens::get().space_8);
                        ui.label(shell::error(error));
                    }
                }
            },
            |ui, flow| {
                ui.horizontal(|ui| {
                    match &flow.step {
                        Step::ChooseProvider => {}
                        Step::Configure { testing, .. } => {
                            if controls::named_button(ui, !*testing && !flow.picker.busy(), "Back", "add_connection:back").clicked() {
                                actions.back = true;
                            }
                            let (label, handle) = if flow.picker.preview().is_some() {
                                ("Connect", "add_connection:save")
                            } else {
                                ("Test & preview", "add_connection:test")
                            };
                            if controls::named_button(ui, !*testing && !busy && flow.picker.can_submit(), label, handle).clicked() {
                                actions.test = true;
                            }
                        }
                        Step::Preview { preview, saving, .. } => {
                            if controls::named_button(ui, !*saving, "Back", "add_connection:back").clicked() {
                                actions.back = true;
                            }
                            let can_save = preview.error.is_none() && !busy && !*saving;
                            if controls::named_button(ui, can_save, "Save", "add_connection:save").clicked() {
                                actions.save = true;
                            }
                        }
                    }
                    if controls::named_button(ui, true, "Cancel", dialog_target!("add_connection", "cancel")).clicked() {
                        actions.cancel = true;
                    }
                });
            },
        );
        if actions.cancel_fetch || actions.cancel_save {
            let _ = self.library_sources.cancel_git();
        }
        if closing || actions.cancel {
            if matches!(flow.step, Step::Configure { testing: true, .. } | Step::Preview { saving: true, .. }) {
                let _ = self.library_sources.cancel_git();
            }
            self.library_sources.clear_staged_git_preview();
            return;
        }
        if let Some(provider) = actions.picked {
            self.library_sources.clear_staged_git_preview();
            flow.picker = git::Picker::default();
            flow.step = Step::Configure { form: provider.default_form(), testing: false, error: None };
        } else if actions.back {
            self.library_sources.clear_staged_git_preview();
            flow.step = match flow.step {
                step @ Step::Configure { .. } if flow.picker.back() => step,
                Step::ChooseProvider | Step::Configure { .. } => Step::ChooseProvider,
                Step::Preview { form, .. } => Step::Configure { form, testing: false, error: None },
            };
        } else if actions.test {
            if let Step::Configure { form, testing, error } = &mut flow.step {
                let ProviderForm::Git(input) = form;
                if let Some(selection) = flow.picker.selection(input) {
                    *error = self.start_connection_preview(ctx, &ProviderForm::Git(selection)).err();
                    *testing = error.is_none();
                } else {
                    let request = flow.picker.test_input(input);
                    *error = flow.picker.start(ctx, Some(request)).err();
                }
            }
        } else if actions.save
            && let Step::Preview { preview, saving, save_error, .. } = &mut flow.step
        {
            match self.start_connection_save(ctx, &preview.staged) {
                Ok(()) => {
                    *saving = true;
                    *save_error = None;
                }
                Err(err) => {
                    *save_error = Some(err);
                }
            }
        }
        self.dialog = Dialog::AddConnection(Box::new(flow));
    }
}
