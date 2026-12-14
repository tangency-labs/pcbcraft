//! Version History: the Git commits that changed the open project, and a restore of one of them.
//!
//! Git and the comparison of projects run on a worker. The dialog and live clients see the same
//! state, and a restore is one undoable edit of the open project.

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
/// each can hold a thread, a Git process and a project while a disk does not answer.
const MAX_WORKERS: usize = 4;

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
            return Err("The repository is still being read for earlier requests. Try again when its disk responds.".into());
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
    commit: String,
    prepared: Pending<PreparedRestore>,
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

    /// Read `commit` and prepare it as an edit of `current`.
    fn restore(&mut self, commit: String, current: Arc<Project>, workers: &Workers, ctx: &egui::Context) -> Result<(), String> {
        let (path, id) = (self.path.clone(), commit.clone());
        let prepared = Pending::start(workers, ctx, move || {
            let version = History::open(&path)?.read(&id)?;
            PreparedRestore::new(current, &version).map_err(|error| error.to_string())
        })?;
        self.error = None;
        self.selected = Some(commit.clone());
        self.restoring = Some(Restoring { commit, prepared });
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
        let path = self.versions_source().ok_or("Save the project first. Its versions come from the Git repository it is saved in.")?;
        self.dialog = Dialog::Versions(Box::new(Edit::open(path, &self.version_workers, ctx)?));
        Ok(())
    }

    /// Restore `commit` as the dialog does, and open the dialog while that runs.
    pub(super) fn restore_version(&mut self, commit: &str, ctx: &egui::Context) -> Result<(), String> {
        let current = self.session.snapshot().ok_or("No project is open.")?;
        self.show_versions(ctx)?;
        if let Dialog::Versions(edit) = &mut self.dialog {
            edit.restore(commit.to_owned(), current, &self.version_workers, ctx)?;
        }
        Ok(())
    }

    /// The dialog's state for live clients, `null` while it is closed.
    pub(super) fn inspect_versions(&self) -> Value {
        if let Dialog::Versions(edit) = &self.dialog { edit.inspect() } else { Value::Null }
    }

    /// Take finished worker results and publish a prepared restore. A hidden window does this
    /// too. The dialog closes after a restore, and when the project is no longer the one it reads.
    pub(super) fn poll_versions(&mut self, ctx: &egui::Context) {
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
            && let Some(Restoring { commit, .. }) = edit.restoring.take()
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
                Ok(_) => {
                    self.dialog = Dialog::None;
                    self.views.sync(&self.session);
                    self.message = None;
                    self.file_notice = Some(format!("Restored {name}"));
                }
                Err(error) => edit.error = Some(error),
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
            && let Err(error) = edit.restore(commit, current, &self.version_workers, ctx)
        {
            edit.error = Some(error);
        }
        self.dialog = Dialog::Versions(edit);
    }
}

#[cfg(test)]
mod tests;
