//! Desktop startup offer. Only a worker lists, replays or removes recovery files.

use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use pcbcraft_chrome::{controls, shell};
use pcbcraft_engine::PreparedOpen;
use pcbcraft_storage::recovery::{
    Stop,
    offer::{self, Claim, Entry},
};

use crate::{Dialog, PcbApp};

type Reply<T> = Receiver<Result<T, String>>;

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
fn prepare_open(dir: &std::path::Path, id: &str) -> Result<Opening, String> {
    let (claim, recovered) = offer::recover(dir, id)?;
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
    dir: Option<PathBuf>,
    job: Option<Job>,
    cleanup: Option<Reply<()>>,
    entries: Vec<Entry>,
    page: usize,
    confirm: Option<String>,
    error: Option<String>,
    auto_offer: AutoOffer,
    source: Option<(u64, uuid::Uuid, Claim)>,
}

impl Startup {
    /// Start the initial scan without delaying Home or touching the project's normal file jobs.
    pub(super) fn start(dir: Option<PathBuf>, ctx: &egui::Context) -> Self {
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

    /// Dispatch the shared recovery IDs from the native desktop only. List takes an optional
    /// project UUID; recover and discard take an entry ID. No live command catalog calls here.
    fn dispatch(&mut self, ctx: &egui::Context, command: &str, argument: Option<&str>, revision: u64) -> Result<(), String> {
        if self.job.is_some() {
            return Err("A recovery operation is already running.".into());
        }
        let dir = self.dir.clone().ok_or("No recovery folder is configured.")?;
        let id = || argument.filter(|id| !id.is_empty()).map(str::to_owned).ok_or("Missing recovery id.");
        let job = match command {
            offer::LIST => {
                let project_id = argument.map(str::to_owned);
                Job::List(worker(ctx, move || offer::list(&dir, project_id.as_deref()))?)
            }
            offer::RECOVER => {
                let id = id()?;
                Job::Recover { reply: worker(ctx, move || prepare_open(&dir, &id))?, revision, cancelled: false }
            }
            offer::DISCARD => {
                let id = id()?;
                if self.confirm.as_deref() != Some(id.as_str()) {
                    return Err("Confirm this recovery entry before discarding it.".into());
                }
                self.confirm = None;
                Job::Discard(worker(ctx, move || offer::discard(&dir, &id))?)
            }
            _ => return Err(format!("Unknown desktop recovery command `{command}`.")),
        };
        self.job = Some(job);
        Ok(())
    }

    /// Refresh metadata after a decision without clearing the decision's failure notice.
    fn refresh(&mut self, ctx: &egui::Context) {
        if let Err(error) = self.dispatch(ctx, offer::LIST, None, 0) {
            self.report_list_failure(error);
        }
    }

    fn report_list_failure(&mut self, error: String) {
        // Keep a pending decision error. An explicit Refresh clears it before retrying.
        self.error.get_or_insert(error);
    }

    /// Release an abandoned opening without deleting its source. A successful save of the
    /// current recovered state is the only automatic trigger for deletion.
    pub(super) fn saved(&mut self, session: &pcbcraft_engine::Session, ctx: &egui::Context) {
        self.keep_only_current(session);
        if let Some((_, _, claim)) = self.source.take() {
            match worker(ctx, move || claim.discard()) {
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

    /// Quit gives an already-started cleanup a brief opportunity to finish, but cannot be
    /// held open by a slow filesystem. A future startup may still offer that entry.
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
    pub(crate) fn set_test_dir(&mut self, dir: PathBuf) {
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
fn worker<T: Send + 'static>(ctx: &egui::Context, operation: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<Reply<T>, String> {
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
                            self.recovery.auto_offer = if !self.recovery.entries.is_empty() || self.recovery.error.is_some() {
                                AutoOffer::Ready
                            } else {
                                AutoOffer::Done
                            };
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
                self.recovery.error = Some("No recovery folder is configured.".into());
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
                ui.label("Reading recovery folder…");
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
            Some(Choice::Recover(id)) => self.dispatch_recovery(ctx, offer::RECOVER, &id),
            Some(Choice::Discard) => {
                if let Some(id) = self.recovery.confirm.clone() {
                    self.dispatch_recovery(ctx, offer::DISCARD, &id);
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
    let age =
        SystemTime::now().duration_since(UNIX_EPOCH).ok().zip(entry.modified_unix_seconds).map(|(now, then)| now.as_secs().saturating_sub(then));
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
