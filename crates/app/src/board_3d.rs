//! The 3D board view: a floating card that draws the addressed board's solid through an
//! orthographic camera. Keys 1 to 6 and 0 pick the named views while the pointer is over it;
//! dragging orbits, a secondary or middle drag pans and scrolling zooms. It reads the project
//! only: nothing here edits the board, makes an undo step or is saved.
use egui::{PointerButton, Rect, Sense, TextureHandle, TextureOptions, Ui, Vec2};
use pcbcraft_board_3d::{Camera, NamedView, Scene, Thickness};
use pcbcraft_chrome::{properties, shell, units, workspace};
use pcbcraft_engine::{Session, board::view::BoardTarget};

/// The viewport's height as a share of the card width.
const ASPECT: f32 = 0.7;
/// The zoom per scrolled point.
const ZOOM_PER_POINT: f64 = 1.002;

/// The scene built for one board revision, or why it could not be built.
struct Built {
    target: BoardTarget,
    revision: u64,
    scene: Result<Scene, String>,
}

/// What the current texture shows, so an unchanged frame reuses it.
#[derive(Clone, Copy, PartialEq)]
struct Drawn {
    target: BoardTarget,
    revision: u64,
    camera: Camera,
    size: [u32; 2],
}

/// Per-view 3D state: whether the card is open, the camera and the derived scene.
pub(super) struct View3d {
    pub(super) open: bool,
    collapsed: bool,
    pub(super) rect: Rect,
    /// Where the board image was drawn in the last frame, in points.
    pub(super) viewport: Rect,
    camera: Option<Camera>,
    /// A named view chosen with a button, fitted once the viewport size is known.
    pending: Option<NamedView>,
    built: Option<Built>,
    texture: Option<(Drawn, TextureHandle)>,
}

// `Rect` has no `Default`; a closed view starts with `Rect::NOTHING`, the value `ui` resets it to.
impl Default for View3d {
    fn default() -> Self {
        Self { open: false, collapsed: false, rect: Rect::NOTHING, viewport: Rect::NOTHING, camera: None, pending: None, built: None, texture: None }
    }
}

impl std::fmt::Debug for View3d {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("View3d").field("open", &self.open).field("camera", &self.camera).finish_non_exhaustive()
    }
}

impl View3d {
    /// Open or close the card. Closing drops the scene and texture; the camera is kept so the
    /// view returns where it was.
    pub(super) fn toggle(&mut self) {
        self.open = !self.open;
        self.collapsed = false;
        if !self.open {
            self.built = None;
            self.texture = None;
            self.rect = Rect::NOTHING;
        }
    }

    /// The camera the card draws through, once it has drawn a board.
    #[cfg(test)]
    pub(super) fn camera(&self) -> Option<&Camera> {
        self.camera.as_ref()
    }

    /// The scene for the board at the session's current revision, rebuilt after any edit or when
    /// the view addresses another board.
    fn scene(&mut self, session: &Session, target: BoardTarget) -> &Result<Scene, String> {
        let revision = session.revision();
        let current = self.built.as_ref().is_some_and(|built| built.target == target && built.revision == revision);
        if !current {
            if self.built.as_ref().is_some_and(|built| built.target != target) {
                self.camera = None;
            }
            self.built = None;
        }
        let built = self.built.get_or_insert_with(|| {
            let scene = session
                .project()
                .and_then(|project| project.board_view(target))
                .ok_or_else(|| "The board is not in this project".to_owned())
                .and_then(|board| Scene::board(board).map_err(|error| error.to_string()));
            Built { target, revision, scene }
        });
        &built.scene
    }

    /// Float the card inside `area` for the addressed board.
    pub(super) fn show(&mut self, ui: &Ui, area: Rect, session: &Session, target: Option<BoardTarget>, unit: units::Unit) {
        self.viewport = Rect::NOTHING;
        if !self.open {
            self.rect = Rect::NOTHING;
            return;
        }
        let mut close = false;
        let width = if area.width() < 600. { area.width() } else { 360. };
        let (rect, collapse) =
            workspace::floating_card_width(ui, ui.scope_id().with("board_3d"), "3D view", area, self.collapsed, true, width, |ui| {
                properties::inspector_body(ui);
                ui.horizontal_wrapped(|ui| {
                    for view in NamedView::ALL {
                        if pcbcraft_chrome::controls::button(ui, label(view))
                            .on_hover_text(format!("{} view ({})", label(view), view.key()))
                            .clicked()
                        {
                            self.pending = Some(view);
                        }
                    }
                    if pcbcraft_chrome::controls::button(ui, "Close").clicked() {
                        close = true;
                    }
                });
                let Some(target) = target else {
                    ui.label(shell::dim("No board in this view"));
                    return;
                };
                self.viewport(ui, session, target, unit);
            });
        self.rect = rect;
        if collapse {
            self.collapsed = !self.collapsed;
        }
        if close {
            self.toggle();
        }
    }

    /// Draw the board through the card's camera, applying view keys, wheel zoom and drags
    /// only while the pointer is over the image.
    fn viewport(&mut self, ui: &mut Ui, session: &Session, target: BoardTarget, unit: units::Unit) {
        let width = ui.available_width().max(1.);
        let size_points = Vec2::new(width, (width * ASPECT).round());
        let (rect, response) = ui.allocate_exact_size(size_points, Sense::click_and_drag());
        self.viewport = rect;
        let scale = ui.ctx().pixels_per_point();
        let size = [size_points.x, size_points.y].map(|side| ((side * scale).round() as u32).clamp(1, pcbcraft_board_3d::render::MAX_SIDE));
        let (bounds, thickness) = match self.scene(session, target) {
            Ok(scene) => (scene.bounds(), scene.thickness()),
            Err(error) => {
                let error = error.clone();
                ui.painter().rect_filled(rect, 0., egui::Color32::from_rgb(38, 41, 46));
                ui.label(shell::dim(format!("Cannot show the board in 3D: {error}")));
                return;
            }
        };
        let camera = self.camera.get_or_insert_with(|| Camera::named(NamedView::Iso, &bounds, size));
        if let Some(view) = self.pending.take() {
            *camera = Camera::named(view, &bounds, size);
        }
        if response.hovered() {
            let picked = NamedView::ALL.into_iter().find(|view| ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, key(*view))));
            if let Some(view) = picked {
                *camera = Camera::named(view, &bounds, size);
            }
            let scroll = ui.ctx().input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.
                && let Some(pointer) = response.hover_pos()
            {
                let about = (pointer - rect.min) * scale;
                camera.zoom(ZOOM_PER_POINT.powf(f64::from(scroll)), [f64::from(about.x), f64::from(about.y)], size);
                // Consume the wheel so the canvas below does not zoom as well.
                ui.ctx().input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
            }
        }
        let delta = response.drag_delta() * scale;
        let delta = [f64::from(delta.x), f64::from(delta.y)];
        if response.dragged_by(PointerButton::Primary) {
            camera.orbit(delta);
        } else if response.dragged_by(PointerButton::Secondary) || response.dragged_by(PointerButton::Middle) {
            camera.pan(delta);
        }
        let drawn = Drawn { target, revision: session.revision(), camera: *camera, size };
        if self.texture.as_ref().is_none_or(|(last, _)| *last != drawn) {
            let image = match &self.built {
                Some(Built { scene: Ok(scene), .. }) => pcbcraft_board_3d::render(scene, &drawn.camera, size),
                _ => return,
            };
            match image {
                Ok(image) => {
                    let pixels = egui::ColorImage::from_rgba_unmultiplied([image.width() as usize, image.height() as usize], image.rgba());
                    let texture = match self.texture.take() {
                        Some((_, mut texture)) => {
                            texture.set(pixels, TextureOptions::NEAREST);
                            texture
                        }
                        None => ui.ctx().load_texture("board_3d", pixels, TextureOptions::NEAREST),
                    };
                    self.texture = Some((drawn, texture));
                }
                Err(error) => {
                    ui.label(shell::dim(error.to_string()));
                    return;
                }
            }
        }
        if let Some((_, texture)) = &self.texture {
            ui.painter().image(texture.id(), rect, Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(1., 1.)), egui::Color32::WHITE);
        }
        let view = self.camera.and_then(|camera| camera.named_view()).map_or("Custom", label);
        let thickness = match thickness {
            Thickness::SpecifiedFinishedNm(nm) => units::label(nm, unit),
            Thickness::NominalFallback => format!("{} nominal", units::label(thickness.nm(), unit)),
        };
        ui.label(shell::dim(format!("{view} · board {thickness} thick")));
        ui.label(shell::dim("1–6, 0 views · drag orbit · right-drag pan · scroll zoom"));
    }
}

/// The button label of a named view.
fn label(view: NamedView) -> &'static str {
    match view {
        NamedView::Top => "Top",
        NamedView::Bottom => "Bottom",
        NamedView::Front => "Front",
        NamedView::Back => "Back",
        NamedView::Left => "Left",
        NamedView::Right => "Right",
        NamedView::Iso => "Iso",
    }
}

/// The key that picks a named view.
fn key(view: NamedView) -> egui::Key {
    match view {
        NamedView::Top => egui::Key::Num1,
        NamedView::Bottom => egui::Key::Num2,
        NamedView::Front => egui::Key::Num3,
        NamedView::Back => egui::Key::Num4,
        NamedView::Left => egui::Key::Num5,
        NamedView::Right => egui::Key::Num6,
        NamedView::Iso => egui::Key::Num0,
    }
}
