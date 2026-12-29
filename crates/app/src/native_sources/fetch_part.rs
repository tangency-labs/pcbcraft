//! Explicit desktop fetch. The saved connections, not URLs in library records, authorize transport.
use super::*;
use pcbcraft_chrome::controls;
use pcbcraft_engine::Session;
#[cfg(test)]
mod tests;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Debug)]
struct Worker {
    cancel: Arc<AtomicBool>,
    receive: Receiver<FetchResult>,
}

struct FetchResult {
    checked: Vec<(String, String, bool)>,
    preview: Result<Review, String>,
}

/// Keep just the current selection's rows (or diagnostic) with their immutable preview.
/// Dropping or consuming the preview also discards the display cache.
#[derive(Debug)]
struct Review {
    preview: sources::PartPreview,
    part: usize,
    records: Result<Vec<String>, String>,
    #[cfg(test)]
    evaluations: usize,
}

impl Review {
    /// The worker prepares the first part; successful previews are nonempty.
    fn new(preview: sources::PartPreview) -> Self {
        let records = preview.records(&preview.parts()[0]);
        Self {
            preview,
            part: 0,
            records,
            #[cfg(test)]
            evaluations: 1,
        }
    }

    /// Only changing rows in the part list requires another dependency check.
    fn select(&mut self, part: usize) {
        if self.part != part {
            self.records = self.preview.records(&self.preview.parts()[part]);
            self.part = part;
            #[cfg(test)]
            {
                self.evaluations += 1;
            }
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct State {
    chosen: BTreeSet<String>,
    registrations: String,
    worker: Option<Worker>,
    preview: Option<Review>,
    message: String,
}

impl State {
    /// Signal cooperative cancellation, returning false if there is no worker.
    /// The next completed poll discards the preview even if the worker already sent it.
    pub(super) fn cancel(&self) -> bool {
        let Some(worker) = &self.worker else { return false };
        worker.cancel.store(true, Ordering::Relaxed);
        true
    }

    /// Whether the fetch still occupies the read slot, including while cancellation drains.
    pub(super) fn running(&self) -> bool {
        self.worker.is_some()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Sources {
    /// Start an exact-commit preview for 1–32 saved Git connections. Reject concurrent
    /// library work, missing registrations or an unavailable cache lease before spawning.
    /// Only a successful spawn replaces the previous review; the catalog stays unchanged.
    fn start_part_fetch(&mut self, session: &Session, ctx: &egui::Context) -> Result<(), String> {
        if self.busy() || self.mutating() {
            return Err("Finish the current library operation first".into());
        }
        let lease = self.git.lease.clone().ok_or("Git cache coordination unavailable")?;
        let mut connections = Vec::new();
        for id in &self.fetch.chosen {
            let missing = || format!("Missing Git connection {id}; use Add connection and retry");
            let registration = self.registered.iter().find(|r| &r.source == id).ok_or_else(missing)?;
            let snapshot = git::snapshot_details(&registration.path).ok_or_else(missing)?;
            connections.push((id.clone(), registration.path.clone(), snapshot));
        }
        if connections.is_empty() || connections.len() > 32 {
            return Err("Choose 1–32 saved Git connections. Use Add connection for missing sources.".into());
        }
        let job = session.begin_part_fetch();
        let (send, receive) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let repaint = ctx.clone();
        std::thread::Builder::new()
            .name("fetch-part".into())
            .spawn(move || {
                let cache_lease = lease;
                let mut checked = Vec::new();
                let preview = (|| {
                    let mut providers = BTreeMap::new();
                    for (id, locator, snapshot) in connections {
                        let result = snapshot.fetch_exact(&cache_lease.root, &flag, cache_lease.history.as_deref());
                        // A cancelled read is not evidence of a bad snapshot. Preserve completed
                        // checks even when a later provider or catalog validation fails.
                        if result.is_ok() || !flag.load(Ordering::Relaxed) {
                            checked.push((id.clone(), locator, result.is_ok()));
                        }
                        let source = result.map_err(|error| format!("{id} @ {}: {error}", snapshot.commit))?;
                        providers.insert(id, Arc::new(source));
                    }
                    if flag.load(Ordering::Relaxed) {
                        return Err("Fetch cancelled".into());
                    }
                    job.preview(providers).map(Review::new)
                })();
                let _ = send.send(FetchResult { checked, preview });
                repaint.request_repaint();
            })
            .map_err(|e| e.to_string())?;
        self.fetch.registrations = self.storage_text();
        self.fetch.preview = None;
        self.fetch.message.clear();
        self.fetch.worker = Some(Worker { cancel, receive });
        Ok(())
    }

    /// Poll without blocking, retaining the worker until it replies or disconnects.
    /// Record completed cache checks against their locators, but discard the preview
    /// on cancellation or registration changes. Report worker failures in the panel.
    pub(super) fn poll_part_fetch(&mut self, ctx: &egui::Context) {
        let Some(worker) = self.fetch.worker.take() else { return };
        let result = match worker.receive.try_recv() {
            Err(TryRecvError::Empty) => {
                self.fetch.worker = Some(worker);
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
                return;
            }
            Err(TryRecvError::Disconnected) => Err("Part reader disconnected".into()),
            Ok(result) => {
                for (id, locator, verified) in result.checked {
                    self.record_git_cache_outcome(&id, Some(&locator), Some(verified));
                }
                result.preview
            }
        };
        if worker.cancel.load(Ordering::Relaxed) {
            self.fetch.message = "Fetch cancelled".into();
        } else if self.fetch.registrations != self.storage_text() {
            self.fetch.message = "Connections changed; fetch again".into();
        } else {
            match result {
                Ok(preview) => self.fetch.preview = Some(preview),
                Err(error) => self.fetch.message = error,
            }
        }
        ctx.request_repaint();
    }

    /// Consume the review, rejecting a busy library, changed registrations, a stale
    /// catalog or an invalid selection. On success, mark the selected providers available
    /// in Parts Catalog and clear their pending loads without changing project pins.
    fn accept_part(&mut self, session: &mut Session) -> Result<(), String> {
        let Review { preview, part, .. } = self.fetch.preview.take().ok_or("Fetch again")?;
        if self.busy() || self.mutating() || self.fetch.registrations != self.storage_text() {
            return Err("Connections changed or busy; fetch again".into());
        }
        let key = preview.parts().get(part).ok_or("Choose a fetched part")?.clone();
        session.accept_part_fetch(preview, &key)?;
        for id in &self.fetch.chosen {
            self.deferred.remove(id);
            self.pending.retain(|r| &r.source != id);
            self.statuses.insert(id.clone(), "Available".into());
        }
        self.fetch.message = format!("{}/{} r{} available in Parts Catalog", key.library, key.id, key.revision);
        Ok(())
    }
}

impl PcbApp {
    /// Show Git part acquisition only when a saved connection or an active worker exists.
    pub(super) fn part_fetch_panel(&mut self, ui: &mut egui::Ui) {
        let manager = &self.library_sources;
        if !manager.fetch.running() && !manager.registered.iter().any(|r| r.path.starts_with(git::PREFIX)) {
            return;
        }
        ui.collapsing("Fetch part with dependencies", |ui| self.part_fetch_review(ui));
    }

    /// Scroll the actions and diagnostics with the lists, even in a short split editor pane.
    fn part_fetch_review(&mut self, ui: &mut egui::Ui) {
        let idle = !self.library_mutation_busy() && !self.library_sources.busy();
        let manager = &mut self.library_sources;
        let mut accepted = false;
        egui::ScrollArea::vertical().id_salt("part-fetch-review").min_scrolled_height(0.).show(ui, |ui| {
            if let Some(worker) = &manager.fetch.worker {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Checking saved commits and packages…");
                    if controls::named_button(ui, true, "Cancel fetch", "library:cancel_part_fetch").clicked() {
                        worker.cancel.store(true, Ordering::Relaxed);
                    }
                });
                return;
            }
            ui.label("Select the part and dependency connections. Missing one? Use Add connection, then retry.");
            egui::ScrollArea::vertical().id_salt("part-connections").max_height(110.).show(ui, |ui| {
                manager.fetch.chosen.retain(|id| manager.registered.iter().any(|r| &r.source == id && r.path.starts_with(git::PREFIX)));
                for r in &manager.registered {
                    let Some(pin) = git::snapshot_details(&r.path) else { continue };
                    let mut checked = manager.fetch.chosen.contains(&r.source);
                    if controls::named_checkbox(
                        ui,
                        &mut checked,
                        &format!("{} ({}) · {} / {} @ {}", r.name, r.source, pin.selection.origin, pin.selection.folder, pin.commit),
                        format!("library:fetch_connection:{}", r.source),
                    )
                    .changed()
                    {
                        if checked {
                            manager.fetch.chosen.insert(r.source.clone());
                        } else {
                            manager.fetch.chosen.remove(&r.source);
                        }
                        manager.fetch.preview = None;
                        manager.fetch.message.clear();
                    }
                }
            });
            if controls::named_button(ui, idle, "Fetch and preview", "library:fetch_part").clicked()
                && let Err(error) = manager.start_part_fetch(&self.session, ui.ctx())
            {
                manager.fetch.message = error;
            }
            if let Some(review) = &mut manager.fetch.preview {
                let parts = review.preview.parts();
                let mut part = review.part;
                let row = ui.text_style_height(&egui::TextStyle::Body);
                egui::ScrollArea::vertical().id_salt("fetched-parts").max_height(80.).show_rows(ui, row, parts.len(), |ui, range| {
                    for i in range {
                        let key = &parts[i];
                        ui.selectable_value(&mut part, i, format!("{}/{} r{}", key.library, key.id, key.revision));
                    }
                });
                review.select(part);
                match &review.records {
                    Err(error) => {
                        ui.label(error);
                    }
                    Ok(rows) => {
                        egui::ScrollArea::vertical().id_salt("fetched-records").max_height(120.).show(ui, |ui| {
                            for row in rows {
                                ui.label(row);
                            }
                        });
                        if controls::named_button(ui, idle, "Use connections in Parts Catalog", "library:accept_part_fetch").clicked() {
                            match manager.accept_part(&mut self.session) {
                                Ok(()) => accepted = true,
                                Err(error) => manager.fetch.message = error,
                            }
                        }
                    }
                }
            }
            if !manager.fetch.message.is_empty() {
                ui.label(&manager.fetch.message);
            }
        });
        if accepted {
            self.repaint_editors(ui.ctx());
        }
    }
}
