//! Read-only saved STEP previews, with per-pane camera/result authority and one app worker.
pub(crate) mod geometry;
#[cfg(test)]
mod tests;
mod worker;
pub(crate) use worker::Worker;

use crate::{PcbApp, ViewId, native_viewport};
use egui::{Align2, FontId, PointerButton, Sense, Stroke, Ui, vec2};
use pcbcraft_chrome::{Tokens, automation, controls};
use pcbcraft_engine::library::{parts::ModelRecord, sources::Key};
use solidcraft_viewport::{Camera, StandardView, vec::Bounds};
use solidcraft_viewport_gpu::view::SceneSlot;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

/// Capture source location and exact immutable record, never the descriptive import locator.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Input {
    package: Option<PackagePreview>,
    source: String,
    root: PathBuf,
    embedded: Option<Arc<[u8]>>,
    key: Key,
    record: Arc<ModelRecord>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PackagePreview {
    footprint: Arc<pcbcraft_engine::board::definition::FootprintDefinition>,
    alignment: Option<pcbcraft_engine::library::parts::Alignment>,
}

struct Ready {
    mesh: geometry::Mesh,
    pipeline: Option<native_viewport::Pipeline>,
}

struct Displayed {
    bounds: Bounds,
    triangles: usize,
    scene: SceneSlot,
}

/// Only the selected model is retained. A new selection clears geometry immediately and fits
/// once after its own result arrives; ordinary repaints never re-read or re-tessellate it.
#[derive(Default)]
pub(super) struct State {
    input: Option<Input>,
    ticket: Option<u64>,
    displayed: Option<Displayed>,
    pipeline: Option<native_viewport::Pipeline>,
    camera: Camera,
    fit: bool,
    scene_key: u64,
    error: Option<String>,
}

impl Clone for State {
    /// Forking a pane gets its own renderer and request authority, rather than sharing a frame.
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelPreview").field("input", &self.input).field("ticket", &self.ticket).field("error", &self.error).finish_non_exhaustive()
    }
}

impl State {
    /// Drop selection-specific authority and geometry without recompiling reusable shaders.
    pub(super) fn clear_selection(&mut self) {
        self.select(None);
        self.ticket = None;
        self.error = None;
    }

    /// Invalidate the former ticket and picture while retaining independently compiled shaders.
    fn select(&mut self, input: Option<Input>) {
        if self.input != input {
            let moving = self.input.as_ref().zip(input.as_ref()).is_some_and(|(old, new)| {
                old.key == new.key && old.package.as_ref().zip(new.package.as_ref()).is_some_and(|(a, b)| a.footprint == b.footprint)
            });
            self.input = input;
            self.ticket = None;
            self.displayed = None;
            self.error = None;
            if !moving {
                self.camera = Camera::default();
                self.camera.set_view(StandardView::Iso);
                self.fit = true;
            }
        }
    }

    /// Accept only this pane's outstanding ticket and the still-current source/revision capture.
    fn complete(&mut self, ticket: u64, input: &Input, current: Option<&Input>, result: Result<Ready, String>) {
        if self.ticket != Some(ticket) {
            return;
        }
        self.ticket = None;
        if current != Some(input) || self.input.as_ref() != Some(input) {
            return;
        }
        match result {
            Ok(ready) => {
                self.scene_key = self.scene_key.wrapping_add(1);
                self.displayed = Some(Displayed {
                    bounds: ready.mesh.bounds,
                    triangles: ready.mesh.triangles,
                    scene: Arc::new(Mutex::new(Some(ready.mesh.scene))),
                });
                if ready.pipeline.is_some() {
                    self.pipeline = ready.pipeline;
                }
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }

    /// Report computed geometry separately from GPU availability; logic-only tests have no GPU.
    pub(super) fn inspect(&self) -> serde_json::Value {
        serde_json::json!({
            "status": if self.error.is_some() {"error"} else if self.displayed.is_some() {"ready"} else if self.input.is_some() {"loading"} else {"empty"},
            "error": self.error,
            "selected": self.input.as_ref().map(|input| &input.key),
            "renderer_available": self.pipeline.is_some(),
            "triangles": self.displayed.as_ref().map(|displayed| displayed.triangles),
            "bounds_mm": self.displayed.as_ref().map(|displayed| [
                [displayed.bounds.min.x, displayed.bounds.min.y, displayed.bounds.min.z],
                [displayed.bounds.max.x, displayed.bounds.max.y, displayed.bounds.max.z],
            ]),
            "camera": self.camera,
        })
    }

    /// Use existing library controls and the shared native viewport. Canvas input is local to
    /// this pane, consumes wheel scrolling, and cannot author library or project documents.
    fn show(&mut self, ui: &mut Ui, view: ViewId, input: Result<Input, String>, worker: &mut Worker) {
        match input {
            Ok(input) => self.select(Some(input)),
            Err(error) => {
                self.select(None);
                self.error = Some(error);
            }
        }
        if self.error.is_none()
            && self.ticket.is_none()
            && self.displayed.is_none()
            && !ui.is_sizing_pass()
            && let Some(input) = &self.input
        {
            match worker.start(ui.ctx(), view, input.clone(), self.pipeline.is_none()) {
                Ok(ticket) => self.ticket = ticket,
                Err(error) => self.error = Some(error),
            }
        }
        ui.push_id("3D model preview", |ui| {
            ui.horizontal(|ui| {
                for (label, action, handle) in [
                    ("−", "Zoom out 3D model preview", "zoom_out"),
                    ("+", "Zoom in 3D model preview", "zoom_in"),
                    ("Fit", "Fit 3D model preview", "fit"),
                ] {
                    let response = controls::named_button(ui, self.displayed.is_some(), label, format!("library:model_preview:{handle}"));
                    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, response.enabled(), action));
                    if response.on_hover_text(action).clicked() {
                        match handle {
                            "zoom_out" => self.camera.zoom_at(1.25, None),
                            "zoom_in" => self.camera.zoom_at(0.8, None),
                            _ => self.fit = true,
                        }
                    }
                }
            });
            let width = ui.available_width().max(1.0);
            let (rect, response) = ui.allocate_exact_size(vec2(width, (width * 0.8).clamp(180.0, 360.0)), Sense::drag());
            automation::publish(ui, &response, "library:model_preview:canvas");
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::GenericContainer, ui.is_enabled(), "3D model preview"));
            let tokens = Tokens::get();
            ui.painter().rect_filled(rect, 0, tokens.canvas);
            ui.painter().rect_stroke(rect, 0, Stroke::new(1.0, tokens.border), egui::StrokeKind::Inside);
            if let Some(displayed) = &self.displayed {
                if self.fit {
                    self.camera.fit_aspect(&displayed.bounds, f64::from(rect.width() / rect.height()));
                    self.camera.zoom_at(1.1, None);
                    self.fit = false;
                }
                if ui.is_enabled() {
                    let delta = response.drag_delta();
                    if response.dragged_by(PointerButton::Primary) {
                        self.camera.orbit(f64::from(delta.x), f64::from(delta.y));
                    } else if response.dragged_by(PointerButton::Middle) {
                        self.camera.pan(f64::from(delta.x), f64::from(delta.y), f64::from(rect.height()));
                    }
                    if response.hovered() {
                        let scroll = ui.input(|input| input.smooth_scroll_delta.y);
                        if scroll != 0.0 {
                            self.camera.zoom_at((-f64::from(scroll) * 0.003).exp(), None);
                            ui.input_mut(|input| {
                                input.smooth_scroll_delta = egui::Vec2::ZERO;
                            });
                        }
                    }
                }
                if let Some(pipeline) = &self.pipeline {
                    native_viewport::paint(ui, rect, &self.camera, &displayed.bounds, self.scene_key, &displayed.scene, pipeline);
                } else {
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        "3D renderer unavailable",
                        FontId::proportional(tokens.font_body),
                        tokens.text_dim,
                    );
                }
            } else {
                let message = if self.error.is_some() { "STEP preview unavailable" } else { "Loading STEP model…" };
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, message, FontId::proportional(tokens.font_body), tokens.text_dim);
            }
            if let Some(error) = &self.error {
                ui.colored_label(tokens.error, error);
                if self.input.is_some() && controls::named_button(ui, true, "Retry", "library:model_preview:retry").clicked() {
                    self.error = None;
                    self.ticket = None;
                    ui.ctx().request_repaint();
                }
            }
        });
    }
}

impl PcbApp {
    /// Capture only an available, unquarantined exact source record and its registered folder.
    /// Provenance locators are descriptive and are never treated as paths or fetched.
    fn model_preview_input(&self, view: ViewId) -> Result<Input, String> {
        let state = self.views.view(view).and_then(|view| view.library.as_ref()).ok_or("Library pane is unavailable.")?;
        self.model_preview_input_from_state(state)
    }

    /// Retire all completed work, publishing only when view, ticket, exact record and source
    /// location still match. A closed pane or a changed selection receives no old geometry.
    pub(crate) fn poll_model_previews(&mut self, ctx: &egui::Context) {
        let Some((view, ticket, input, result)) = self.model_preview_worker.poll() else { return };
        if let crate::Dialog::FootprintModel(draft) = &mut self.dialog
            && draft.preview.ticket == Some(ticket)
        {
            let current = draft.preview.input.clone();
            draft.preview.complete(ticket, &input, current.as_ref(), result);
            self.repaint_editors(ctx);
            return;
        }
        let current = self.model_preview_input(view).ok();
        if let Some(state) = self.views.view_mut(view).and_then(|view| view.library.as_mut()).map(|state| &mut state.model_preview) {
            state.complete(ticket, &input, current.as_ref(), result);
        }
        self.repaint_editors(ctx);
    }

    /// Draw a model selection using the same source capture that guards worker publication.
    pub(super) fn library_model_preview(&mut self, ui: &mut Ui, view: ViewId, state: &mut crate::library_workspace::State) {
        let input = self.model_preview_input_from_state(state);
        state.model_preview.show(ui, view, input, &mut self.model_preview_worker);
    }

    /// The Library workspace temporarily owns its state while drawing, so resolve that captured
    /// state directly rather than consulting the temporarily empty view slot. Part drafts
    /// outlive their project and can still resolve their bindings from installed libraries.
    fn model_preview_input_from_state(&self, state: &crate::library_workspace::State) -> Result<Input, String> {
        let (project, binding) = if let Some(id) = state.part_document {
            let doc = self.library_editors.parts.get(&id).ok_or("The part document closed.")?;
            let project = doc.project.filter(|id| self.session.project().is_some_and(|p| p.id() == *id));
            (project, Some(doc.preview_binding().ok_or("Select a package model.")?))
        } else {
            (state.project_id(), state.preview_binding.clone())
        };
        if let Some((model, footprint, alignment)) = binding {
            let key = Key { kind: pcbcraft_engine::library::sources::Kind::Model, library: model.library, id: model.id, revision: model.revision };
            let draft = self.draft_catalog(project);
            let catalog = draft.as_deref().unwrap_or_else(|| self.session.libraries());
            let record = catalog.item(&key)?.model().ok_or("Model unavailable.")?;
            let footprint = catalog.footprint(&footprint.library, &footprint.id, footprint.revision).ok_or("Package footprint unavailable.")?;
            return self.package_input(project, key, record, Some(PackagePreview { footprint, alignment }));
        }
        if let Some(id) = state.project_id() {
            let key = state.selected_key().ok_or("Choose a project model.")?;
            let inventory = self.project_library_inventory()?;
            let key = match inventory.imported_part(key) {
                Some(part) => match part.models.as_slice() {
                    [only] => only,
                    _ => return Err("Choose a project model.".into()),
                },
                None => key,
            };
            let record = inventory.item(key).and_then(|item| item.model()).ok_or("Project model unavailable.")?;
            return self.package_input(Some(id), key.clone(), record, None);
        }
        let (source, key) = state.model_selection().ok_or("Choose a saved model in a library folder.")?;
        if self.session.libraries().conflicting(key) {
            return Err("This model revision is quarantined because its content conflicts.".into());
        }
        let record = self
            .session
            .libraries()
            .source_items(source)
            .iter()
            .find(|item| &item.key == key)
            .and_then(|item| item.model())
            .ok_or("The selected model revision is unavailable.")?;
        if source == "bundled-basic-components" {
            return self.package_input(None, key.clone(), record, None);
        }
        let root = self
            .library_sources
            .registered
            .iter()
            .find(|registration| &registration.source == source)
            .map(|registration| PathBuf::from(&registration.path))
            .ok_or("The selected library has no local geometry folder.")?;
        Ok(Input { embedded: None, source: source.clone(), root, key: key.clone(), record, package: None })
    }

    pub(crate) fn footprint_model_preview(
        &mut self,
        ui: &mut Ui,
        state: &mut State,
        (owner, key): (Option<uuid::Uuid>, Key),
        record: Arc<ModelRecord>,
        footprint: Arc<pcbcraft_engine::board::definition::FootprintDefinition>,
        alignment: Option<pcbcraft_engine::library::parts::Alignment>,
    ) {
        let input = self.package_input(owner, key, record, Some(PackagePreview { footprint, alignment }));
        state.show(ui, self.views.active.id(), input, &mut self.model_preview_worker);
    }

    fn package_input(
        &self,
        project: Option<uuid::Uuid>,
        key: Key,
        record: Arc<ModelRecord>,
        package: Option<PackagePreview>,
    ) -> Result<Input, String> {
        if let Some(id) = project {
            let snapshot = self.session.project().filter(|p| p.id() == id).ok_or("Project changed.")?;
            if let Some(bytes) = snapshot.embedded_model_bytes(&record).or_else(|| snapshot.linked_step_bytes(&record)) {
                return Ok(Input { source: format!("project:{id}"), root: PathBuf::new(), embedded: Some(bytes), key, record, package });
            }
        }
        let catalog = self.session.libraries();
        let builtin = "bundled-basic-components";
        if catalog.source_items(builtin).iter().any(|i| i.key == key && i.model().as_ref() == Some(&record)) {
            let bytes = pcbcraft_engine::library::bundled_model_bytes(&record).ok_or("Bundled model data unavailable.")?;
            return Ok(Input { source: builtin.into(), root: PathBuf::new(), embedded: Some(bytes), key, record, package });
        }
        let registration = self
            .library_sources
            .registered
            .iter()
            .find(|r| catalog.source_items(&r.source).iter().any(|item| item.key == key && item.model().as_ref() == Some(&record)))
            .ok_or("Open the model’s folder library to preview this package.")?;
        Ok(Input { source: registration.source.clone(), root: PathBuf::from(&registration.path), embedded: None, key, record, package })
    }
}
