//! Shared connection setup flow for persistent library providers (#93, #94).
//!
//! Adding another provider later adds one entry to [`Provider`] and [`PROVIDERS`].
//! Provider-specific fields, authentication, caching and pinning stay in each provider's module.
use super::git;
use crate::{Dialog, PcbApp, dialog_target};
use pcbcraft_chrome::{Tokens, controls, library_workspace as chrome, shell};

/// Available persistent library providers in **Add connection +**.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Provider {
    Git,
}

pub(crate) const PROVIDERS: [Provider; 1] = [Provider::Git];
pub(crate) const PROVIDER_LABELS: [&str; 1] = ["Git"];

impl Provider {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Git => "Git",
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

    fn show(&mut self, ui: &mut egui::Ui, enabled: bool) {
        match self {
            Self::Git(selection) => git::form_fields(ui, selection, enabled),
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

#[derive(Debug)]
enum Step {
    ChooseProvider,
    Configure { form: ProviderForm, testing: bool, error: Option<String> },
    Preview { form: ProviderForm, preview: Box<Preview> },
}

/// Shared connection setup dialog state: choose provider, provider form, test and preview,
/// save, and cancel.
#[derive(Debug)]
pub(crate) struct Flow {
    step: Step,
}

impl Flow {
    pub(crate) fn choose_provider() -> Self {
        Self { step: Step::ChooseProvider }
    }

    pub(crate) fn for_provider(provider: Provider) -> Self {
        Self { step: Step::Configure { form: provider.default_form(), testing: false, error: None } }
    }

    pub(crate) fn has_staged_preview(&self) -> bool {
        matches!(self.step, Step::Preview { .. })
    }

    pub(crate) fn on_preview_outcome(&mut self, outcome: PreviewOutcome) {
        let Step::Configure { form, testing, error } = &mut self.step else {
            return;
        };
        *testing = false;
        match outcome {
            PreviewOutcome::Ready(preview) => {
                let kept = form.clone();
                self.step = Step::Preview { form: kept, preview };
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
        let flow = provider.map_or_else(Flow::choose_provider, Flow::for_provider);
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

    fn save_connection_preview(&mut self, ctx: &egui::Context, staged: &Staged) -> Result<String, String> {
        match staged {
            Staged::Git(staged) => self.save_git_connection(ctx, staged),
        }
    }

    /// Render the shared **Add connection** flow. Cancellation or closing leaves existing
    /// registrations and the catalog unchanged and cancels any active test fetch.
    pub(crate) fn add_connection_dialog(&mut self, ctx: &egui::Context, mut flow: Flow) {
        struct UiAction {
            picked: Option<Provider>,
            back: bool,
            test: bool,
            cancel_fetch: bool,
            save: bool,
            cancel: bool,
        }
        let mut actions = UiAction { picked: None, back: false, test: false, cancel_fetch: false, save: false, cancel: false };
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
                            if controls::button(ui, provider.label()).clicked() {
                                actions.picked = Some(provider);
                            }
                            ui.label(egui::RichText::new(provider.summary()).small().color(Tokens::get().text_dim));
                        });
                    }
                }
                Step::Configure { form, testing, error } => {
                    chrome::detail(ui, "Provider", form.provider().label());
                    ui.add_space(Tokens::get().space_4);
                    form.show(ui, !*testing);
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
                Step::Preview { form, preview } => {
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
                    if let Some(error) = &preview.error {
                        ui.add_space(Tokens::get().space_8);
                        ui.label(shell::error(error.as_str()));
                    }
                }
            },
            |ui, flow| {
                ui.horizontal(|ui| {
                    match &flow.step {
                        Step::ChooseProvider => {}
                        Step::Configure { testing, .. } => {
                            if controls::named_button(ui, !*testing, "Back", "add_connection:back").clicked() {
                                actions.back = true;
                            }
                            if controls::named_button(ui, !*testing && !busy, "Test & preview", "add_connection:test").clicked() {
                                actions.test = true;
                            }
                        }
                        Step::Preview { preview, .. } => {
                            if controls::named_button(ui, true, "Back", "add_connection:back").clicked() {
                                actions.back = true;
                            }
                            let can_save = preview.error.is_none() && !busy;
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
        if actions.cancel_fetch {
            let _ = self.library_sources.cancel_git();
        }
        if closing || actions.cancel {
            if matches!(flow.step, Step::Configure { testing: true, .. }) {
                let _ = self.library_sources.cancel_git();
            }
            self.library_sources.clear_staged_git_preview();
            return;
        }
        if let Some(provider) = actions.picked {
            self.library_sources.clear_staged_git_preview();
            flow = Flow::for_provider(provider);
        } else if actions.back {
            self.library_sources.clear_staged_git_preview();
            flow.step = match flow.step {
                Step::ChooseProvider | Step::Configure { .. } => Step::ChooseProvider,
                Step::Preview { form, .. } => Step::Configure { form, testing: false, error: None },
            };
        } else if actions.test {
            if let Step::Configure { form, testing, error } = &mut flow.step {
                match self.start_connection_preview(ctx, form) {
                    Ok(()) => {
                        *testing = true;
                        *error = None;
                    }
                    Err(err) => {
                        *error = Some(err);
                    }
                }
            }
        } else if actions.save
            && let Step::Preview { preview, .. } = &mut flow.step
        {
            match self.save_connection_preview(ctx, &preview.staged) {
                Ok(source_id) => {
                    self.select_library_source(source_id);
                    self.message = None;
                    return;
                }
                Err(err) => {
                    preview.error = Some(err);
                }
            }
        }
        self.dialog = Dialog::AddConnection(Box::new(flow));
    }
}
