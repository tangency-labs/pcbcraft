//! Version History, in two tabs. **Local History** lists the versions that earlier saves replaced,
//! which PCBcraft keeps on this computer without Git; restoring one writes it as a separate copy
//! and leaves the open project alone. **Git History** lists the Git commits that changed the open
//! project; restoring one is one undoable edit of the open project.
//!
//! Git, the local history store and the comparison of projects run on workers. The dialog and live
//! clients see the same state. Live clients follow each Git restore to its end by its ID in
//! [`Restores`], also after the dialog is gone.

use crate::{Dialog, PcbApp};
use pcbcraft_chrome::{controls, library_sources, properties, shell};
use pcbcraft_engine::{CommandError, Project, version_restore::PreparedRestore};
use pcbcraft_storage::{
    history::{Entry, Store},
    versions::{History, MAX_VERSIONS, Version, Versions},
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
    time::SystemTime,
};
use uuid::Uuid;

const WIDTH: f32 = 620.;
const LIST_HEIGHT: f32 = 320.;
/// Closes the dialog; also its target in `inspect_editor.dialog`.
pub(super) const CLOSE: &str = "versions:close";
/// Restores the chosen Git version into the open project.
const RESTORE: &str = "versions:restore";
/// Writes the chosen local version as a separate copy.
const RESTORE_COPY: &str = "versions:restore_copy";
/// The scope of the tab handles `versions:tab:local` and `versions:tab:git`.
const TABS: &str = "versions:tab";

/// Workers that may read repositories at once. Closing the dialog does not stop its workers, and
/// each can hold a thread, a Git process and a project while a disk does not answer; each Git
/// command is stopped after [`pcbcraft_storage::versions::TIME_LIMIT`], which frees its worker.
const MAX_WORKERS: usize = 4;
/// Why a worker is refused while [`MAX_WORKERS`] still run.
const BUSY: &str = "The repository is still being read for earlier requests. Try again when its disk responds.";
/// Why a project without a saved location has no Git versions.
const SAVE_FIRST: &str = "Save the project first. Its versions come from the Git repository it is saved in.";
/// Why Restore as Copy has nowhere to write without a saved location.
const COPY_NEEDS_FOLDER: &str = "Save the project first: the copy is written beside it. The open project is not changed.";
/// What Git History's Restore does, said before it is pressed.
const GIT_RESTORE_NOTE: &str =
    "Restore replaces the open project's content with this version. Undo brings the current content back; the saved files change only when you save.";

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

/// The tab that Version History shows. Local History comes first: it needs neither Git nor a
/// repository.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Local,
    Git,
}

impl Tab {
    /// The tab's name in `inspect_editor.versions.tab` and in its handle under [`TABS`].
    fn key(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Git => "git",
        }
    }
}

/// How [`Local::copy`] uses the destination it is given.
#[derive(Clone, Copy, Debug)]
enum CopyTo {
    /// The first unused of `destination`, `destination 2` and so on, in the stored format, so
    /// writing the same version twice makes a second copy.
    Numbered,
    /// Exactly `destination`, refused when it exists. `as_folder` writes a portable project folder
    /// even for a version stored as an archive.
    Exact { as_folder: bool },
}

/// The Local History tab: the versions that earlier saves of the project replaced, kept in the
/// per-user history store by project UUID. A restore writes a separate copy and never touches the
/// open project or its files.
#[derive(Debug, Default)]
struct Local {
    listing: Option<Pending<Vec<Entry>>>,
    listed: Option<Vec<Entry>>,
    /// The ID of the chosen version.
    selected: Option<String>,
    /// The version that is being written as a copy, where it was asked to go, and its worker.
    copying: Option<(String, PathBuf, Pending<PathBuf>)>,
    /// Where the last copy of this dialog was written.
    copied: Option<PathBuf>,
    error: Option<String>,
}

impl Local {
    /// Start listing the saved versions of `project`. A store that cannot be found or a refused
    /// worker is the tab's error; it never keeps the dialog or the Git tab from opening.
    fn open(project: Uuid, workers: &Workers, ctx: &egui::Context) -> Self {
        let mut local = Self::default();
        match local_store(project).and_then(|store| Pending::start(workers, ctx, move || store.list())) {
            Ok(listing) => local.listing = Some(listing),
            Err(error) => local.error = Some(error),
        }
        local
    }

    /// Write version `id` of `project` as a new project at `destination`, as `to` says. Refused, and
    /// nothing started, while a copy is written or every worker is busy.
    fn copy(&mut self, project: Uuid, id: String, destination: PathBuf, to: CopyTo, workers: &Workers, ctx: &egui::Context) -> Result<(), String> {
        if self.copying.is_some() {
            return Err("A copy is still being written. Try again when it is done.".into());
        }
        let store = local_store(project)?;
        let (wanted, target) = (id.clone(), destination.clone());
        let pending = Pending::start(workers, ctx, move || {
            let target = if matches!(to, CopyTo::Numbered) { unused(&target)? } else { target };
            if matches!(to, CopyTo::Exact { as_folder: true }) {
                store.export(&wanted, &target)?;
            } else {
                store.restore(&wanted, &target)?;
            }
            Ok(target)
        })?;
        self.error = None;
        self.copied = None;
        self.selected = Some(id.clone());
        self.copying = Some((id, destination, pending));
        Ok(())
    }

    fn entry(&self, id: &str) -> Option<&Entry> {
        self.listed.as_ref()?.iter().find(|entry| entry.id == id)
    }

    /// Where Restore as Copy writes the chosen version, if one is chosen and the project is saved.
    fn destination(&self, saved: Option<&Path>) -> Option<PathBuf> {
        copy_destination(saved?, self.entry(self.selected.as_deref()?)?)
    }

    /// What live clients read. Each version carries the `copy_to` that Restore as Copy would use.
    fn inspect(&self, saved: Option<&Path>) -> Value {
        let versions = self.listed.as_ref().map(|listed| {
            let entry = |entry: &Entry| {
                let copy_to = saved.and_then(|saved| copy_destination(saved, entry));
                json!({"id": entry.id, "saved_until": entry.saved_until, "format": entry.format, "copy_to": copy_to})
            };
            listed.iter().map(entry).collect::<Vec<_>>()
        });
        let copying = self.copying.as_ref().map(|(id, destination, _)| json!({"id": id, "destination": destination}));
        json!({
            "busy": self.listing.is_some() || self.copying.is_some(),
            "selected": self.selected,
            "copying": copying,
            "copied": self.copied,
            "error": self.error,
            "versions": versions,
        })
    }
}

/// The history store of `project`, as the desktop's Save records it.
#[cfg(not(test))]
fn local_store(project: Uuid) -> Result<Store, String> {
    Store::configured(&project.to_string())
}

#[cfg(test)]
thread_local! {
    /// The private history folder that a test's app reads instead of the user's.
    static LOCAL_ROOT: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// The history store of `project` in the test's private folder; none without one.
#[cfg(test)]
fn local_store(project: Uuid) -> Result<Store, String> {
    let root = LOCAL_ROOT.with_borrow(Clone::clone).ok_or("No local history directory is available.")?;
    Store::new(&root, &project.to_string(), pcbcraft_storage::history::Retention::new(20, 30).ok_or("Invalid retention.")?)
}

/// Where Restore as Copy writes `entry` by default: beside the saved project at `saved`, named
/// after it and the start of the version's ID, as a folder or a `.pc` archive like the stored
/// version. `None` when `saved` has no folder or name.
fn copy_destination(saved: &Path, entry: &Entry) -> Option<PathBuf> {
    let parent = saved.parent()?;
    let archive = saved.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("pc"));
    let name = if archive { saved.file_stem()? } else { saved.file_name()? }.to_string_lossy();
    let name = format!("{name} (earlier version {})", short_id(entry));
    Some(parent.join(if entry.format == "archive" { format!("{name}.pc") } else { name }))
}

/// The first of `path`, `path 2` up to `path 99` that does not exist, the number going before a
/// `.pc` extension. Refused when all are taken or the folder cannot be read.
fn unused(path: &Path) -> Result<PathBuf, String> {
    let parent = path.parent().ok_or("The copy has no folder.")?;
    let name = path.file_name().and_then(|name| name.to_str()).ok_or("The copy has no name.")?;
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if extension.eq_ignore_ascii_case("pc") => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };
    for number in 1..100 {
        let candidate = if number == 1 { path.to_path_buf() } else { parent.join(format!("{stem} {number}{extension}")) };
        if !candidate.try_exists().map_err(|error| format!("Could not check {}: {error}", candidate.display()))? {
            return Ok(candidate);
        }
    }
    Err("There are too many copies of this version beside the project already.".into())
}

/// How long ago `then` was, both in Unix milliseconds, as the recovery offer says it.
fn age(then: u64, now: u64) -> String {
    match now.saturating_sub(then) / 1000 {
        0..60 => "less than a minute ago".to_owned(),
        seconds @ 60..3600 => format!("{} min ago", seconds / 60),
        seconds @ 3600..86_400 => format!("{} h ago", seconds / 3600),
        seconds => format!("{} d ago", seconds / 86_400),
    }
}

/// What a local version is called: the start of its ID, which its copy's name repeats, and when
/// a later save replaced it, so saves made close together stay distinguishable.
fn local_title(entry: &Entry, now: u64) -> String {
    format!("Version {}, replaced {}", short_id(entry), age(entry.saved_until, now))
}

/// The first eight characters of a local version's ID, or the whole ID when it is shorter.
fn short_id(entry: &Entry) -> &str {
    entry.id.get(..8).unwrap_or(&entry.id)
}

/// How a local version is stored, as its copy will be.
fn local_format(entry: &Entry) -> &'static str {
    if entry.format == "archive" { "Archive (.pc)" } else { "Folder" }
}

/// The open Version History dialog.
#[derive(Debug)]
pub(crate) struct Edit {
    tab: Tab,
    /// The project whose versions are listed.
    project: Uuid,
    /// Where the project is saved, whose repository is read. Without it the Git tab explains
    /// that the project must be saved first, and Local History still lists its versions.
    path: Option<PathBuf>,
    listing: Option<Pending<Versions>>,
    listed: Option<Versions>,
    /// The full ID of the chosen commit.
    selected: Option<String>,
    restoring: Option<Restoring>,
    error: Option<String>,
    local: Local,
}

impl Edit {
    /// Start listing the Git versions of the project saved at `path`, if it is saved, and the
    /// local versions of `project`. Refused only when the Git list cannot start.
    fn open(project: Uuid, path: Option<PathBuf>, workers: &Workers, ctx: &egui::Context) -> Result<Self, String> {
        let (listing, error) = match &path {
            Some(path) => {
                let source = path.clone();
                (Some(Pending::start(workers, ctx, move || History::open(&source)?.versions(MAX_VERSIONS))?), None)
            }
            None => (None, Some(SAVE_FIRST.to_owned())),
        };
        let local = Local::open(project, workers, ctx);
        Ok(Self { tab: Tab::Local, project, path, listing, listed: None, selected: None, restoring: None, error, local })
    }

    /// Read `commit` and prepare it as an edit of `current`, as restore `id`. Refused, and nothing
    /// started, for a project that is not saved or while every worker is busy.
    fn restore(&mut self, id: u64, commit: String, current: Arc<Project>, workers: &Workers, ctx: &egui::Context) -> Result<(), String> {
        let (path, wanted) = (self.path.clone().ok_or(SAVE_FIRST)?, commit.clone());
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

    /// What live clients read. `busy` covers both reading the Git list and a restore; `local`
    /// has the Local History tab's own state.
    fn inspect(&self) -> Value {
        json!({
            "tab": self.tab.key(),
            "local": self.local.inspect(self.path.as_deref()),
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

    /// Whether File › Version History has a project to look up. An unsaved project still has
    /// its Local History; its Git tab explains that it must be saved first.
    pub(super) fn can_show_versions(&self) -> bool {
        self.session.project().is_some()
    }

    /// The open project's ID, which keys its Local History.
    fn versions_project(&self) -> Result<Uuid, String> {
        Ok(self.session.project().ok_or("No project is open.")?.id())
    }

    /// Open the dialog on its Local History tab and start reading both lists. Refused without an
    /// open project, or when the Git list of a saved project cannot start.
    pub(super) fn show_versions(&mut self, ctx: &egui::Context) -> Result<(), String> {
        let project = self.versions_project()?;
        self.dialog = Dialog::Versions(Box::new(Edit::open(project, self.versions_source(), &self.version_workers, ctx)?));
        Ok(())
    }

    /// Write local version `id` as a new project at `destination`, as Restore as Copy does, or as a
    /// portable project folder with `as_folder`; the open project and its files stay as they are.
    /// Version History opens on its Local History tab, or switches to it, and shows the copy's
    /// progress, result or error. Refused while a copy is written or every worker is busy.
    pub(super) fn restore_local_version(&mut self, id: &str, destination: PathBuf, as_folder: bool, ctx: &egui::Context) -> Result<(), String> {
        let project = self.versions_project()?;
        if !matches!(&self.dialog, Dialog::Versions(edit) if edit.project == project) {
            self.show_versions(ctx)?;
        }
        let Dialog::Versions(edit) = &mut self.dialog else { return Err("Version History did not open.".into()) };
        edit.tab = Tab::Local;
        edit.local.copy(project, id.to_owned(), destination, CopyTo::Exact { as_folder }, &self.version_workers, ctx)
    }

    /// Restore `commit` as the dialog does, and open the dialog while that runs. Its ID is
    /// `version_restore.operation.id` in the editor's inspection until it ends.
    ///
    /// The two lists and the restore each need a worker, and all are admitted before the new
    /// dialog replaces the open one: a refusal leaves the open dialog, and a restore it runs, as
    /// they are. The dialog shows its Git History tab.
    pub(super) fn restore_version(&mut self, commit: &str, ctx: &egui::Context) -> Result<(), String> {
        let current = self.session.snapshot().ok_or("No project is open.")?;
        let path = self.versions_source().ok_or(SAVE_FIRST)?;
        if self.version_workers.running() + 3 > MAX_WORKERS {
            return Err(BUSY.into());
        }
        let mut edit = Edit::open(current.id(), Some(path), &self.version_workers, ctx)?;
        edit.tab = Tab::Git;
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
    /// too. The dialog closes after a Git restore, and when the project, or where it is saved, is
    /// no longer the one it reads. A local copy keeps the dialog open and reports where it went.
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
        let project = self.session.project().map(|project| project.id());
        let Dialog::Versions(edit) = &mut self.dialog else { return };
        if source != edit.path || project != Some(edit.project) {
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
        if let Some(result) = edit.local.listing.as_ref().and_then(Pending::take) {
            edit.local.listing = None;
            changed = true;
            match result {
                Ok(listed) => edit.local.listed = Some(listed),
                Err(error) => edit.local.error = Some(error),
            }
        }
        if let Some(result) = edit.local.copying.as_ref().and_then(|(_, _, pending)| pending.take()) {
            edit.local.copying = None;
            changed = true;
            match result {
                Ok(path) => {
                    self.file_notice = Some(format!("Restored a copy at {}. The open project is unchanged.", path.display()));
                    edit.local.copied = Some(path);
                }
                Err(error) => edit.local.error = Some(error),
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

    /// Draw the tabs and the chosen tab's list, and start a restore of the chosen version: in
    /// Git History an undoable edit of the open project, in Local History a separate copy whose
    /// destination is shown before Restore as Copy is pressed. Closing the dialog leaves a worker
    /// that still runs to finish on its own: nothing is restored into the project, but a copy
    /// already started is still written.
    pub(super) fn versions_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let (mut restore, mut copy, mut close) = (false, false, false);
        let idle = edit.restoring.is_none();
        let now = pcbcraft_storage::history::unix_millis(SystemTime::now());
        let closing = shell::dialog_width(ctx, "versions_dialog", "Version History", WIDTH, |ui| {
            properties::named_tabs(ui, &mut edit.tab, &[(Tab::Local, "local", "Local History"), (Tab::Git, "git", "Git History")], TABS);
            match edit.tab {
                Tab::Local => local_tab(ui, &mut edit.local, edit.path.as_deref(), now),
                Tab::Git => restore |= git_tab(ui, &mut edit, idle),
            }
            ui.add_space(6.);
            ui.horizontal(|ui| {
                match edit.tab {
                    Tab::Local => {
                        let enabled = edit.local.copying.is_none() && edit.local.destination(edit.path.as_deref()).is_some();
                        copy = controls::named_button(ui, enabled, "Restore as Copy", RESTORE_COPY).clicked();
                    }
                    Tab::Git => restore |= controls::named_button(ui, idle && edit.selected.is_some(), "Restore", RESTORE).clicked(),
                }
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
        if copy
            && let (Some(id), Some(destination)) = (edit.local.selected.clone(), edit.local.destination(edit.path.as_deref()))
            && let Err(error) = edit.local.copy(edit.project, id, destination, CopyTo::Numbered, &self.version_workers, ctx)
        {
            edit.local.error = Some(error);
        }
        self.dialog = Dialog::Versions(edit);
    }
}

/// Draw the Local History list and say, before Restore as Copy is pressed, where the copy of the
/// chosen version goes: beside the project saved at `saved`, or nowhere until it is saved.
fn local_tab(ui: &mut egui::Ui, local: &mut Local, saved: Option<&Path>, now: u64) {
    ui.label(shell::dim("Each save keeps the version it replaces on this computer, with or without Git."));
    if local.listing.is_some() {
        ui.label("Reading saved versions…");
    }
    let idle = local.copying.is_none();
    let mut clicked = None;
    if let Some(listed) = &local.listed {
        if listed.is_empty() {
            ui.label("No earlier saves are kept yet. From now on, each save keeps the version it replaces.");
        }
        let height = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical().id_salt("versions_local_list").max_height(LIST_HEIGHT).auto_shrink([false, true]).show_rows(
            ui,
            height,
            listed.len(),
            |ui, rows| {
                for entry in listed.get(rows).unwrap_or_default() {
                    let selected = local.selected.as_deref() == Some(entry.id.as_str());
                    let row = library_sources::labeled_row(ui, selected, idle, &local_title(entry, now), local_format(entry));
                    pcbcraft_chrome::automation::publish_enabled(ui, &row, format!("versions:local:{}", entry.id), idle);
                    if row.clicked() {
                        clicked = Some(entry.id.clone());
                    }
                }
            },
        );
    }
    if let Some(id) = clicked {
        local.selected = Some(id);
        local.error = None;
    }
    if local.selected.is_some() {
        match local.destination(saved) {
            Some(path) => {
                ui.label(format!("Restore as Copy writes this version as a separate project at {}. The open project is not changed.", path.display()))
            }
            None => ui.label(COPY_NEEDS_FOLDER),
        };
    } else if local.listed.as_ref().is_some_and(|listed| !listed.is_empty()) {
        ui.label(shell::dim("Choose a version. Restore as Copy writes it as a separate project beside this one."));
    }
    if let Some((_, path, _)) = &local.copying {
        ui.label(format!("Writing the copy at {}…", path.display()));
    }
    if let Some(path) = &local.copied {
        ui.label(format!("Restored a copy at {}. Open it from File › Open.", path.display()));
    }
    if let Some(error) = &local.error {
        ui.label(shell::error(error.as_str()));
    }
}

/// Draw the Git History list. Returns whether a double click asks to restore the chosen commit.
fn git_tab(ui: &mut egui::Ui, edit: &mut Edit, idle: bool) -> bool {
    let mut restore = false;
    if edit.listing.is_some() {
        ui.label("Reading the repository…");
    }
    let mut clicked = None;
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
                for version in listed.versions.get(rows).unwrap_or_default() {
                    let selected = edit.selected.as_deref() == Some(version.commit.as_str());
                    let about = format!("{}  {}", version.author, short_date(&version.date));
                    let row = library_sources::labeled_row(ui, selected, idle, &title(version), &about);
                    pcbcraft_chrome::automation::publish_enabled(ui, &row, format!("versions:{}", version.commit), idle);
                    if row.clicked() {
                        clicked = Some(version.commit.clone());
                    }
                    restore |= row.double_clicked();
                }
            },
        );
        if listed.truncated {
            ui.label(shell::dim(format!("Only the newest {} versions are listed.", listed.versions.len())));
        }
    }
    if let Some(commit) = clicked {
        edit.selected = Some(commit);
        edit.error = None;
    }
    if edit.selected.is_some() {
        ui.label(GIT_RESTORE_NOTE);
    }
    if !idle {
        ui.label("Reading the version…");
    }
    if let Some(error) = &edit.error {
        ui.label(shell::error(error.as_str()));
    }
    restore
}

#[cfg(test)]
mod tests;
