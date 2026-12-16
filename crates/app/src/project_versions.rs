//! Version History: the Git commits that changed the open project, and a restore of one of them.
//!
//! Git and the comparison of projects run on a worker. The dialog and live clients see the same
//! state, and a restore is one undoable edit of the open project. Live clients follow each restore
//! to its end by its ID in [`Restores`], also after the dialog is gone.

use crate::{Dialog, PcbApp};
use pcbcraft_chrome::{controls, library_sources, shell};
use pcbcraft_engine::{CommandError, Project, version_restore::PreparedRestore};
use pcbcraft_storage::versions::{History, MAX_VERSIONS, Version, Versions};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
};

const WIDTH: f32 = 620.;
const LIST_HEIGHT: f32 = 320.;
/// Closes the dialog; also its target in `inspect_editor.dialog`.
pub(super) const CLOSE: &str = "versions:close";
/// Restores the chosen version.
const RESTORE: &str = "versions:restore";

/// Workers that may read repositories at once. Closing the dialog does not stop its workers, and
/// each can hold a thread, a Git process and a project while a disk does not answer; each Git
/// command is stopped after [`pcbcraft_storage::versions::TIME_LIMIT`], which frees its worker.
const MAX_WORKERS: usize = 4;
/// Why a worker is refused while [`MAX_WORKERS`] still run.
const BUSY: &str = "The repository is still being read for earlier requests. Try again when its disk responds.";
/// Why a project without a saved location has no versions.
const SAVE_FIRST: &str = "Save the project first. Its versions come from the Git repository it is saved in.";

/// Counts the running workers of every dialog, open or closed: each holds a clone until it ends.
#[derive(Debug, Default)]
pub(crate) struct Workers(Arc<()>);

impl Workers {
    fn running(&self) -> usize {
        Arc::strong_count(&self.0) - 1
    }
}

/// A result that a worker sends once.
#[derive(Debug)]
struct Pending<T>(Receiver<Result<T, String>>);

impl<T: Send + 'static> Pending<T> {
    /// Run `work` on its own thread and repaint when it is done. Refused while
    /// [`MAX_WORKERS`] earlier ones still run.
    fn start(workers: &Workers, ctx: &egui::Context, work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<Self, String> {
        if workers.running() >= MAX_WORKERS {
            return Err(BUSY.into());
        }
        let slot = Arc::clone(&workers.0);
        let (send, receive) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("project-versions".into())
            .spawn(move || {
                // The dialog may be closed by now; then nobody needs the result.
                let _ = send.send(work());
                drop(slot);
                ctx.request_repaint();
            })
            .map_err(|error| format!("Could not start reading the repository: {error}"))?;
        Ok(Self(receive))
    }

    /// The result when it is there. A worker that stopped without one counts as a failure.
    fn take(&self) -> Option<Result<T, String>> {
        match self.0.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("Reading the repository stopped unexpectedly.".into())),
        }
    }
}

/// A version on its way into the project.
#[derive(Debug)]
struct Restoring {
    /// Its ID in [`Restores`].
    id: u64,
    commit: String,
    prepared: Pending<PreparedRestore>,
}

/// Restores started from Version History or `file.restore_version`, so a live client can tell how
/// the one it started ended. IDs count this window's restores from 1; one runs at a time.
#[derive(Debug, Default)]
pub(crate) struct Restores {
    started: u64,
    /// The ID and commit of the restore that runs.
    running: Option<(u64, String)>,
    last: Option<Outcome>,
}

/// How a restore ended: `done` with the revision it made, or `failed` or `cancelled` with the
/// reason.
#[derive(Debug)]
struct Outcome {
    id: u64,
    commit: String,
    status: &'static str,
    error: Option<String>,
    revision: Option<u64>,
}

impl Restores {
    /// The ID that the next restore takes.
    fn next(&self) -> u64 {
        self.started + 1
    }

    /// Note that restore `id` of `commit` started. One that still ran has lost its dialog, so it
    /// is cancelled.
    fn begin(&mut self, id: u64, commit: &str) {
        if let Some(running) = self.running.as_ref().map(|(running, _)| *running) {
            self.end(running, "cancelled", Some("Another restore replaced it.".into()), None);
        }
        self.started = id;
        self.running = Some((id, commit.to_owned()));
    }

    /// Record how restore `id` ended, if it is the one that runs.
    fn end(&mut self, id: u64, status: &'static str, error: Option<String>, revision: Option<u64>) {
        if let Some((_, commit)) = self.running.take_if(|(running, _)| *running == id) {
            self.last = Some(Outcome { id, commit, status, error, revision });
        }
    }

    /// The running restore and how the last one ended. A `last.id` beyond the ID a client
    /// started means that a later restore replaced its result.
    fn inspect(&self) -> Value {
        json!({
            "operation": self.running.as_ref().map(|(id, commit)| json!({"id": id, "commit": commit})),
            "last": self.last.as_ref().map(|last| json!({
                "id": last.id,
                "commit": last.commit,
                "status": last.status,
                "error": last.error,
                "revision": last.revision,
            })),
        })
    }
}

/// The open Version History dialog.
#[derive(Debug)]
pub(crate) struct Edit {
    /// The saved project whose repository is read.
    path: PathBuf,
    listing: Option<Pending<Versions>>,
    listed: Option<Versions>,
    /// The full ID of the chosen commit.
    selected: Option<String>,
    restoring: Option<Restoring>,
    error: Option<String>,
}

impl Edit {
    /// Start listing the versions of the project saved at `path`.
    fn open(path: PathBuf, workers: &Workers, ctx: &egui::Context) -> Result<Self, String> {
        let source = path.clone();
        let listing = Pending::start(workers, ctx, move || History::open(&source)?.versions(MAX_VERSIONS))?;
        Ok(Self { path, listing: Some(listing), listed: None, selected: None, restoring: None, error: None })
    }

    /// Read `commit` and prepare it as an edit of `current`, as restore `id`. Refused, and nothing
    /// started, while every worker is busy.
    fn restore(&mut self, id: u64, commit: String, current: Arc<Project>, workers: &Workers, ctx: &egui::Context) -> Result<(), String> {
        let (path, wanted) = (self.path.clone(), commit.clone());
        let prepared = Pending::start(workers, ctx, move || {
            let version = History::open(&path)?.read(&wanted)?;
            PreparedRestore::new(current, &version).map_err(|error| error.to_string())
        })?;
        self.error = None;
        self.selected = Some(commit.clone());
        self.restoring = Some(Restoring { id, commit, prepared });
        Ok(())
    }

    fn version(&self, commit: &str) -> Option<&Version> {
        self.listed.as_ref()?.versions.iter().find(|version| version.commit == commit)
    }

    /// What live clients read. `busy` covers both reading the list and a restore.
    fn inspect(&self) -> Value {
        json!({
            "busy": self.listing.is_some() || self.restoring.is_some(),
            "restoring": self.restoring.as_ref().map(|restoring| &restoring.commit),
            "selected": self.selected,
            "error": self.error,
            "truncated": self.listed.as_ref().is_some_and(|listed| listed.truncated),
            "versions": self.listed.as_ref().map(|listed| &listed.versions),
        })
    }
}

/// The date and time of a commit as its author saw them, without seconds and time zone.
fn short_date(date: &str) -> String {
    date.get(..16).unwrap_or(date).replace('T', " ")
}

/// What a version is called: its message and tags, or the start of its ID without a message.
fn title(version: &Version) -> String {
    let name = if version.message.is_empty() { version.commit.get(..10).unwrap_or(&version.commit) } else { &version.message };
    if version.tags.is_empty() { name.to_owned() } else { format!("{name} ({})", version.tags.join(", ")) }
}

impl PcbApp {
    /// Where the open project is saved, if it is.
    fn versions_source(&self) -> Option<PathBuf> {
        self.files.saved_path(&self.session).map(PathBuf::from)
    }

    /// Whether File › Version History has a saved project to look up.
    pub(super) fn can_show_versions(&self) -> bool {
        self.versions_source().is_some()
    }

    /// Open the dialog and start reading the list. Refused without a saved project.
    pub(super) fn show_versions(&mut self, ctx: &egui::Context) -> Result<(), String> {
        let path = self.versions_source().ok_or(SAVE_FIRST)?;
        self.dialog = Dialog::Versions(Box::new(Edit::open(path, &self.version_workers, ctx)?));
        Ok(())
    }

    /// Restore `commit` as the dialog does, and open the dialog while that runs. Its ID is
    /// `version_restore.operation.id` in the editor's inspection until it ends.
    ///
    /// The list and the restore each need a worker, and both are admitted before the new dialog
    /// replaces the open one: a refusal leaves the open dialog, and a restore it runs, as they are.
    pub(super) fn restore_version(&mut self, commit: &str, ctx: &egui::Context) -> Result<(), String> {
        let current = self.session.snapshot().ok_or("No project is open.")?;
        let path = self.versions_source().ok_or(SAVE_FIRST)?;
        if self.version_workers.running() + 2 > MAX_WORKERS {
            return Err(BUSY.into());
        }
        let mut edit = Edit::open(path, &self.version_workers, ctx)?;
        let id = self.version_restores.next();
        edit.restore(id, commit.to_owned(), current, &self.version_workers, ctx)?;
        self.dialog = Dialog::Versions(Box::new(edit));
        self.version_restores.begin(id, commit);
        Ok(())
    }

    /// The running restore and how the last one ended, for live clients.
    pub(super) fn inspect_version_restores(&self) -> Value {
        self.version_restores.inspect()
    }

    /// The dialog's state for live clients, `null` while it is closed.
    pub(super) fn inspect_versions(&self) -> Value {
        if let Dialog::Versions(edit) = &self.dialog { edit.inspect() } else { Value::Null }
    }

    /// Take finished worker results and publish a prepared restore. A hidden window does this
    /// too. The dialog closes after a restore, and when the project is no longer the one it reads.
    /// A restore whose dialog is gone without its result, closed or replaced, is then recorded as
    /// cancelled; its worker's late result is dropped.
    pub(super) fn poll_versions(&mut self, ctx: &egui::Context) {
        self.poll_version_dialog(ctx);
        let open = match &self.dialog {
            Dialog::Versions(edit) => edit.restoring.as_ref().map(|restoring| restoring.id),
            _ => None,
        };
        if let Some(running) = self.version_restores.running.as_ref().map(|(running, _)| *running)
            && open != Some(running)
        {
            let reason = "Version History closed before the version was restored.";
            self.version_restores.end(running, "cancelled", Some(reason.into()), None);
        }
    }

    /// Take the open dialog's worker results, as [`Self::poll_versions`] describes.
    fn poll_version_dialog(&mut self, ctx: &egui::Context) {
        let source = self.versions_source();
        let Dialog::Versions(edit) = &mut self.dialog else { return };
        if source.as_ref() != Some(&edit.path) {
            self.dialog = Dialog::None;
            self.repaint_editors(ctx);
            return;
        }
        let mut changed = false;
        if let Some(result) = edit.listing.as_ref().and_then(Pending::take) {
            edit.listing = None;
            changed = true;
            match result {
                Ok(listed) => edit.listed = Some(listed),
                Err(error) => edit.error = Some(error),
            }
        }
        if let Some(result) = edit.restoring.as_ref().and_then(|restoring| restoring.prepared.take())
            && let Some(Restoring { id, commit, .. }) = edit.restoring.take()
        {
            changed = true;
            let name = edit.version(&commit).map_or_else(
                || commit.get(..10).unwrap_or(&commit).to_owned(),
                |version| format!("{}, {}", title(version), short_date(&version.date)),
            );
            let published = match result {
                Ok(prepared) if !prepared.is_effectful() => Err("The project already has the content of this version.".to_owned()),
                Ok(prepared) => self.session.restore_version(prepared, &commit).map_err(|error| match error {
                    CommandError::StaleRevision { .. } => "The project changed while the version was read. Choose Restore again.".to_owned(),
                    error => error.to_string(),
                }),
                Err(error) => Err(error),
            };
            match published {
                Ok(revision) => {
                    self.version_restores.end(id, "done", None, Some(revision));
                    self.dialog = Dialog::None;
                    self.views.sync(&self.session);
                    self.message = None;
                    self.file_notice = Some(format!("Restored {name}"));
                }
                Err(error) => {
                    self.version_restores.end(id, "failed", Some(error.clone()), None);
                    edit.error = Some(error);
                }
            }
        }
        if changed {
            self.repaint_editors(ctx);
        }
    }

    /// Draw the list and start a restore of the chosen version. Closing the dialog leaves a
    /// worker that still reads to finish on its own, and nothing is restored.
    pub(super) fn versions_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let (mut restore, mut close) = (false, false);
        let idle = edit.restoring.is_none();
        let closing = shell::dialog_width(ctx, "versions_dialog", "Version History", WIDTH, |ui| {
            if edit.listing.is_some() {
                ui.label("Reading the repository…");
            }
            if let Some(listed) = &edit.listed {
                if listed.versions.is_empty() {
                    ui.label("No commit of this repository has changed the project yet.");
                }
                let height = ui.spacing().interact_size.y;
                egui::ScrollArea::vertical().id_salt("versions_list").max_height(LIST_HEIGHT).auto_shrink([false, true]).show_rows(
                    ui,
                    height,
                    listed.versions.len(),
                    |ui, rows| {
                        for version in &listed.versions[rows] {
                            let selected = edit.selected.as_deref() == Some(version.commit.as_str());
                            let about = format!("{}  {}", version.author, short_date(&version.date));
                            let row = library_sources::labeled_row(ui, selected, idle, &title(version), &about);
                            pcbcraft_chrome::automation::publish_enabled(ui, &row, format!("versions:{}", version.commit), idle);
                            if row.clicked() {
                                edit.selected = Some(version.commit.clone());
                                edit.error = None;
                            }
                            restore |= row.double_clicked();
                        }
                    },
                );
                if listed.truncated {
                    ui.label(shell::dim(format!("Only the newest {} versions are listed.", listed.versions.len())));
                }
            }
            if !idle {
                ui.label("Reading the version…");
            }
            if let Some(error) = &edit.error {
                ui.label(shell::error(error.as_str()));
            }
            ui.add_space(6.);
            ui.horizontal(|ui| {
                restore |= controls::named_button(ui, idle && edit.selected.is_some(), "Restore", RESTORE).clicked();
                close = controls::named_button(ui, true, "Close", CLOSE).clicked();
            });
        });
        if closing || close {
            self.repaint_editors(ctx);
            return;
        }
        if restore
            && idle
            && let (Some(commit), Some(current)) = (edit.selected.clone(), self.session.snapshot())
        {
            let id = self.version_restores.next();
            match edit.restore(id, commit.clone(), current, &self.version_workers, ctx) {
                Ok(()) => self.version_restores.begin(id, &commit),
                Err(error) => edit.error = Some(error),
            }
        }
        self.dialog = Dialog::Versions(edit);
    }
}

#[cfg(test)]
mod tests;
