//! Desktop Git acquisition shares the folder worker slot and catalog generation guard.
use super::*;
mod picker;
use pcbcraft_storage::library::git::{Selection, Snapshot, fetch_with_cache_status};
pub(super) use picker::Picker;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicU8, Ordering},
};

pub(crate) const PREFIX: &str = "git-snapshot:";

/// Routing mode for the single desktop Git worker slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum WorkerMode {
    #[default]
    Direct,
    Preview,
    Save,
}

#[derive(Default, Debug)]
pub(crate) struct State {
    pub(super) retry_generation: Option<u64>,
    pub(super) picker_busy: Arc<AtomicBool>,
    pub(super) lease: Option<CacheLease>,
    protected: Vec<Snapshot>,
    pub(super) staged_preview: Option<Snapshot>,
    skip_cleanup: bool,
    #[cfg(test)]
    pub(super) test_cache: Option<std::path::PathBuf>,
    pub(super) active: Option<Arc<Progress>>,
    pub(super) latest_attempt: Option<String>,
    pub(super) worker_mode: WorkerMode,
    pub(super) preview_outcome: Option<super::connection::PreviewOutcome>,
    pub(super) save_outcome: Option<super::connection::SaveOutcome>,
    /// Loaded Git sources whose on-disk cache failed verification (e.g. local edits detected by
    /// Refresh) and therefore cannot reopen offline until re-verified.
    pub(super) cache_unverified: std::collections::BTreeSet<String>,
}

#[derive(Default, Debug)]
pub(super) struct Progress {
    pub(super) cancelled: AtomicBool,
    stage: Mutex<String>,
    /// 0 = unknown, 1 = verified, 2 = failed
    cache_verified: AtomicU8,
}

impl Progress {
    fn with_stage(stage: &str) -> Self {
        Self { cancelled: AtomicBool::new(false), stage: Mutex::new(stage.to_owned()), cache_verified: AtomicU8::new(0) }
    }

    pub(super) fn set_cache_verified(&self, verified: Option<bool>) {
        let code = match verified {
            None => 0,
            Some(true) => 1,
            Some(false) => 2,
        };
        self.cache_verified.store(code, Ordering::Relaxed);
    }

    pub(super) fn cache_verified(&self) -> Option<bool> {
        match self.cache_verified.load(Ordering::Relaxed) {
            1 => Some(true),
            2 => Some(false),
            _ => None,
        }
    }

    pub(super) fn stage_text(&self) -> String {
        self.stage.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

/// Provenance notice shown before saving a Git connection.
pub(super) const SHARED_ORIGIN_NOTE: &str = "Shared project files record this repository origin (including a local path if used), resolved commit, subfolder, item path and content fingerprints for placed items. Credentials and local cache paths are never saved.";

/// Validated Git snapshot ready to save when the user confirms the connection preview.
#[derive(Debug)]
pub(crate) struct StagedConnection {
    pub(super) snapshot: Snapshot,
    locator: String,
    name: String,
    generation: u64,
}

#[cfg(test)]
impl StagedConnection {
    pub(crate) fn for_test(snapshot: Snapshot, locator: String, name: String, generation: u64) -> Self {
        Self { snapshot, locator, name, generation }
    }
}

pub(super) fn default_selection() -> Selection {
    Selection { origin: String::new(), reference: String::new(), folder: String::new() }
}

/// Parse the saved personal Git snapshot metadata for display in the Library workspace.
pub(crate) fn snapshot_details(path: &str) -> Option<Snapshot> {
    serde_json::from_str(path.strip_prefix(PREFIX)?).ok()
}

/// Git-specific connection fields kept inside the Git module and hosted by the shared flow.
/// Uses the shared chrome text adapter and publishes enabled-aware live MCP targets.
pub(super) fn form_fields(ui: &mut egui::Ui, form: &mut Selection, enabled: bool) {
    ui.add_enabled_ui(enabled, |ui| {
        let ref_label = ui.label("Branch (refs/heads/…) or tag (refs/tags/…)");
        let reference = pcbcraft_chrome::controls::text(ui, &mut form.reference).labelled_by(ref_label.id);
        pcbcraft_chrome::automation::publish_enabled(ui, &reference, "add_connection:git:reference", enabled);
        let folder_label = ui.label("Library subfolder (optional)");
        let folder = pcbcraft_chrome::controls::text(ui, &mut form.folder).labelled_by(folder_label.id);
        pcbcraft_chrome::automation::publish_enabled(ui, &folder, "add_connection:git:folder", enabled);
    });
    ui.add_space(pcbcraft_chrome::Tokens::get().space_4);
    ui.label(
        egui::RichText::new("Uses your local Git authentication. Credentials are never saved.")
            .small()
            .color(pcbcraft_chrome::Tokens::get().text_dim),
    );
}

fn cache() -> Result<std::path::PathBuf, String> {
    crate::native_cache::directory().map(|p| p.join("git-libraries")).ok_or_else(|| "No personal cache directory".into())
}

/// A forked child can briefly retain the same open file description before exec.
/// Release the lock at the end of our critical section even if that copy is still open.
#[derive(Debug)]
struct CacheLock(std::fs::File);

impl Drop for CacheLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Hold from before reading desktop preferences until the final asynchronous save finishes.
#[derive(Clone, Debug)]
pub struct CacheLease {
    _active: Arc<CacheLock>,
    pub(super) root: std::path::PathBuf,
    pub(super) history: Option<std::path::PathBuf>,
}

impl CacheLease {
    /// Keep retained revisions outside the cache when the app has an absolute storage path.
    pub(super) fn history_dir() -> Option<std::path::PathBuf> {
        eframe::storage_dir(crate::STORAGE_NAME).filter(|path| path.is_absolute()).map(|path| path.join("git-history"))
    }

    /// Coordinate all desktop instances sharing the personal Git cache.
    pub fn acquire() -> Option<Self> {
        let mut lease = Self::open(cache().ok()?).ok()?;
        lease.history = Self::history_dir();
        Some(lease)
    }

    fn file(path: std::path::PathBuf) -> std::io::Result<std::fs::File> {
        std::fs::File::options().read(true).write(true).create(true).truncate(false).open(path)
    }

    /// Take a shared cache lease without choosing a history directory. Record overlap
    /// to suppress cleanup and propagate errors creating or locking the cache files.
    pub(crate) fn open(root: std::path::PathBuf) -> std::io::Result<Self> {
        std::fs::create_dir_all(&root)?;
        let gate = Self::file(root.join("cleanup.lock"))?;
        gate.lock()?;
        let _gate = CacheLock(gate);
        let active = Self::file(root.join("active.lock"))?;
        // A second launch invalidates cleanup for the entire overlapping cohort,
        // even after it exits: its saves may have superseded the first list.
        let overlap = root.join("overlap");
        if active.try_lock().is_ok() {
            if overlap.try_exists()? {
                std::fs::remove_file(overlap)?;
            }
            active.unlock()?;
        } else {
            Self::file(overlap)?;
        }
        active.lock_shared()?;
        Ok(Self { _active: Arc::new(CacheLock(active)), root, history: None })
    }

    pub(super) fn prune(&self, roots: &[Snapshot], cancel: &AtomicBool) {
        let Ok(gate) = Self::file(self.root.join("cleanup.lock")) else { return };
        if gate.try_lock().is_err() {
            return;
        }
        let _gate = CacheLock(gate);
        if matches!(self.root.join("overlap").try_exists(), Ok(false)) {
            pcbcraft_storage::library::git::prune(&self.root, roots, cancel);
        }
    }
}

impl State {
    pub(super) fn restored(registered: &[Registration], valid: bool) -> Self {
        let protected = snapshots(registered);
        let skip_cleanup = !valid || protected.len() != registered.iter().filter(|r| r.path.starts_with(PREFIX)).count();
        Self { protected, skip_cleanup, ..Self::default() }
    }

    pub(super) fn cache_root(&self) -> Result<std::path::PathBuf, String> {
        #[cfg(test)]
        if let Some(path) = &self.test_cache {
            return Ok(path.clone());
        }
        cache()
    }
}

pub(super) fn reopen(text: &str, root: Result<std::path::PathBuf, String>) -> LoadResult {
    let snapshot: Snapshot = serde_json::from_str(text).map_err(|e| e.to_string())?;
    Ok(Some((Arc::new(snapshot.reopen(&root?)?), Some(format!("{PREFIX}{text}")), false)))
}

pub(super) fn snapshots(registrations: &[Registration]) -> Vec<Snapshot> {
    registrations.iter().filter_map(|r| serde_json::from_str(r.path.strip_prefix(PREFIX)?).ok()).collect()
}

impl Sources {
    // App::save queues a write, not a durable acknowledgement. Any submitted
    // locator may still be on disk. On overflow defer cleanup to a later launch.
    pub(crate) fn saving_git_sources(&mut self) {
        for snapshot in snapshots(&self.registered) {
            if self.git.protected.iter().any(|s| s.same_file(&snapshot)) {
                continue;
            }
            if self.git.protected.len() >= sources::MAX_FILES {
                self.git.skip_cleanup = true;
                break;
            }
            self.git.protected.push(snapshot);
        }
    }

    pub(super) fn cleanup_roots(&self, previous: Option<&Snapshot>) -> Option<Vec<Snapshot>> {
        if self.git.skip_cleanup {
            return None;
        }
        let mut roots = snapshots(&self.registered);
        roots.extend_from_slice(&self.git.protected);
        roots.extend(self.git.staged_preview.iter().cloned());
        roots.extend(previous.cloned());
        Some(roots)
    }

    /// Release any staged Git preview protection and discard undelivered save outcomes.
    pub(crate) fn clear_staged_git_preview(&mut self) {
        self.git.staged_preview = None;
        self.git.save_outcome = None;
    }

    /// Whether a loaded Git source's on-disk cache failed verification (for example due to local
    /// edits detected during Refresh) and therefore cannot reopen offline.
    pub(crate) fn is_git_cache_unverified(&self, source: &str) -> bool {
        self.git.cache_unverified.contains(source)
    }

    /// Report Git source statuses (up to 512 characters each) and current progress,
    /// including a part fetch when there is no connection worker stage to show.
    pub(crate) fn git_status(&self) -> serde_json::Value {
        let active = self.git.active.as_ref();
        let ids = self
            .registered
            .iter()
            .filter(|r| r.path.starts_with(PREFIX))
            .map(|r| &r.source)
            .chain(self.git.latest_attempt.iter())
            .chain(active.and(self.job.as_ref()).map(|job| &job.source));
        let sources: std::collections::BTreeMap<_, _> =
            ids.filter_map(|id| self.statuses.get(id).map(|text| (id, text.chars().take(512).collect::<String>()))).collect();
        let progress = active
            .and_then(|p| p.stage.lock().ok().map(|s| s.clone()))
            .or_else(|| self.fetch.running().then(|| "Fetching part dependencies".to_owned()));
        json!({"progress":progress, "sources":sources})
    }

    /// Request cancellation of the part fetch or connection worker. Return an error
    /// if neither is active; success signals the worker but does not wait for it.
    pub(crate) fn cancel_git(&self) -> Result<(), String> {
        if self.fetch.cancel() {
            return Ok(());
        }
        let progress = self.git.active.as_ref().ok_or("No Git operation is running")?;
        progress.cancelled.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Start a direct or preview fetch for a valid selection with an idle read slot
    /// and cache lease. When a history directory is configured, the worker must save
    /// retained revisions there before returning a locator. Fetch, storage or locator
    /// size errors go to the job without changing the registration.
    #[allow(clippy::too_many_arguments)]
    fn spawn_git_worker(
        &mut self,
        ctx: &egui::Context,
        generation: u64,
        source: String,
        selection: Selection,
        previous: Option<Snapshot>,
        checked_locator: Option<String>,
        preview: bool,
    ) -> Result<(), String> {
        if !self.can_add() {
            return Err("A library operation is running".into());
        }
        selection.validate()?;
        let (send, receive) = mpsc::channel();
        let ctx = ctx.clone();
        let state = Arc::new(Progress::default());
        let worker = state.clone();
        let lease = self.git.lease.clone().ok_or("Git cache coordination unavailable")?;
        let cleanup = self.cleanup_roots(previous.as_ref());
        std::thread::Builder::new()
            .name("pcbcraft-git-library".into())
            .spawn(move || {
                if let Some(roots) = cleanup {
                    lease.prune(&roots, &worker.cancelled);
                }
                let mut cache_verified = None;
                let result = fetch_with_cache_status(
                    &lease.root,
                    selection,
                    previous.as_ref(),
                    &worker.cancelled,
                    |stage| {
                        if let Ok(mut value) = worker.stage.lock() {
                            *value = stage.to_owned();
                        }
                        ctx.request_repaint();
                    },
                    &mut cache_verified,
                )
                .and_then(|(parsed, mut snapshot)| {
                    if let Some(directory) = &lease.history {
                        snapshot.store_retained(directory)?;
                    }
                    let locator = format!("{PREFIX}{}", serde_json::to_string(&snapshot).map_err(|e| e.to_string())?);
                    if locator.len() > MAX_PATH_BYTES {
                        return Err(PATH_LIMIT_MESSAGE.into());
                    }
                    Ok(Some((Arc::new(parsed), Some(locator), false)))
                });
                worker.set_cache_verified(cache_verified);
                let _ = send.send(result);
                ctx.request_repaint();
            })
            .map_err(|e| e.to_string())?;
        self.git.active = Some(state);
        self.git.worker_mode = if preview { WorkerMode::Preview } else { WorkerMode::Direct };
        let previous_status = if preview { None } else { self.statuses.insert(source.clone(), "Fetching Git library…".into()) };
        self.job = Some(Job {
            generation,
            installing: false,
            source,
            previous_status,
            receive,
            picked: None,
            empty: None,
            startup: false,
            git_locator: checked_locator,
        });
        Ok(())
    }

    pub(crate) fn start_git(
        &mut self,
        ctx: &egui::Context,
        generation: u64,
        source: String,
        selection: Selection,
        previous: Option<Snapshot>,
    ) -> Result<(), String> {
        self.spawn_git_worker(ctx, generation, source, selection, previous, None, false)
    }

    pub(crate) fn start_git_preview(&mut self, ctx: &egui::Context, generation: u64, source: String, selection: Selection) -> Result<(), String> {
        self.git.preview_outcome = None;
        self.git.staged_preview = None;
        self.git.save_outcome = None;
        self.spawn_git_worker(ctx, generation, source, selection, None, None, true)
    }

    /// Re-verify and reopen a staged Git preview snapshot on a background worker thread so
    /// Save never performs blocking disk I/O, hashing, or decoding on the UI thread.
    pub(crate) fn start_git_save(
        &mut self,
        ctx: &egui::Context,
        generation: u64,
        source_id: String,
        staged: &StagedConnection,
    ) -> Result<(), String> {
        if !self.can_add() {
            return Err("A library operation is running".into());
        }
        let cache = self.git.lease.as_ref().ok_or("Git cache coordination unavailable")?.root.clone();
        let registration = Registration { source: source_id.clone(), path: staged.locator.clone(), name: staged.name.clone(), writable: false };
        if !self.fits(&registration) {
            return Err(LIST_FULL_MESSAGE.into());
        }
        let (send, receive) = mpsc::channel();
        let ctx = ctx.clone();
        let state = Arc::new(Progress::with_stage("Verifying cached snapshot…"));
        let worker = state.clone();
        let snapshot = staged.snapshot.clone();
        let locator = staged.locator.clone();
        std::thread::Builder::new()
            .name("pcbcraft-git-save".into())
            .spawn(move || {
                let result = snapshot.reopen_cancellable(&cache, &worker.cancelled).map(|parsed| Some((Arc::new(parsed), Some(locator), false)));
                let _ = send.send(result);
                ctx.request_repaint();
            })
            .map_err(|e| e.to_string())?;
        self.git.save_outcome = None;
        self.git.active = Some(state);
        self.git.worker_mode = WorkerMode::Save;
        self.job = Some(Job {
            generation,
            installing: false,
            source: source_id,
            previous_status: None,
            receive,
            picked: None,
            empty: None,
            startup: false,
            git_locator: None,
        });
        Ok(())
    }

    /// Package the background pre-save cache verification result for delivery on the UI thread.
    pub(super) fn finish_git_save(&mut self, source_id: String, generation: u64, result: Result<LoadResult, TryRecvError>) {
        use super::connection::SaveOutcome;
        let outcome = match result {
            Ok(Ok(Some((source, Some(locator), _)))) => SaveOutcome::Ready { source_id, source, locator, generation },
            Ok(Ok(Some((_, None, _)))) => SaveOutcome::Failed("Missing Git snapshot locator".into()),
            Ok(Ok(None)) => SaveOutcome::Cancelled,
            Ok(Err(error)) => SaveOutcome::Failed(error),
            Err(TryRecvError::Disconnected) => SaveOutcome::Failed("Library reader disconnected".into()),
            Err(TryRecvError::Empty) => return,
        };
        self.git.save_outcome = Some(outcome);
    }

    pub(super) fn finish_git_preview(
        &mut self,
        session: &pcbcraft_engine::Session,
        source_id: String,
        generation: u64,
        result: Result<LoadResult, TryRecvError>,
    ) {
        use super::connection::{Preview, PreviewOutcome, Staged};
        let outcome = match result {
            Ok(Ok(Some((source, Some(locator), _)))) => {
                let Some(snapshot) = snapshot_details(&locator) else {
                    self.git.staged_preview = None;
                    self.git.preview_outcome = Some(PreviewOutcome::Failed("Invalid Git registration".into()));
                    return;
                };
                let name = source.name().to_owned();
                let registration = Registration { source: source_id.clone(), path: locator.clone(), name: name.clone(), writable: false };
                let error = if generation != session.libraries().generation() {
                    Some("Library sources changed during preview; test this connection again".into())
                } else if !self.fits(&registration) {
                    Some(LIST_FULL_MESSAGE.into())
                } else {
                    let mut candidate = session.libraries().clone();
                    candidate.install(&source_id, source.clone()).err().map(|e| e.to_string())
                };
                self.git.staged_preview = Some(snapshot.clone());
                PreviewOutcome::Ready(Box::new(Preview {
                    library_name: name.clone(),
                    library_id: source.library().to_owned(),
                    origin: snapshot.selection.origin.clone(),
                    folder: snapshot.selection.folder.clone(),
                    reference: snapshot.selection.reference.clone(),
                    revision: snapshot.commit.clone(),
                    item_count: source.items().len(),
                    shared_origin_note: SHARED_ORIGIN_NOTE,
                    error,
                    staged: Staged::Git(StagedConnection { snapshot, locator, name, generation }),
                }))
            }
            Ok(Ok(Some((_, None, _)))) => {
                self.git.staged_preview = None;
                PreviewOutcome::Failed("Missing Git snapshot locator".into())
            }
            Ok(Ok(None)) => {
                self.git.staged_preview = None;
                PreviewOutcome::Cancelled
            }
            Ok(Err(error)) => {
                self.git.staged_preview = None;
                PreviewOutcome::Failed(error)
            }
            Err(TryRecvError::Disconnected) => {
                self.git.staged_preview = None;
                PreviewOutcome::Failed("Library reader disconnected".into())
            }
            Err(TryRecvError::Empty) => return,
        };
        self.git.preview_outcome = Some(outcome);
    }

    pub(crate) fn refresh_git(&mut self, ctx: &egui::Context, generation: u64, source: String, text: &str) -> Result<(), String> {
        let snapshot: Snapshot = serde_json::from_str(text).map_err(|e| e.to_string())?;
        self.spawn_git_worker(ctx, generation, source, snapshot.selection.clone(), Some(snapshot), Some(format!("{PREFIX}{text}")), false)
    }
}

impl PcbApp {
    /// Attach the lease taken before eframe read the saved registrations.
    pub fn set_git_cache_lease(&mut self, lease: Option<CacheLease>) {
        self.library_sources.git.lease = lease;
    }

    #[cfg(test)]
    pub(crate) fn set_git_test_cache(&mut self, path: std::path::PathBuf) {
        self.library_sources.git.test_cache = Some(path);
    }

    pub(crate) fn connect_git(&mut self, ctx: &egui::Context, selection: Selection) -> Result<(), String> {
        if self.library_mutation_busy() {
            return Err("Finish the library operation first".into());
        }
        selection.validate()?;
        let id = self.library_sources.next_source(&self.session);
        self.library_sources.start_git(ctx, self.session.libraries().generation(), id, selection, None)
    }

    /// Begin background on-disk verification of a staged Git preview snapshot before installing it.
    pub(crate) fn start_git_save(&mut self, ctx: &egui::Context, staged: &StagedConnection) -> Result<(), String> {
        if self.library_sources.busy() || self.library_mutation_busy() {
            return Err("Finish the current library operation first".into());
        }
        if self.session.libraries().generation() != staged.generation {
            return Err("Library sources changed during preview; test this connection again".into());
        }
        let source_id = self.library_sources.next_source(&self.session);
        self.library_sources.start_git_save(ctx, staged.generation, source_id, staged)
    }

    /// Install a background-verified Git snapshot into the catalog and personal registrations
    /// without performing any disk I/O on the UI thread.
    pub(crate) fn commit_verified_git_connection(
        &mut self,
        ctx: &egui::Context,
        source_id: String,
        source: Arc<NativeSource>,
        locator: String,
        generation: u64,
    ) -> Result<String, String> {
        if self.library_mutation_busy() {
            return Err("Finish the current library operation first".into());
        }
        if self.session.libraries().generation() != generation {
            return Err("Library sources changed during preview; test this connection again".into());
        }
        let registration = Registration { source: source_id.clone(), path: locator, name: source.name().to_owned(), writable: false };
        if !self.library_sources.fits(&registration) {
            return Err(LIST_FULL_MESSAGE.into());
        }
        self.session.install_library_source(&source_id, source).map_err(|e| e.to_string())?;
        self.library_sources.pending.retain(|r| r.source != source_id);
        self.library_sources.deferred.remove(&source_id);
        self.library_sources.git.cache_unverified.remove(&source_id);
        self.library_sources.failed_names.remove(&source_id);
        self.library_sources.statuses.insert(source_id.clone(), "Available".into());
        self.library_sources.registered.retain(|r| r.source != source_id);
        self.library_sources.registered.push(registration);
        self.library_sources.clear_staged_git_preview();
        self.repaint_editors(ctx);
        Ok(source_id)
    }

    /// Show part acquisition and connection progress controls outside the Add connection dialog.
    pub(crate) fn git_panel(&mut self, ui: &mut egui::Ui) {
        if matches!(self.dialog, crate::Dialog::AddConnection(_)) {
            return;
        }
        self.part_fetch_panel(ui);
        if let Some(active) = &self.library_sources.git.active {
            let cancelling = active.cancelled.load(Ordering::Relaxed);
            ui.horizontal(|ui| {
                ui.spinner();
                if cancelling {
                    ui.label("Cancelling…");
                } else if let Ok(stage) = active.stage.lock() {
                    ui.label(stage.as_str());
                }
                if pcbcraft_chrome::controls::named_button(ui, !cancelling, "Cancel fetch", "library_workspace:cancel_git_fetch").clicked() {
                    let _ = self.library_sources.cancel_git();
                }
            });
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn inherited_descriptor_does_not_extend_the_cache_lease() -> std::io::Result<()> {
    let root = tempfile::tempdir()?;
    let open = || CacheLease::open(root.path().to_owned());
    let lease = open()?;
    let writer = lease.clone();
    // As with fork before exec, this duplicate shares the lock but is not a cache user.
    let inherited = lease._active.0.try_clone()?;
    drop(lease);
    let peer = open()?;
    let overlap = root.path().join("overlap");
    assert!(overlap.try_exists()?, "the writer still owns its lease");
    drop((peer, writer));
    let _exclusive = open()?;
    assert!(!overlap.try_exists()?, "the duplicate must not prevent the next cleanup");
    drop(inherited);
    Ok(())
}
