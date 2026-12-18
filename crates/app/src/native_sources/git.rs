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
    pub(super) saved: Vec<Snapshot>,
    pub(super) saving: Vec<Snapshot>,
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

impl State {
    pub(super) fn restored(registered: &[Registration]) -> Self {
        Self { saving: snapshots(registered), ..Self::default() }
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
    // eframe queues the write after App::save; retain the previous generation as well.
    pub(crate) fn saving_git_sources(&mut self) {
        self.git.saved = std::mem::replace(&mut self.git.saving, snapshots(&self.registered));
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
        let root = self.git.cache_root();
        let mut roots = snapshots(&self.registered);
        roots.extend_from_slice(&self.git.saved);
        roots.extend_from_slice(&self.git.saving);
        roots.extend(previous.iter().cloned());
        std::thread::Builder::new()
            .name("pcbcraft-git-library".into())
            .spawn(move || {
                let result = root
                    .and_then(|root| {
                        // Only this worker owns the slot; no other fetch can be between persistence and adoption.
                        pcbcraft_storage::library::git::prune(&root, &roots, &worker.cancelled);
                        fetch(&root, selection, previous.as_ref(), &worker.cancelled, |stage| {
                            if let Ok(mut value) = worker.stage.lock() {
                                *value = stage.to_owned();
                            }
                            ctx.request_repaint();
                        })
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
