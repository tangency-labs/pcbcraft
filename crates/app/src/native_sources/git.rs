//! Desktop Git acquisition shares the folder worker slot and catalog generation guard.
use super::*;
use pcbcraft_storage::library::git::{Selection, Snapshot, fetch};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};

pub(crate) const PREFIX: &str = "git-snapshot:";

#[derive(Default, Debug)]
pub(crate) struct State {
    form: Option<Selection>,
    refusal: Option<String>,
    pub(super) retry_generation: Option<u64>,
    lease: Option<CacheLease>,
    protected: Vec<Snapshot>,
    skip_cleanup: bool,
    #[cfg(test)]
    pub(super) test_cache: Option<std::path::PathBuf>,
    pub(super) active: Option<Arc<Progress>>,
    pub(super) latest_attempt: Option<String>,
}

#[derive(Default, Debug)]
pub(super) struct Progress {
    pub(super) cancelled: AtomicBool,
    stage: Mutex<String>,
}

fn cache() -> Result<std::path::PathBuf, String> {
    crate::native_cache::directory().map(|p| p.join("git-libraries")).ok_or_else(|| "No personal cache directory".into())
}

/// Hold from before reading desktop preferences until the final asynchronous save finishes.
#[derive(Clone, Debug)]
pub struct CacheLease {
    _active: Arc<std::fs::File>,
    root: std::path::PathBuf,
}

impl CacheLease {
    /// Coordinate all desktop instances sharing the personal Git cache.
    pub fn acquire() -> Option<Self> {
        Self::open(cache().ok()?).ok()
    }

    fn file(path: std::path::PathBuf) -> std::io::Result<std::fs::File> {
        std::fs::File::options().read(true).write(true).create(true).truncate(false).open(path)
    }

    pub(super) fn open(root: std::path::PathBuf) -> std::io::Result<Self> {
        std::fs::create_dir_all(&root)?;
        let gate = Self::file(root.join("cleanup.lock"))?;
        gate.lock()?;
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
        Ok(Self { _active: Arc::new(active), root })
    }

    pub(super) fn prune(&self, roots: &[Snapshot], cancel: &AtomicBool) {
        let Ok(gate) = Self::file(self.root.join("cleanup.lock")) else { return };
        if gate.try_lock().is_ok() && matches!(self.root.join("overlap").try_exists(), Ok(false)) {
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
        roots.extend(previous.cloned());
        Some(roots)
    }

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
        json!({"progress":active.and_then(|p|p.stage.lock().ok().map(|s|s.clone())), "sources":sources})
    }

    pub(crate) fn cancel_git(&self) -> Result<(), String> {
        let progress = self.git.active.as_ref().ok_or("No Git operation is running")?;
        progress.cancelled.store(true, Ordering::Relaxed);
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
                let result = fetch(&lease.root, selection, previous.as_ref(), &worker.cancelled, |stage| {
                    if let Ok(mut value) = worker.stage.lock() {
                        *value = stage.to_owned();
                    }
                    ctx.request_repaint();
                })
                .and_then(|(parsed, snapshot)| {
                    let locator = format!("{PREFIX}{}", serde_json::to_string(&snapshot).map_err(|e| e.to_string())?);
                    if locator.len() > MAX_PATH_BYTES {
                        return Err(PATH_LIMIT_MESSAGE.into());
                    }
                    Ok(Some((Arc::new(parsed), Some(locator), false)))
                });
                let _ = send.send(result);
                ctx.request_repaint();
            })
            .map_err(|e| e.to_string())?;
        self.git.active = Some(state);
        let previous_status = self.statuses.insert(source.clone(), "Fetching Git library…".into());
        self.job = Some(Job { generation, installing: false, source, previous_status, receive, picked: None, empty: None });
        Ok(())
    }

    pub(crate) fn refresh_git(&mut self, ctx: &egui::Context, generation: u64, source: String, text: &str) -> Result<(), String> {
        let snapshot: Snapshot = serde_json::from_str(text).map_err(|e| e.to_string())?;
        self.start_git(ctx, generation, source, snapshot.selection.clone(), Some(snapshot))
    }
}

impl PcbApp {
    /// Attach the lease taken before eframe read the saved registrations.
    pub fn set_git_cache_lease(&mut self, lease: Option<CacheLease>) {
        self.library_sources.git.lease = lease;
    }

    pub(crate) fn connect_git(&mut self, ctx: &egui::Context, selection: Selection) -> Result<(), String> {
        if self.library_mutation_busy() {
            return Err("Finish the library operation first".into());
        }
        selection.validate()?;
        let id = self.library_sources.next_source(&self.session);
        self.library_sources.start_git(ctx, self.session.libraries().generation(), id, selection, None)
    }

    pub(crate) fn show_git_form(&mut self) {
        self.library_sources.git.refusal = None;
        self.library_sources.git.form = Some(Selection { origin: String::new(), reference: "refs/heads/main".into(), folder: String::new() });
    }

    pub(crate) fn git_panel(&mut self, ui: &mut egui::Ui) {
        if let Some(active) = &self.library_sources.git.active {
            ui.horizontal(|ui| {
                ui.spinner();
                if let Ok(stage) = active.stage.lock() {
                    ui.label(stage.as_str());
                }
                if ui.button("Cancel fetch").clicked() {
                    let _ = self.library_sources.cancel_git();
                }
            });
        }
        let Some(mut form) = self.library_sources.git.form.take() else {
            return;
        };
        let mut open = true;
        let mut connect = false;
        egui::Window::new("Connect Git library").open(&mut open).show(ui.ctx(), |ui| {
            ui.label("HTTPS URL or absolute repository path (no credentials)");
            ui.text_edit_singleline(&mut form.origin);
            ui.label("Branch (refs/heads/…) or tag (refs/tags/…)");
            ui.text_edit_singleline(&mut form.reference);
            ui.label("Library subfolder (optional)");
            ui.text_edit_singleline(&mut form.folder);
            if let Some(error) = &self.library_sources.git.refusal {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            connect = ui.button("Fetch library").clicked();
        });
        if open && connect {
            self.library_sources.git.refusal = self.connect_git(ui.ctx(), form.clone()).err();
            open = self.library_sources.git.refusal.is_some();
        }
        if open {
            self.library_sources.git.form = Some(form);
        }
    }
}
