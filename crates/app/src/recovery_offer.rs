//! Startup offer to recover unsaved work. Only a worker lists, replays or removes recovery
//! entries: recovery files on the desktop, browser storage in the browser.

use std::sync::mpsc::{self, Receiver, TryRecvError};
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

use pcbcraft_chrome::{controls, shell};
use pcbcraft_engine::PreparedOpen;
#[cfg(target_arch = "wasm32")]
use pcbcraft_engine::recovery_journal::Stop;
#[cfg(not(target_arch = "wasm32"))]
use pcbcraft_storage::recovery::{
    Stop,
    offer::{self, Claim, Entry},
};

#[cfg(target_arch = "wasm32")]
use crate::browser_recovery::{Claim, Entry};
use crate::{Dialog, PcbApp};

/// Desktop entries are files in the recovery folder.
#[cfg(not(target_arch = "wasm32"))]
mod backend {
    pub(super) use super::offer::{DISCARD, LIST, RECOVER, discard, list, recover};

    pub(super) type Store = std::path::PathBuf;
    pub(super) type StoreRef = std::path::Path;
    pub(super) const UNAVAILABLE: &str = "No recovery folder is configured.";

    pub(super) fn discard_claim(claim: super::Claim) -> Result<(), String> {
        claim.discard()
    }

    pub(super) fn now_unix_seconds() -> Option<u64> {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok().map(|now| now.as_secs())
    }
}

/// Browser entries are in the tab's local storage; other tabs' Web Locks say which are in use.
#[cfg(target_arch = "wasm32")]
mod backend {
    use crate::browser_recovery::{self as browser, Claim, Entry, Recovered, Shared, web};

    pub(super) use browser::UNAVAILABLE;

    pub(super) const LIST: &str = "project.recovery_list";
    pub(super) const RECOVER: &str = "project.recover";
    pub(super) const DISCARD: &str = "project.recovery_discard";

    pub(super) type Store = Shared;
    pub(super) type StoreRef = Shared;

    /// Retention removes only the entries whose locks the worker took ([`super::Hold::Retention`]).
    pub(super) fn list(store: &Shared, project_id: Option<&str>) -> Result<Vec<Entry>, String> {
        browser::list(store, project_id, &web::held, &web::pruning)
    }

    pub(super) fn recover(store: &Shared, id: &str) -> Result<(Claim, Recovered), String> {
        browser::recover(store, id, &web::held)
    }

    pub(super) fn discard(store: &Shared, id: &str) -> Result<(), String> {
        browser::discard(store, id, &web::held)
    }

    pub(super) fn now_unix_seconds() -> Option<u64> {
        // Whole seconds since 1970 fit a `u64`; a clock before 1970 reads as 0.
        Some((js_sys::Date::now() / 1000.0).max(0.0) as u64)
    }
}

type Reply<T> = Receiver<Result<T, String>>;

/// The locks the browser takes before an operation runs. The desktop operation takes its own
/// locks, so there this says nothing.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
enum Hold {
    /// Only the desktop's post-save cleanup runs with nothing to take.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    Nothing,
    /// The lock of the entry the operation decides on.
    Entry(String),
    /// The locks of the entries retention removes before listing.
    Retention(backend::Store),
}

#[derive(Debug)]
enum Job {
    List(Reply<Vec<Entry>>),
    Recover { reply: Reply<Opening>, revision: u64, cancelled: bool },
    Discard(Reply<()>),
}

/// The UI receives only the claim, prepared snapshot and the partial-replay flag.
#[derive(Debug)]
struct Opening {
    claim: Claim,
    project_id: uuid::Uuid,
    prepared: PreparedOpen,
    partial: bool,
}

/// Replay and drop the encoded document buffers on the worker, not during adoption.
fn prepare_open(store: &backend::StoreRef, id: &str) -> Result<Opening, String> {
    let (claim, recovered) = backend::recover(store, id)?;
    Ok(Opening {
        claim,
        project_id: recovered.project.id(),
        prepared: PreparedOpen::for_empty_session(recovered.project),
        partial: !matches!(recovered.stop, None | Some(Stop::OtherSnapshot)),
    })
}

/// Progress of the one-time startup recovery offer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum AutoOffer {
    #[default]
    Done,
    /// The initial startup scan is running; promote to `Ready` if it yields entries or an error.
    Scanning,
    /// The initial startup scan found something to show, waiting for an unblocked empty Home.
    Ready,
}

/// At most one offer operation and one post-save cleanup are in flight. The source claim is
/// tied to a particular editor opening; an unrelated save never removes it.
#[derive(Debug, Default)]
pub(super) struct Startup {
    dir: Option<backend::Store>,
    job: Option<Job>,
    cleanup: Option<Reply<()>>,
    entries: Vec<Entry>,
    page: usize,
    confirm: Option<String>,
    error: Option<String>,
    auto_offer: AutoOffer,
    source: Option<(u64, uuid::Uuid, Claim)>,
    /// Removing the browser source failed once; later attempts stay quiet.
    #[cfg(target_arch = "wasm32")]
    source_failed: bool,
}

impl Startup {
    /// Start the initial scan without delaying Home or touching the project's normal file jobs.
    pub(super) fn start(dir: Option<backend::Store>, ctx: &egui::Context) -> Self {
        let mut startup = Self { dir, ..Self::default() };
        if startup.dir.is_some() {
            startup.auto_offer = AutoOffer::Scanning;
            startup.refresh(ctx);
            if startup.job.is_none() {
                startup.auto_offer = if startup.error.is_some() { AutoOffer::Ready } else { AutoOffer::Done };
            }
        }
        startup
    }

    /// Dispatch the shared recovery IDs. List takes an optional project UUID; recover and
    /// discard take an entry ID. No live command catalog calls here.
    fn dispatch(&mut self, ctx: &egui::Context, command: &str, argument: Option<&str>, revision: u64) -> Result<(), String> {
        if self.job.is_some() {
            return Err("A recovery operation is already running.".into());
        }
        let dir = self.dir.clone().ok_or(backend::UNAVAILABLE)?;
        let id = || argument.filter(|id| !id.is_empty()).map(str::to_owned).ok_or("Missing recovery id.");
        let job = match command {
            backend::LIST => {
                let project_id = argument.map(str::to_owned);
                Job::List(worker(ctx, Hold::Retention(dir.clone()), move || backend::list(&dir, project_id.as_deref()))?)
            }
            backend::RECOVER => {
                let id = id()?;
                Job::Recover { reply: worker(ctx, Hold::Entry(id.clone()), move || prepare_open(&dir, &id))?, revision, cancelled: false }
            }
            backend::DISCARD => {
                let id = id()?;
                if self.confirm.as_deref() != Some(id.as_str()) {
                    return Err("Confirm this recovery entry before discarding it.".into());
                }
                self.confirm = None;
                Job::Discard(worker(ctx, Hold::Entry(id.clone()), move || backend::discard(&dir, &id))?)
            }
            _ => return Err(format!("Unknown recovery command `{command}`.")),
        };
        self.job = Some(job);
        Ok(())
    }

    /// Refresh metadata after a decision without clearing the decision's failure notice.
    fn refresh(&mut self, ctx: &egui::Context) {
        if let Err(error) = self.dispatch(ctx, backend::LIST, None, 0) {
            self.report_list_failure(error);
        }
    }

    fn report_list_failure(&mut self, error: String) {
        // Keep a pending decision error. An explicit Refresh clears it before retrying.
        self.error.get_or_insert(error);
    }

    /// Release an abandoned opening without deleting its source. A successful save of the
    /// current recovered state is the only automatic trigger for deletion on the desktop.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn saved(&mut self, session: &pcbcraft_engine::Session, ctx: &egui::Context) {
        self.keep_only_current(session);
        if let Some((_, _, claim)) = self.source.take() {
            match worker(ctx, Hold::Nothing, move || backend::discard_claim(claim)) {
                Ok(reply) => self.cleanup = Some(reply),
                Err(error) => log::warn!("Could not start removing the saved recovery entry: {error}"),
            }
        }
    }

    /// Drop a claim after its session was replaced, preserving the old recovery files.
    fn keep_only_current(&mut self, session: &pcbcraft_engine::Session) {
        if let Some((root, id, _)) = &self.source
            && (session.history_root_revision() != *root || !session.project().is_some_and(|project| project.id() == *id))
        {
            self.source = None;
        }
    }

    /// Whether the recovery dialog is currently showing its discard confirmation step.
    pub(crate) fn confirming_discard(&self) -> bool {
        self.confirm.is_some()
    }

    /// In the browser, the source of recovered work is removed as soon as this tab's own entry
    /// holds the recovered project, so a later start offers the work once, not twice. Saving
    /// in the browser is a download, which never removes it otherwise. A failed removal keeps
    /// the claim, and with it the entry's lock, and is tried again on the next frame.
    #[cfg(target_arch = "wasm32")]
    pub(super) fn kept_elsewhere(&mut self, stored: Option<(uuid::Uuid, u64)>) {
        let Some((root, id, claim)) = &self.source else { return };
        if stored != Some((*id, *root)) {
            return;
        }
        match claim.remove() {
            Ok(()) => self.source = None,
            Err(error) if !self.source_failed => {
                log::warn!("Could not remove the recovered entry, trying again: {error}");
                self.source_failed = true;
            }
            Err(_) => {}
        }
    }

    /// Quit gives an already-started cleanup a brief opportunity to finish, but cannot be
    /// held open by a slow filesystem. A future startup may still offer that entry.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn finish_cleanup(&mut self) {
        if let Some(cleanup) = self.cleanup.take() {
            match cleanup.recv_timeout(Duration::from_millis(100)) {
                Ok(Ok(())) => {}
                Ok(Err(error)) => log::warn!("Could not remove the saved recovery entry: {error}"),
                Err(error) => log::warn!("Could not confirm recovery entry cleanup: {error}"),
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn set_test_dir(&mut self, dir: backend::Store) {
        self.dir = Some(dir);
    }

    #[cfg(test)]
    pub(crate) fn busy(&self) -> bool {
        self.job.is_some()
    }

    #[cfg(test)]
    pub(crate) fn wait_for_job(&mut self) {
        fn ready<T>(reply: Reply<T>) -> Reply<T> {
            let result = reply.recv_timeout(Duration::from_secs(2)).expect("recovery worker timed out");
            let (send, ready) = mpsc::channel();
            assert!(send.send(result).is_ok());
            ready
        }
        self.job = self.job.take().map(|job| match job {
            Job::List(reply) => Job::List(ready(reply)),
            Job::Recover { reply, revision, cancelled } => Job::Recover { reply: ready(reply), revision, cancelled },
            Job::Discard(reply) => Job::Discard(ready(reply)),
        });
    }
}

/// Run only a single supplied operation and wake the UI on completion. If the editor closes,
/// dropping the receiver also drops a successful but unadopted claim, preserving the entry.
/// The desktop operation takes its own entry lock; `_hold` matters only in the browser.
#[cfg(not(target_arch = "wasm32"))]
fn worker<T: Send + 'static>(
    ctx: &egui::Context,
    _hold: Hold,
    operation: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<Reply<T>, String> {
    let (send, reply) = mpsc::channel();
    let wake = ctx.clone();
    std::thread::Builder::new()
        .name("pcbcraft-recovery-offer".into())
        .spawn(move || {
            let _ = send.send(operation());
            wake.request_repaint();
        })
        .map_err(|error| format!("Could not start recovery: {error}"))?;
    Ok(reply)
}

/// The browser runs the operation on the page's own thread once it has taken the Web Locks
/// `hold` names and read which entries other tabs hold. Locks taken for retention are given up
/// when the operation ends; a claimed entry's lock goes with its [`Claim`].
#[cfg(target_arch = "wasm32")]
fn worker<T: 'static>(ctx: &egui::Context, hold: Hold, operation: impl FnOnce() -> Result<T, String> + 'static) -> Result<Reply<T>, String> {
    use crate::browser_recovery::web;

    let (send, reply) = mpsc::channel();
    let wake = ctx.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let prepared = match &hold {
            Hold::Nothing => web::prepare(None).await,
            Hold::Entry(id) => web::prepare(Some(id.as_str())).await,
            Hold::Retention(store) => web::prepare_retention(store).await,
        };
        let result = prepared.and_then(|()| operation());
        web::end_retention();
        let _ = send.send(result);
        wake.request_repaint();
    });
    Ok(reply)
}

/// Report worker disappearance instead of waiting indefinitely for a result.
fn poll<T>(reply: &Reply<T>) -> Option<Result<T, String>> {
    match reply.try_recv() {
        Ok(result) => Some(result),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => Some(Err("The recovery operation stopped unexpectedly.".into())),
    }
}

impl PcbApp {
    /// Consume startup I/O only after ordinary file jobs; a stale recovery read never replaces
    /// a project opened while it was running. Save and Close do not wait for a scan.
    pub(super) fn poll_startup_recovery(&mut self, ctx: &egui::Context) {
        self.recovery.keep_only_current(&self.session);
        if self.session.project().is_some() {
            self.recovery.auto_offer = AutoOffer::Done;
        }
        if let Some(result) = self.recovery.cleanup.as_ref().and_then(poll) {
            self.recovery.cleanup = None;
            if let Err(error) = result {
                self.message = Some(format!("Project saved, but the recovery entry could not be removed: {error}"));
            }
        }
        if let Some(job) = self.recovery.job.take() {
            match job {
                Job::List(reply) => match poll(&reply) {
                    None => self.recovery.job = Some(Job::List(reply)),
                    Some(result) => {
                        match result {
                            Ok(entries) => {
                                self.recovery.entries = entries;
                                self.recovery.page = 0;
                            }
                            Err(error) => self.recovery.report_list_failure(error),
                        }
                        if self.recovery.auto_offer == AutoOffer::Scanning {
                            self.recovery.auto_offer =
                                if !self.recovery.entries.is_empty() || self.recovery.error.is_some() { AutoOffer::Ready } else { AutoOffer::Done };
                        }
                    }
                },
                Job::Recover { reply, revision, cancelled } => match poll(&reply) {
                    None => self.recovery.job = Some(Job::Recover { reply, revision, cancelled }),
                    Some(result) if cancelled => {
                        // Release any claimed entry lock before rescanning the reopened dialog.
                        drop(result);
                        if matches!(self.dialog, Dialog::Recovery) && self.recovery.dir.is_some() {
                            self.recovery.refresh(ctx);
                        }
                    }
                    Some(Ok(opening)) if self.can_adopt_recovery(revision) => self.adopt_recovery(opening),
                    Some(Ok(_)) => self.recovery.error = Some("The editor changed before recovery finished. The entry was kept.".into()),
                    Some(Err(error)) => self.recovery.error = Some(format!("Could not recover this entry: {error}")),
                },
                Job::Discard(reply) => match poll(&reply) {
                    None => self.recovery.job = Some(Job::Discard(reply)),
                    Some(result) => {
                        if let Err(error) = result {
                            self.recovery.error = Some(format!("Could not discard the entire entry: {error}"));
                        }
                        self.recovery.refresh(ctx);
                    }
                },
            }
        }
        if self.recovery.auto_offer == AutoOffer::Ready
            && self.home
            && self.session.project().is_none()
            && !self.close_allowed
            && !self.files.busy()
            && self.waiting.is_none()
            && matches!(self.dialog, Dialog::None)
        {
            self.recovery.auto_offer = AutoOffer::Done;
            self.dialog = Dialog::Recovery;
        }
    }

    /// Reopen the startup offer from Home without replacing any current project.
    pub(super) fn open_recovery_offer(&mut self, ctx: &egui::Context) {
        if self.session.project().is_none() && !self.files.busy() && !self.close_allowed {
            self.recovery.auto_offer = AutoOffer::Done;
            self.recovery.error = None;
            self.recovery.confirm = None;
            if self.recovery.dir.is_none() {
                self.recovery.error = Some(backend::UNAVAILABLE.into());
            } else if self.recovery.job.is_none() {
                self.recovery.refresh(ctx);
            }
            self.dialog = Dialog::Recovery;
        }
    }

    /// Adopt only in the startup session that requested recovery, never over an open project
    /// or while a user-requested file or close operation is pending.
    fn can_adopt_recovery(&self, revision: u64) -> bool {
        self.session.revision() == revision
            && self.session.project().is_none()
            && self.home
            && !self.close_allowed
            && !self.files.busy()
            && self.waiting.is_none()
            && matches!(self.dialog, Dialog::Recovery)
    }

    /// Start an unsaved history root with no original destination. Ordinary Save will ask for
    /// a location; the project remains marked dirty until a save actually succeeds.
    fn adopt_recovery(&mut self, opening: Opening) {
        if !self.files.adopt_recovery(&mut self.session, opening.prepared) {
            return;
        }
        self.recovery.source = Some((self.session.history_root_revision(), opening.project_id, opening.claim));
        #[cfg(target_arch = "wasm32")]
        {
            self.recovery.source_failed = false;
        }
        self.views.bind_opened_project(&self.session);
        for view in self.views.all_mut() {
            view.fit_opened_project();
        }
        self.home = false;
        self.dialog = Dialog::None;
        self.message = None;
        self.file_notice = Some(if opening.partial {
            "Recovered the last readable state · Some later changes could not be recovered".into()
        } else {
            "Recovered project · Not saved".into()
        });
    }

    /// Show the startup decision. Discard requires separate confirmation, and dismissing the
    /// offer never discards an entry or writes a project.
    pub(super) fn recovery_dialog(&mut self, ctx: &egui::Context) {
        enum Choice {
            Keep,
            Recover(String),
            Confirm(String),
            Discard,
            Back,
            Refresh,
            Page(usize),
        }
        let mut choice = None;
        let busy = self.recovery.job.is_some();
        let dismissed = shell::dialog(ctx, "startup_recovery", "Recover unsaved work", |ui| {
            if let Some(id) = &self.recovery.confirm {
                ui.label(format!("Permanently discard recovery entry {id}? Saved projects won't change."));
                if controls::named_button(ui, true, "Discard recovery", "startup_recovery:confirm_discard").clicked() {
                    choice = Some(Choice::Discard);
                }
                if controls::named_button(ui, true, "Back", "startup_recovery:confirm_back").clicked() {
                    choice = Some(Choice::Back);
                }
                return;
            }
            ui.label("Recover opens an unsaved copy. It does not overwrite the original project.");
            if let Some(error) = &self.recovery.error {
                ui.label(shell::error(error.as_str()));
            }
            if busy {
                ui.label(if crate::IN_BROWSER { "Reading browser storage…" } else { "Reading recovery folder…" });
            } else {
                if self.recovery.entries.is_empty() {
                    ui.label("No available recovery entries.");
                }
                let pages = self.recovery.entries.len().div_ceil(PAGE_SIZE);
                let page = self.recovery.page;
                if pages > 1 {
                    ui.horizontal(|ui| {
                        if controls::named_button(ui, page > 0, "Previous page", "startup_recovery:previous").clicked() && page > 0 {
                            choice = Some(Choice::Page(page - 1));
                        }
                        ui.label(format!("Page {} of {pages}", page + 1));
                        if controls::named_button(ui, page + 1 < pages, "Next page", "startup_recovery:next").clicked() && page + 1 < pages {
                            choice = Some(Choice::Page(page + 1));
                        }
                    });
                }
                paint_page(ui, &self.recovery.entries, page, |ui, entry| {
                    ui.label(entry_label(entry));
                    ui.horizontal(|ui| {
                        if controls::named_button(ui, true, "Recover", format!("startup_recovery:entry:{}:recover", entry.id)).clicked() {
                            choice = Some(Choice::Recover(entry.id.clone()));
                        }
                        if controls::named_button(ui, true, "Discard…", format!("startup_recovery:entry:{}:discard", entry.id)).clicked() {
                            choice = Some(Choice::Confirm(entry.id.clone()));
                        }
                    });
                });
                if controls::named_button(ui, true, "Refresh", "startup_recovery:refresh").clicked() {
                    choice = Some(Choice::Refresh);
                }
            }
            if controls::named_button(ui, true, "Keep for later", "startup_recovery:keep").clicked() {
                choice = Some(Choice::Keep);
            }
        });
        if dismissed || matches!(choice, Some(Choice::Keep)) {
            self.recovery.confirm = None;
            // An explicit discard already in progress is still reported; a pending replay
            // may finish in its worker but can no longer be adopted.
            if let Some(Job::Recover { cancelled, .. }) = &mut self.recovery.job {
                *cancelled = true;
            }
            return;
        }
        self.dialog = Dialog::Recovery;
        match choice {
            Some(Choice::Recover(id)) => self.dispatch_recovery(ctx, backend::RECOVER, &id),
            Some(Choice::Discard) => {
                if let Some(id) = self.recovery.confirm.clone() {
                    self.dispatch_recovery(ctx, backend::DISCARD, &id);
                }
            }
            Some(Choice::Confirm(id)) => self.recovery.confirm = Some(id),
            Some(Choice::Back) => self.recovery.confirm = None,
            Some(Choice::Page(page)) => self.recovery.page = page,
            Some(Choice::Refresh) => {
                self.recovery.error = None;
                self.recovery.refresh(ctx);
            }
            None | Some(Choice::Keep) => {}
        }
    }

    /// Explicit decisions replace the old notice; automatic listing leaves it alone.
    fn dispatch_recovery(&mut self, ctx: &egui::Context, command: &str, id: &str) {
        self.recovery.error = self.recovery.dispatch(ctx, command, Some(id), self.session.revision()).err();
    }
}

/// Number of entries painted per page, independent of the size of the store.
const PAGE_SIZE: usize = 6;

/// Paint one fixed-size page, using the entry ID for widget focus across repaint and refresh.
fn paint_page(ui: &mut egui::Ui, entries: &[Entry], page: usize, mut paint: impl FnMut(&mut egui::Ui, &Entry)) {
    let start = page.saturating_mul(PAGE_SIZE);
    let height = (ui.available_height() - 84.0).clamp(30.0, 260.0);
    egui::ScrollArea::vertical().id_salt(("recovery_entries", page)).max_height(height).show(ui, |ui| {
        for entry in entries.iter().skip(start).take(PAGE_SIZE) {
            ui.push_id(&entry.id, |ui| paint(ui, entry));
        }
    });
}

/// Label a candidate from scan metadata without decoding a recovery snapshot.
fn entry_label(entry: &Entry) -> String {
    let age = backend::now_unix_seconds().zip(entry.modified_unix_seconds).map(|(now, then)| now.saturating_sub(then));
    let when = match age {
        Some(0..60) => "less than a minute ago".to_owned(),
        Some(seconds @ 60..3600) => format!("{} min ago", seconds / 60),
        Some(seconds @ 3600..86_400) => format!("{} h ago", seconds / 3600),
        Some(seconds) => format!("{} d ago", seconds / 86_400),
        None => "time unknown".into(),
    };
    format!("{} · {when}", entry.id)
}

#[cfg(test)]
mod tests;
