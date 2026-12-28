#[cfg(target_arch = "wasm32")]
#[path = "browser.rs"]
mod browser;
#[cfg(not(target_arch = "wasm32"))]
use super::{components::Bodies, enclosure, gpu, pick, raytrace};
#[cfg(target_arch = "wasm32")]
use super::{components::Bodies, gpu};
use crate::{Dialog, PcbApp, ViewId, editor_layout::HostId, editor_windows};
use eframe::egui_wgpu::RenderState;
use egui::{Context, Rect, Ui};
use pcbcraft_board_solid::Thickness;
#[cfg(not(target_arch = "wasm32"))]
use pcbcraft_board_solid::enclosure::{Placement as StepPlacement, Preview};
use pcbcraft_chrome::{
    Tokens, canvas_navigation,
    render_workspace::{self as chrome, Drag, ViewAction, Visibility},
    workspace::{self, Placement, RibbonTool, ToolIcon},
};
use pcbcraft_engine::{
    Project, Session,
    board::{fill::Fill, view::BoardTarget},
};
use solidcraft_viewport::{Camera, StandardView, vec::Bounds};
use solidcraft_viewport_gpu::view::{GpuScene, SceneSlot};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};
use uuid::Uuid;
#[cfg(not(target_arch = "wasm32"))]
use {egui::emath::GuiRounding, pcbcraft_engine::board::view::BoardView, std::time::Instant};

#[cfg(all(feature = "performance-harness", not(target_arch = "wasm32")))]
pub(crate) mod bench;

#[cfg(not(target_arch = "wasm32"))]
fn next_scene() -> u64 {
    static NEXT_SCENE: AtomicU64 = AtomicU64::new(1);
    NEXT_SCENE.fetch_add(1, Ordering::Relaxed)
}

/// Identity of a temporary STEP enclosure import: bound to the pane, board target, project
/// opening, and enclosure scene slot, independent of document edits, layer visibility, pours,
/// or swatch changes.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg(not(target_arch = "wasm32"))]
pub(super) struct EnclosureRequest {
    pub(super) view: ViewId,
    pub(super) target: BoardTarget,
    pub(super) root_revision: u64,
    pub(super) scene: u64,
}

/// A job may publish only to the original view, board and immutable project revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub(super) struct Request {
    #[cfg_attr(target_arch = "wasm32", serde(skip))]
    pub(super) view: ViewId,
    pub(super) target: BoardTarget,
    pub(super) revision: u64,
    pub(super) net_inspected: bool,
    pub(super) fill_generation: Option<u64>,
    pub(super) library_generation: u64,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) scene: u64,
    pub(super) color_generation: u64,
    pub(super) visible_layers: u128,
    pub(super) visibility: Visibility,
}

impl Request {
    /// A pour can finish or be removed without changing the authored revision.
    fn source_is_current(self, session: &Session) -> bool {
        self.revision == session.revision()
            && self.library_generation == session.libraries().generation()
            && self.fill_generation
                == ((self.visibility.pours || self.net_inspected)
                    .then(|| session.project()?.board_view(self.target)?.completed_zone_fill().map(|(generation, _)| generation))
                    .flatten())
    }
}

#[derive(Clone)]
pub(super) struct SceneInput {
    pub(super) project: Arc<Project>,
    #[cfg(not(target_arch = "wasm32"))]
    catalog: Arc<pcbcraft_engine::library::sources::Catalog>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) bodies: Option<Arc<Bodies>>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) enclosure: Option<Arc<Preview>>,
    pub(super) fill: Option<Arc<Fill>>,
    pub(super) colors: Arc<super::scene::Colors>,
}

/// Report background work to its pane, including when the host is a detached window.
#[derive(Clone)]
pub(super) struct Progress {
    ctx: Context,
    host: HostId,
    message: Arc<Mutex<&'static str>>,
}

impl Progress {
    pub(super) fn new(ctx: &Context, host: HostId, message: &'static str) -> Self {
        Self { ctx: ctx.clone(), host, message: Arc::new(Mutex::new(message)) }
    }

    pub(super) fn report(&self, message: &'static str) {
        if let Ok(mut current) = self.message.lock() {
            *current = message;
        }
        self.repaint();
    }

    pub(super) fn message(&self) -> Option<&'static str> {
        self.message.lock().ok().map(|message| *message)
    }

    pub(super) fn repaint(&self) {
        self.ctx.request_repaint_of(editor_windows::viewport(self.host));
        self.ctx.request_repaint_of(egui::ViewportId::ROOT);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
struct FrameSource {
    inspection: super::inspection::Inspection,
    project: Arc<Project>,
    request: Request,
    openings: Arc<pick::Openings>,
    /// The STEP reference drawn opaque in this frame, which hides the parts behind it.
    reference: Option<Arc<Preview>>,
}

struct Mesh {
    #[cfg(not(target_arch = "wasm32"))]
    source: FrameSource,
    #[cfg(target_arch = "wasm32")]
    skipped: bool,
    #[cfg(target_arch = "wasm32")]
    net_applied: bool,
    #[cfg(not(target_arch = "wasm32"))]
    bodies: Option<Arc<Bodies>>,
    bounds: Bounds,
    /// The substrate's box before centring, whose centre is the scene origin.
    #[cfg(not(target_arch = "wasm32"))]
    stock: Bounds,
    thickness: Thickness,
    scene: GpuScene,
}

#[derive(Default)]
pub(crate) struct State {
    #[cfg(target_arch = "wasm32")]
    skipped: bool,
    #[cfg(target_arch = "wasm32")]
    net_applied: bool,
    #[cfg(not(target_arch = "wasm32"))]
    bodies: Option<Arc<Bodies>>,
    /// The immutable project snapshot and presentation request that produced the displayed mesh
    /// (including partial frames while component loading or replacement work is under way).
    #[cfg(not(target_arch = "wasm32"))]
    frame_source: Option<FrameSource>,
    #[cfg(not(target_arch = "wasm32"))]
    copper_pass: pick::CopperPass,
    target: Option<BoardTarget>,
    layers: Option<BTreeSet<Uuid>>,
    surface_layers: BTreeSet<Uuid>,
    visibility: Visibility,
    use_layout_copper: bool,
    inspection: super::inspection::Inspection,
    inspector: super::inspection::Picker,
    explicit_layers: BTreeSet<Uuid>,
    colors: Arc<super::scene::Colors>,
    color_generation: u64,
    filters_collapsed: bool,
    layers_collapsed: bool,
    browser_collapsed: bool,
    models_collapsed: bool,
    /// The Models panel is hidden until **Check models** opens it, and Close hides it again.
    models_open: bool,
    request: Option<Request>,
    displayed: Option<Request>,
    mesh: Option<(Bounds, Thickness, SceneSlot)>,
    /// The displayed substrate's box before centring, for picking and highlighting parts.
    #[cfg(not(target_arch = "wasm32"))]
    stock: Bounds,
    /// Parts to frame on the next paint that shows them. A partial preview may omit them.
    frame: Option<BTreeSet<u64>>,
    /// A missed zoom is transient pane feedback, not a failure of the displayed preview.
    zoom_notice: Option<(f64, &'static str)>,
    empty: bool,
    error: Option<String>,
    pipeline: Option<gpu::Pipeline>,
    key: u64,
    camera: Camera,
    pub(crate) canvas_rect: Option<Rect>,
    pub(crate) cards: Option<[Rect; 5]>,
    fit: bool,
    partial_fit: Option<Camera>,
    compass_drag: Drag,
    #[cfg(not(target_arch = "wasm32"))]
    trace: LiveTrace,
    #[cfg(not(target_arch = "wasm32"))]
    opening: Option<(u64, Option<Uuid>)>,
    #[cfg(not(target_arch = "wasm32"))]
    scene: u64,
    #[cfg(not(target_arch = "wasm32"))]
    enclosure: Option<Arc<Preview>>,
    #[cfg(not(target_arch = "wasm32"))]
    enclosure_error: Option<String>,
    /// The last settled import, not necessarily the source on screen (a refusal keeps it).
    #[cfg(not(target_arch = "wasm32"))]
    enclosure_result_id: Option<u64>,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct LiveTrace {
    enabled: bool,
    pose: Option<(raytrace::Pose, Instant)>,
    submitted: Option<raytrace::Pose>,
    navigating: bool,
    pending: bool,
    texture: Option<egui::TextureHandle>,
    error: Option<String>,
}

#[cfg(not(target_arch = "wasm32"))]
impl LiveTrace {
    const SETTLE: Duration = Duration::from_millis(650);

    fn clear_frames(&mut self) {
        *self = Self { enabled: self.enabled, ..Self::default() };
    }

    fn observe(&mut self, pose: raytrace::Pose, navigating: bool, now: Instant) -> bool {
        if self.pose.is_some_and(|(previous, _)| previous == pose) && self.navigating == navigating {
            return false;
        }
        self.pose = Some((pose, now));
        self.navigating = navigating;
        self.submitted = None;
        self.texture = None;
        true
    }

    /// Return the outstanding wait for a new pose. An active drag has no deadline until release.
    fn settle_remaining(&self, now: Instant) -> Option<Duration> {
        let (pose, changed_at) = self.pose?;
        if self.navigating || self.pending || self.submitted == Some(pose) {
            return None;
        }
        Some(Self::SETTLE.saturating_sub(now.saturating_duration_since(changed_at)))
    }
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenderState").field("target", &self.target).field("request", &self.request).finish_non_exhaustive()
    }
}

impl State {
    /// Address the board rendered in this pane, including when no PCB Layout pane is open.
    pub(crate) fn target(&self) -> Option<BoardTarget> {
        self.target
    }

    /// Snapshot of the orbit camera once preview geometry is available: `(target, yaw, pitch, distance)`.
    pub(crate) fn camera_snapshot(&self) -> Option<([f64; 3], f64, f64, f64)> {
        self.mesh
            .as_ref()
            .map(|_| ([self.camera.target.x, self.camera.target.y, self.camera.target.z], self.camera.yaw, self.camera.pitch, self.camera.distance))
    }

    /// Painted 3D canvas rectangle once preview geometry is available.
    pub(crate) fn mesh_ready_rect(&self) -> Option<Rect> {
        self.mesh.is_some().then_some(self.canvas_rect).flatten()
    }

    /// Preserve the pose at selection time so later user navigation takes priority.
    pub(crate) fn reveal_camera(&self) -> Camera {
        self.camera
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn cancel_reveal(&self) -> bool {
        self.fit || self.frame.is_some() || self.error.is_some()
    }

    /// Only a completed frame for the current board and fill can confirm net emphasis.
    pub(crate) fn preview_current(&self, session: &Session) -> bool {
        self.displayed == self.request && self.displayed.is_some_and(|frame| frame.source_is_current(session))
    }

    /// Match the live probe against the last accepted frame. A pending replacement must
    /// never inherit success or failure from the previous net.
    fn net_emphasis(&self, requested: Option<usize>, session: &Session) -> super::inspection::NetEmphasis {
        use super::inspection::NetEmphasis;
        let Some(net) = requested else { return NetEmphasis::Off };
        if self.colors.1.net != Some(net) {
            return NetEmphasis::Pending;
        }
        if self.error.is_some() {
            return NetEmphasis::Unavailable;
        }
        if !self.preview_current(session) {
            return NetEmphasis::Pending;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let applied = self.frame_source.as_ref().is_some_and(|source| source.inspection.net == Some(net));
        #[cfg(target_arch = "wasm32")]
        let applied = self.net_applied;
        if applied { NetEmphasis::Applied } else { NetEmphasis::Unavailable }
    }

    /// Show the copper color applied through this pane's layer picker.
    pub(crate) fn show_layout_copper_colors(&mut self) {
        self.use_layout_copper = true;
    }

    /// Copy the board and camera into another pane with independent input and GPU resources.
    pub(crate) fn fork(&self) -> Self {
        Self {
            target: self.target,
            layers: self.layers.clone(),
            inspection: self.inspection.clone(),
            explicit_layers: self.explicit_layers.clone(),
            surface_layers: self.surface_layers.clone(),
            visibility: self.visibility,
            use_layout_copper: self.use_layout_copper,
            filters_collapsed: self.filters_collapsed,
            layers_collapsed: self.layers_collapsed,
            browser_collapsed: self.browser_collapsed,
            models_collapsed: self.models_collapsed,
            models_open: self.models_open,
            camera: self.camera,
            fit: self.fit,
            #[cfg(not(target_arch = "wasm32"))]
            opening: self.opening,
            #[cfg(not(target_arch = "wasm32"))]
            scene: next_scene(),
            ..Self::default()
        }
    }

    /// Preserve presentation set before the first board exists. A board switch
    /// starts with the new board's default camera and geometry filters.
    fn set_target(&mut self, target: BoardTarget) {
        let previous = self.target.replace(target);
        if previous != Some(target) {
            self.layers = None;
            self.inspector = Default::default();
            self.explicit_layers.clear();
            self.surface_layers.clear();
            self.request = None;
            self.displayed = None;
            self.mesh = None;
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.bodies = None;
                self.frame_source = None;
                self.stock = Bounds::EMPTY;
            }
            self.frame = None;
            self.partial_fit = None;
            self.error = None;
            #[cfg(not(target_arch = "wasm32"))]
            self.replace_enclosure(None);
            if previous.is_some() {
                self.inspection = Default::default();
                self.visibility = Visibility::default();
                self.camera = Camera::default();
            }
            self.fit();
        } else if self.error.take().is_some() {
            self.request = None;
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn enclosure_request(&self, view: ViewId) -> Option<EnclosureRequest> {
        Some(EnclosureRequest { view, target: self.target?, root_revision: self.opening?.0, scene: self.scene })
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn replace_enclosure(&mut self, preview: Option<Arc<Preview>>) {
        self.enclosure = preview;
        self.enclosure_error = None;
        self.enclosure_result_id = None;
        // A pane id can survive closing and reopening the workspace. Never reuse its old cache entry.
        self.scene = next_scene();
        self.frame = None;
        self.frame_source = None;
        self.bodies = None;
        self.stock = Bounds::EMPTY;
        self.mesh = None;
        self.displayed = None;
        self.partial_fit = None;
        self.request = None;
        self.trace.clear_frames();
        self.fit();
    }

    /// Clear a transient reference when the editor opens or creates a different project.
    #[cfg(not(target_arch = "wasm32"))]
    fn sync_opening(&mut self, session: &Session) -> bool {
        // Undoable replacements can change the project without changing the history root.
        let opening = (session.history_root_revision(), session.project().map(Project::id));
        let has_reference = self.enclosure.is_some() || self.enclosure_error.is_some();
        let board_missing = has_reference && self.target.and_then(|target| session.project()?.board_view(target)).is_none();
        if self.opening != Some(opening) || board_missing {
            if self.opening.replace(opening).is_some() || has_reference {
                self.replace_enclosure(None);
            } else {
                self.scene = next_scene();
            }
            true
        } else {
            false
        }
    }

    /// Change one row without changing another layer, the filters, or the camera.
    fn set_layer(&mut self, layer: Option<Uuid>, visible: bool) {
        let changed = if let Some(layer) = layer {
            self.explicit_layers.insert(layer);
            let layers = self.layers.get_or_insert_default();
            if visible { layers.insert(layer) } else { layers.remove(&layer) }
        } else {
            std::mem::replace(&mut self.visibility.substrate, visible) != visible
        };
        self.invalidate_scene_if(changed);
    }

    fn toggle_layer(&mut self, layer: Option<Uuid>) {
        let visible = layer.map_or(self.visibility.substrate, |id| self.layers.as_ref().is_some_and(|layers| layers.contains(&id)));
        self.set_layer(layer, !visible);
    }

    /// Refresh surface IDs and reveal inner copper during probing unless the user set its visibility.
    fn sync_layers(&mut self, catalog: &[pcbcraft_engine::board::setup::Layer]) {
        use pcbcraft_engine::board::setup::LayerPurpose;
        self.surface_layers = catalog.iter().filter(|layer| layer.purpose != LayerPurpose::Copper).map(|layer| layer.id).collect();
        self.layers
            .get_or_insert_with(|| catalog.iter().filter(|layer| layer.side.is_some()).map(|layer| layer.id).collect())
            .retain(|id| catalog.iter().any(|layer| layer.id == *id));
        self.inspection.layers.retain(|id, _| catalog.iter().any(|layer| layer.id == *id));
        if let Some(layers) = &mut self.layers {
            for layer in catalog.iter().filter(|l| l.side.is_none() && l.purpose == LayerPurpose::Copper && !self.explicit_layers.contains(&l.id)) {
                if self.inspection.net.is_some() {
                    layers.insert(layer.id);
                } else {
                    layers.remove(&layer.id);
                }
            }
        }
    }

    fn invalidate_scene_if(&mut self, changed: bool) {
        if changed {
            self.invalidate_scene();
        }
    }

    fn orient(&mut self, orientation: StandardView) {
        let previous = self.camera;
        self.camera.set_view(orientation);
        if previous != self.camera {
            #[cfg(not(target_arch = "wasm32"))]
            self.trace.clear_frames();
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn orientation(&self) -> Option<&'static str> {
        let mut iso = self.camera;
        iso.set_view(StandardView::Iso);
        if iso == self.camera {
            return Some("isometric");
        }
        self.camera.aligned_standard_view(1e-5).map(|view| match view {
            StandardView::Iso => "isometric",
            StandardView::Top => "top",
            StandardView::Bottom => "bottom",
            StandardView::Front => "front",
            StandardView::Back => "back",
            StandardView::Left => "left",
            StandardView::Right => "right",
        })
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn set_visibility(&mut self, filter: &str, visible: bool) -> Result<(), String> {
        let value = match filter {
            "substrate" => &mut self.visibility.substrate,
            "tracks" => &mut self.visibility.tracks,
            "pours" => &mut self.visibility.pours,
            "smd" => &mut self.visibility.smd,
            "through_hole" => &mut self.visibility.through_hole,
            "vias" => &mut self.visibility.vias,
            "components" => &mut self.visibility.components,
            "plating" => &mut self.visibility.plating,
            "layout_copper_colors" => &mut self.use_layout_copper,
            _ => return Err("Unknown 3D visibility filter.".into()),
        };
        let changed = std::mem::replace(value, visible) != visible;
        self.invalidate_scene_if(changed);
        Ok(())
    }

    /// Collapse or expand one card: `browser`, `layers`, `visibility_filters` or `models`.
    /// Any other name is refused without changing a card.
    #[cfg(not(target_arch = "wasm32"))]
    fn set_card(&mut self, card: &str, collapsed: bool) -> Result<(), String> {
        let value = match card {
            "browser" => &mut self.browser_collapsed,
            "layers" => &mut self.layers_collapsed,
            "visibility_filters" => &mut self.filters_collapsed,
            "models" => &mut self.models_collapsed,
            _ => return Err("Unknown 3D Render card.".into()),
        };
        *value = collapsed;
        Ok(())
    }

    /// Invalidate pending work while keeping the last frame visible on this board.
    fn invalidate_scene(&mut self) {
        self.request = None;
        self.error = None;
        #[cfg(not(target_arch = "wasm32"))]
        self.trace.clear_frames();
    }

    /// Fit the displayed board on the next paint with the pane's current aspect ratio.
    pub(crate) fn fit(&mut self) {
        self.fit = true;
        self.frame = None;
        self.zoom_notice = None;
        #[cfg(not(target_arch = "wasm32"))]
        self.trace.clear_frames();
    }

    /// The displayed substrate's box in the scene frame, once a board is displayed.
    #[cfg(not(target_arch = "wasm32"))]
    fn substrate(&self) -> Option<Bounds> {
        let center = self.stock.center();
        (self.mesh.is_some() && !self.stock.is_empty()).then(|| Bounds { min: self.stock.min - center, max: self.stock.max - center })
    }

    /// The immutable board view and presentation of the frame currently on screen.
    #[cfg(not(target_arch = "wasm32"))]
    fn displayed_frame(&self) -> Option<(BoardView<'_>, &FrameSource)> {
        let source = self.frame_source.as_ref()?;
        Some((source.project.board_view(source.request.target)?, source))
    }

    /// The footprint whose displayed part is under `pointer` on `canvas`, seen through this
    /// pane's camera. Uses the displayed frame's snapshot, layer visibility and visibility
    /// filters so picking matches what is on screen, including during partial frames and
    /// replacement rebuilds. The substrate hides what is behind it unless it is hidden itself, and
    /// so does an opaque STEP reference; one faded by net inspection is picked through.
    #[cfg(not(target_arch = "wasm32"))]
    fn pick_at(&self, canvas: Rect, pointer: egui::Pos2) -> Option<u64> {
        let substrate = self.substrate()?;
        let (board, source) = self.displayed_frame()?;
        let frame = source.request;
        let (origin, direction) = self.camera.ray(
            f64::from(pointer.x - canvas.left()),
            f64::from(pointer.y - canvas.top()),
            f64::from(canvas.width()),
            f64::from(canvas.height()),
        );
        let bodied = self.bodies.as_deref().map(Bodies::footprints).unwrap_or_default();
        let unbodied: BTreeSet<String> =
            board.footprint_ids().filter(|id| pick::footprint_number(id).is_some_and(|footprint| !bodied.contains(&footprint))).collect();
        let pads = pick::pad_faces(board, &self.stock, self.copper_pass, frame.visible_layers, frame.visibility, &source.inspection, &unbodied);
        let reference =
            source.reference.as_ref().and_then(|reference| super::scene::enclosure_distance(reference, self.stock.center(), origin, direction));
        pick::pick(
            origin,
            direction,
            self.bodies.as_deref(),
            &pads,
            (frame.visibility.substrate && source.inspection.color(super::inspection::Tag::Substrate, None, [255; 4], None)[3] != 0)
                .then_some(&substrate),
            reference,
            &source.openings,
        )
    }

    /// The box around each of `footprints` as displayed: its bodies, or its visible lands
    /// without one, resolved from the displayed frame's snapshot and presentation.
    /// Avoids board geometry resolution when every highlighted footprint already has a body, and
    /// resolves only unbodied highlighted footprints otherwise.
    #[cfg(not(target_arch = "wasm32"))]
    fn selection_boxes(&self, footprints: &BTreeSet<u64>) -> Vec<Bounds> {
        if footprints.is_empty() || self.substrate().is_none() {
            return Vec::new();
        }
        let mut missing = BTreeSet::new();
        let mut boxes = Vec::with_capacity(footprints.len());
        for &footprint in footprints {
            let bounds = self.bodies.as_deref().map_or(Bounds::EMPTY, |bodies| bodies.footprint_bounds(footprint));
            if !bounds.is_empty() {
                boxes.push(bounds);
            } else {
                missing.insert(pick::footprint_id(footprint));
            }
        }
        if missing.is_empty() {
            return boxes;
        }
        let Some((board, source)) = self.displayed_frame() else { return boxes };
        let frame = source.request;
        let pads = pick::pad_faces(board, &self.stock, self.copper_pass, frame.visible_layers, frame.visibility, &source.inspection, &missing);
        pick::footprint_boxes(self.bodies.as_deref(), &pads, footprints)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn selection_frame(&self, highlight: &BTreeSet<u64>) -> Option<Bounds> {
        let bounds = pick::union(&self.selection_boxes(highlight));
        (!bounds.is_empty()).then_some(bounds)
    }

    /// The worker repaints on the next upload. Wait for it rather than losing a zoom
    /// during import, but don't let a missing part trigger a surprise zoom on a later edit.
    #[cfg(not(target_arch = "wasm32"))]
    fn take_selection_frame(&mut self, can_fit: bool) -> Result<Option<Bounds>, &'static str> {
        let Some(parts) = &self.frame else { return Ok(None) };
        if let Some(bounds) = self.selection_frame(parts) {
            if !can_fit {
                return Ok(None);
            }
            self.frame = None;
            return Ok(Some(bounds));
        }
        if self.displayed.is_none() && self.error.is_none() {
            return Ok(None);
        }
        self.frame = None;
        Err("Cannot zoom: selection no longer visible")
    }

    /// Describe the temporary STEP reference to live clients: the shown source and its placed
    /// box in board/1 nanometres, any import still running for this pane, and the last refusal.
    /// A refused import leaves an earlier reference shown, so `error` and `source` can both be set.
    #[cfg(not(target_arch = "wasm32"))]
    fn inspect_enclosure(&self, pending: Option<&enclosure::Job>) -> serde_json::Value {
        let shown = self.enclosure.as_deref();
        serde_json::json!({
            "source": shown.map(|preview| &preview.source),
            "occurrences": shown.map(|preview| preview.occurrences.len()),
            "bounds": shown.map(|preview| serde_json::json!({"min_nm":preview.bounds.min_nm,"max_nm":preview.bounds.max_nm})),
            "request_id": pending.map(|job| job.id).or(self.enclosure_result_id),
            "pending": pending.is_some(),
            "progress": pending.and_then(|job| job.progress.message()),
            "error": self.enclosure_error,
        })
    }

    /// Describe this read-only presentation to live clients.
    #[cfg(not(target_arch = "wasm32"))]
    fn inspect(&self, progress: Option<&str>, pending_step: Option<&enclosure::Job>) -> serde_json::Value {
        serde_json::json!({
            "board": self.target,
            "isolated_layer": self.layers.as_ref().filter(|layers| !self.visibility.substrate && layers.len() == 1).and_then(BTreeSet::first).filter(|id| !self.surface_layers.contains(id)),
            "visible_copper_layers": self.layers.as_ref().map(|layers| layers.difference(&self.surface_layers).collect::<Vec<_>>()),
            "visible_surface_layers": self.layers.as_ref().map(|layers| layers.intersection(&self.surface_layers).collect::<Vec<_>>()),
            "visibility": self.visibility,
            "inspection":self.inspection,
            "layout_copper_colors": self.use_layout_copper,
            "orientation": self.orientation(),
            "cards_collapsed": {"browser":self.browser_collapsed,"layers":self.layers_collapsed,"visibility_filters":self.filters_collapsed,"models":self.models_collapsed},
            "models_open": self.models_open,
            "status": if self.error.is_some() {"error"} else if self.mesh.is_some() && self.request.is_some() && self.displayed == self.request {"ready"} else if self.target.is_some() {"building"} else {"empty"},
            "error": self.error,
            "thickness_nm": self.mesh.as_ref().map(|(_, thickness, _)| thickness.nm()),
            "ray_tracing": if !self.trace.enabled {"off"} else if self.inspection.active() {"paused"} else if self.trace.error.is_some() {"error"} else if self.trace.pending {"rendering"} else if self.trace.texture.is_none() {"settling"} else {"ready"},
            "ray_tracing_error": self.trace.error,
            "ray_tracing_progress": progress,
            "step_reference": self.inspect_enclosure(pending_step),
        })
    }
}

#[derive(Debug)]
pub(crate) struct Browse {
    view: ViewId,
    host: HostId,
    root_revision: u64,
    selected: Option<BoardTarget>,
}

type Built = Result<(Mesh, Option<gpu::Pipeline>), String>;

struct PreviewJob {
    request: Request,
    receiver: mpsc::Receiver<(Built, Option<gpu::PreviewCache>)>,
    partial: mpsc::Receiver<(Mesh, Option<gpu::Pipeline>)>,
    progress: Progress,
}

/// Maximum number of cancelled STEP file-read threads allowed to remain blocked in OS I/O
/// while another pane previews an unrelated file. Matches `project_files::abandon::MAX_STALLED`.
/// Abandoned readers never enter STEP decoding or tessellation if OS I/O later returns.
#[cfg(not(target_arch = "wasm32"))]
const MAX_STALLED_STEP_READS: usize = 4;

/// Serialize mesh generation and initial shader compilation across panes. Closing a pane
/// discards its result and does not queue more workers behind the abandoned computation.
#[derive(Default)]
pub(crate) struct Worker {
    render: Option<RenderState>,
    pending: Option<PreviewJob>,
    cache: Option<gpu::PreviewCache>,
    #[cfg(not(target_arch = "wasm32"))]
    raytrace: raytrace::Worker,
    #[cfg(not(target_arch = "wasm32"))]
    enclosure: Option<enclosure::Job>,
    #[cfg(not(target_arch = "wasm32"))]
    stalled_enclosure_reads: Vec<std::thread::JoinHandle<()>>,
    #[cfg(not(target_arch = "wasm32"))]
    picker_open: Arc<AtomicBool>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Worker {
    /// Signal cancellation to any active STEP preview worker without waiting for it to exit.
    fn drop(&mut self) {
        if let Some(job) = &self.enclosure {
            job.cancel();
        }
    }
}

impl std::fmt::Debug for Worker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenderWorker").field("pending", &self.pending.as_ref().map(|pending| pending.request)).finish_non_exhaustive()
    }
}

impl Worker {
    /// Retain the renderer device supplied by eframe without initializing any viewport shaders.
    pub(crate) fn new(render: Option<RenderState>) -> Self {
        Self {
            #[cfg(not(target_arch = "wasm32"))]
            raytrace: raytrace::Worker::new(render.as_ref()),
            render,
            pending: None,
            cache: None,
            #[cfg(not(target_arch = "wasm32"))]
            enclosure: None,
            #[cfg(not(target_arch = "wasm32"))]
            stalled_enclosure_reads: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            picker_open: Arc::default(),
        }
    }

    /// Reap any abandoned STEP file-read threads that have now exited.
    #[cfg(not(target_arch = "wasm32"))]
    fn reap_stalled_enclosure_reads(&mut self) -> bool {
        let before = self.stalled_enclosure_reads.len();
        self.stalled_enclosure_reads.retain(|worker| !worker.is_finished());
        self.stalled_enclosure_reads.len() != before
    }

    /// True once the bounded pool of abandoned STEP file-read threads is full.
    #[cfg(not(target_arch = "wasm32"))]
    fn enclosure_stalled_full(&self) -> bool {
        self.stalled_enclosure_reads.len() >= MAX_STALLED_STEP_READS
    }

    /// True while the STEP slot is occupied (including a result awaiting collection), the picker
    /// is open, or the bounded stalled-read pool is full.
    #[cfg(not(target_arch = "wasm32"))]
    fn enclosure_busy(&self) -> bool {
        self.enclosure.is_some() || self.picker_open.load(Ordering::Acquire) || self.enclosure_stalled_full()
    }

    /// The in-flight STEP preview whose result is still wanted. Cancelled decode workers remain in
    /// `self.enclosure` until exit so `enclosure_busy` bounds concurrent STEP decode/tessellation
    /// resources; cancelled file-read workers move to `stalled_enclosure_reads` (up to
    /// `MAX_STALLED_STEP_READS`) after atomically blocking them from entering decoding.
    #[cfg(not(target_arch = "wasm32"))]
    fn active_enclosure(&self) -> Option<&enclosure::Job> {
        self.enclosure.as_ref().filter(|job| !job.is_cancelled())
    }

    /// Cancel the tracked STEP worker. If it is still in filesystem I/O and the stalled-read pool
    /// has headroom, atomically block it from ever entering STEP decoding and release the active
    /// slot immediately so another pane can preview an unrelated file. Decode/tessellation workers
    /// stay in `self.enclosure` until exit.
    #[cfg(not(target_arch = "wasm32"))]
    fn cancel_enclosure(&mut self) {
        self.reap_stalled_enclosure_reads();
        let Some(job) = &self.enclosure else { return };
        job.cancel();
        let abandon = self.stalled_enclosure_reads.len() < MAX_STALLED_STEP_READS && job.try_abandon_read();
        if abandon
            && let Some(job) = self.enclosure.take()
            && !job.worker.is_finished()
        {
            self.stalled_enclosure_reads.push(job.worker);
        }
    }

    /// Cancel the active STEP preview job if it belongs to `view`, immediately releasing a
    /// stalled filesystem reader into `stalled_enclosure_reads` while holding decode workers until
    /// exit.
    #[cfg(not(target_arch = "wasm32"))]
    fn cancel_enclosure_for_view(&mut self, view: ViewId) {
        if self.enclosure.as_ref().is_some_and(|job| job.request.view == view) {
            self.cancel_enclosure();
        }
    }

    /// Start one job if the worker is idle. A busy pane retries against the latest snapshot.
    fn start(
        &mut self,
        ctx: &Context,
        host: HostId,
        request: Request,
        input: SceneInput,
        needs_pipeline: bool,
        first_frame: bool,
    ) -> Result<bool, String> {
        if self.pending.is_some() {
            ctx.request_repaint_after(Duration::from_millis(80));
            return Ok(false);
        }
        let (tx, rx) = mpsc::channel();
        let (frames, partial) = mpsc::sync_channel(1);
        let render = self.render.clone().filter(|_| needs_pipeline);
        let progress = Progress::new(ctx, host, "Building board preview…");
        let background = progress.clone();
        #[cfg(not(target_arch = "wasm32"))]
        let mut cache = self.cache.take();
        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(async move {
            let result = browser::build(input, request, render, frames, &background, first_frame).await;
            let _ = tx.send((result, None));
            background.repaint();
        });
        #[cfg(not(target_arch = "wasm32"))]
        std::thread::Builder::new()
            .name("pcbcraft-board-preview".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let pipeline = render.as_ref().map(|render| {
                        background.report("Preparing 3D preview shaders…");
                        gpu::pipeline(render)
                    });
                    background.report("Building board preview…");
                    let mut publish = |mesh| {
                        if frames.try_send((mesh, pipeline.clone())).is_ok() {
                            background.report("Loading 3D components…");
                        }
                    };
                    let mesh = build_progressive(&input, request, &mut cache, first_frame.then_some(&mut publish))?;
                    Ok((mesh, pipeline))
                }))
                .unwrap_or_else(|_| Err("The board render stopped before it completed.".into()));
                let _ = tx.send((result, cache));
                background.repaint();
            })
            .map_err(|error| format!("Could not start 3D rendering. {error}"))?;
        self.pending = Some(PreviewJob { request, receiver: rx, partial, progress });
        Ok(true)
    }

    fn preview_progress(&self, request: Option<Request>) -> Option<&'static str> {
        let pending = self.pending.as_ref()?;
        (Some(pending.request) == request).then(|| pending.progress.message()).flatten()
    }

    /// Release the worker after success, failure, or a job that exited before returning a result.
    fn poll(&mut self) -> Option<(Request, Built, bool)> {
        let pending = self.pending.as_ref()?;
        let result = match pending.receiver.try_recv() {
            Ok((result, cache)) => {
                self.cache = cache;
                result
            }
            // A finished scene always wins over a queued intermediate frame.
            Err(mpsc::TryRecvError::Empty) => return pending.partial.try_recv().ok().map(|frame| (pending.request, Ok(frame), false)),
            Err(mpsc::TryRecvError::Disconnected) => Err("The board render stopped before it completed.".into()),
        };
        let request = pending.request;
        self.pending = None;
        Some((request, result, true))
    }
}

#[cfg(test)]
fn build(input: &SceneInput, request: Request, cache: &mut Option<gpu::PreviewCache>) -> Result<Mesh, String> {
    build_progressive(input, request, cache, None)
}

/// Keep the complete scene in the worker. Partial frames own their upload buffers and
/// never enter the geometry cache or become eligible for ray tracing.
fn build_progressive(
    input: &SceneInput,
    request: Request,
    cache: &mut Option<gpu::PreviewCache>,
    publish: Option<&mut dyn FnMut(Mesh)>,
) -> Result<Mesh, String> {
    let project = &input.project;
    let board = project.board_view(request.target).ok_or("This board is no longer available.")?;
    if cache.as_ref().is_none_or(|cache| !cache.matches(project, request)) {
        *cache = Some(gpu::PreviewCache::new(project, board, request.revision)?);
    }
    let cache = cache.as_mut().ok_or("Board geometry is unavailable.")?;
    let (bounds, scene) = cache.scene(board, request, input.fill.as_deref(), &input.colors)?;
    let thickness = cache.thickness;
    #[cfg(target_arch = "wasm32")]
    {
        let _ = publish;
        Ok(Mesh { bounds, thickness, scene, skipped: false, net_applied: cache.inspection.net.is_some() })
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (mut bounds, mut scene) = (bounds, scene);
        // The palette already carries net inspection, so the reference fades with the assembly.
        let slot = solidcraft_viewport_gpu::view::PaletteIndex(super::scene::Material::Enclosure as u32);
        let alpha = scene.palette.get(slot).map_or(255, |rgba| rgba[3]);
        if let Some(reference) = input.enclosure.as_ref().filter(|_| alpha != 0) {
            bounds = super::scene::visit_enclosure(
                &cache.stock,
                reference,
                || false,
                |points, normals| {
                    for (point, normal) in points.into_iter().zip(normals) {
                        match alpha {
                            255 => scene.tri(gpu::vector(point), gpu::vector(normal), slot),
                            _ => scene.trans_tri(gpu::vector(point), gpu::vector(normal), slot),
                        }
                    }
                },
            )
            .ok_or("STEP preview cancelled.")?;
        }
        let mut publish = publish;
        let stock = cache.stock_bounds();
        let source = FrameSource {
            inspection: cache.inspection.clone(),
            project: Arc::clone(project),
            request,
            openings: Arc::clone(&cache.openings),
            reference: input.enclosure.clone().filter(|_| alpha == 255),
        };
        let mut last: Option<Instant> = None;
        let bodies = request.visibility.components.then(|| {
            cache.components(project, &input.catalog, input.bodies.as_deref(), |partial| {
                let Some(send) = publish.as_mut() else { return };
                if last.is_some_and(|time| time.elapsed() < Duration::from_millis(150)) {
                    return;
                }
                send(pack_scene(source.clone(), bounds, stock, thickness, scene.clone(), Some(Arc::new(partial.clone()))));
                last = Some(Instant::now());
            })
        });
        Ok(pack_scene(source, bounds, stock, thickness, scene, bodies))
    }
}

/// Append component geometry in the same order for intermediate and complete frames.
/// Exclude fully transparent bodies from both bounds and picking so hits match the displayed mesh.
fn pack_scene(
    #[cfg(not(target_arch = "wasm32"))] source: FrameSource,
    mut bounds: Bounds,
    #[cfg(not(target_arch = "wasm32"))] stock: Bounds,
    thickness: Thickness,
    mut scene: GpuScene,
    #[cfg(not(target_arch = "wasm32"))] bodies: Option<Arc<Bodies>>,
    #[cfg(target_arch = "wasm32")] bodies: Option<&Bodies>,
    #[cfg(target_arch = "wasm32")] net_applied: bool,
) -> Mesh {
    let slot = solidcraft_viewport_gpu::view::PaletteIndex(super::scene::Material::Component as u32);
    let alpha = scene.palette.get(slot).map_or(255, |rgba| rgba[3]);
    let bodies = bodies.filter(|_| alpha != 0);
    if let Some(bodies) = &bodies {
        bodies.visit(|points, normal, color| {
            let slot = color.map_or(slot, |mut rgba| {
                rgba[3] = alpha;
                scene.color(rgba)
            });
            for p in points {
                bounds.add(p);
                match alpha {
                    255 => scene.tri(gpu::vector(p), gpu::vector(normal), slot),
                    _ => scene.trans_tri(gpu::vector(p), gpu::vector(normal), slot),
                }
            }
        });
    }
    Mesh {
        #[cfg(not(target_arch = "wasm32"))]
        source,
        #[cfg(not(target_arch = "wasm32"))]
        stock,
        #[cfg(not(target_arch = "wasm32"))]
        bodies,
        #[cfg(target_arch = "wasm32")]
        net_applied,
        #[cfg(target_arch = "wasm32")]
        skipped: bodies.is_some_and(|b| b.skipped > 0),
        bounds,
        thickness,
        scene,
    }
}

impl PcbApp {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn inspect_render_state(&self, state: &State) -> serde_json::Value {
        let progress = state.request.filter(|_| state.trace.pending).and_then(|request| self.render_worker.raytrace.progress(request));
        // The scene slot is unique to one pane's state, so another pane's import never matches.
        let pending = self.render_worker.active_enclosure().filter(|job| state.enclosure_request(job.request.view).as_ref() == Some(&job.request));
        state.inspect(progress, pending)
    }

    #[cfg(not(target_arch = "wasm32"))]
    /// Describe 3D pane `id`, including the logical footprint selection projected to its board.
    pub(crate) fn inspect_render(&self, id: ViewId, state: &State) -> serde_json::Value {
        let mut inspection = self.inspect_render_state(state);
        let requested = self.views.net_probe_for(id, &self.session).and_then(|probe| probe.board_membership);
        inspection["inspection"]["net"] = serde_json::json!(requested);
        inspection["net_emphasis"] = serde_json::json!(state.net_emphasis(requested, &self.session));
        inspection["selected_footprints"] = serde_json::json!(self.views.render_highlight(id, &self.session));
        inspection
    }

    /// Select the part under `pointer` in the receiving PCB Layout pane. Shift adds the part
    /// and Ctrl or Command toggles it in that pane's edit selection, not the schematic or report
    /// highlights. A plain click selects only that part or clears the selection on empty space.
    /// Selection is view state only and makes no undo step.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn click_render(
        &mut self,
        ctx: &Context,
        id: ViewId,
        canvas: Rect,
        pointer: egui::Pos2,
        modifiers: egui::Modifiers,
    ) -> Result<(), String> {
        let state = self.views.view(id).and_then(|view| view.render.as_ref()).ok_or("Choose a 3D render pane.")?;
        // Pick at the displayed position, but a placement deleted during a rebuild is now empty space.
        let hit = state.pick_at(canvas, pointer).filter(|&footprint| {
            let board = state.target().and_then(|target| self.session.project()?.board_view(target));
            board.and_then(|board| board.footprint_locked(&pick::footprint_id(footprint))).is_some()
        });
        // A modified miss stays a no-op even when there is no layout open.
        let empty = BTreeSet::new();
        let current = if hit.is_some() && (modifiers.shift || modifiers.ctrl || modifiers.command) {
            self.views.render_edit_selection(id, &self.session)?
        } else {
            &empty
        };
        let Some(selection) = pick::clicked_selection(current, hit, modifiers) else {
            return Ok(());
        };
        self.views.select_from_render(id, selection, &self.session, self.preferences.selection_follow)?;
        self.repaint_editors(ctx);
        Ok(())
    }

    /// Frame the parts 3D pane `id` highlights on its next paint, clear of the cards and the
    /// navigation bar. The camera is view state only; the project and its history are unchanged.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn zoom_render_to_selection(&mut self, ctx: &Context, id: ViewId) -> Result<(), String> {
        let highlight: BTreeSet<u64> = self.views.render_highlight(id, &self.session).iter().filter_map(|id| pick::footprint_number(id)).collect();
        if highlight.is_empty() {
            return Err("Select something in this view first".into());
        }
        let state = self.views.view_mut(id).and_then(|view| view.render.as_mut()).ok_or("The addressed view closed")?;
        if state.selection_frame(&highlight).is_none() {
            return Err("The 3D view has not shown the selected parts yet".into());
        }
        state.fit = false;
        state.partial_fit = None;
        state.frame = Some(highlight);
        state.zoom_notice = None;
        state.trace.clear_frames();
        self.repaint_editors(ctx);
        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    /// Validate a live view command and invalidate changed preview settings. Busy editors,
    /// unknown views and invalid presentation values return an error.
    pub(crate) fn set_render_presentation(&mut self, ctx: &Context, view: ViewId, command: &str, params: &serde_json::Value) -> Result<(), String> {
        if self.navigation_blocked() || self.files.busy() {
            return Err("Finish the current editor operation before changing the 3D presentation.".into());
        }
        let state = self.views.view_mut(view).and_then(|view| view.render.as_mut()).ok_or("Choose a 3D Render pane.")?;
        match command {
            "view.set_render_orientation" => {
                let orientation = params["orientation"].as_str().and_then(StandardView::parse).ok_or("Choose a compass orientation.")?;
                state.orient(orientation);
            }
            "view.set_render_card" => {
                state.set_card(params["card"].as_str().unwrap_or_default(), params["collapsed"].as_bool() == Some(true))?;
            }
            "view.set_render_opacity" => {
                let value = params["percent"].as_u64().filter(|n| *n <= 100).ok_or("Choose an opacity from 0 to 100.")? as u8;
                let previous = state.inspection.clone();
                match (params["layer"].as_str(), params["filter"].as_str()) {
                    (Some(layer), None) => {
                        let id = Uuid::parse_str(layer).map_err(|_| "Choose a renderable layer.")?;
                        let board = state.target.and_then(|target| self.session.project()?.board_view(target)).ok_or("Choose a board to render.")?;
                        if !super::scene::layers(board).iter().any(|layer| layer.id == id) {
                            return Err("Unknown renderable layer on this view's board.".into());
                        }
                        if value == 100 {
                            state.inspection.layers.remove(&id);
                        } else {
                            state.inspection.layers.insert(id, value);
                        }
                    }
                    (None, Some(filter)) => {
                        let o = &mut state.inspection.opacity;
                        *match filter {
                            "substrate" => &mut o.substrate,
                            "tracks" => &mut o.tracks,
                            "pours" => &mut o.pours,
                            "smd" => &mut o.smd,
                            "through_hole" => &mut o.through_hole,
                            "vias" => &mut o.vias,
                            "plating" => &mut o.plating,
                            "components" => &mut o.components,
                            _ => return Err("Unknown 3D visibility filter.".into()),
                        } = value;
                    }
                    _ => return Err("Choose exactly one layer or filter.".into()),
                }
                state.invalidate_scene_if(previous != state.inspection);
            }
            "view.set_render_visibility" => {
                state.set_visibility(params["filter"].as_str().unwrap_or_default(), params["visible"].as_bool() == Some(true))?;
            }
            _ => return Err("Unknown 3D presentation command.".into()),
        }
        self.repaint_editors(ctx);
        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn set_render_layer(&mut self, ctx: &Context, view: ViewId, layer: &str, visible: bool) -> Result<(), String> {
        let project = self.session.project().ok_or("Open a project first.")?;
        let state = self.views.view_mut(view).and_then(|view| view.render.as_mut()).ok_or("Choose a 3D Render pane.")?;
        let target = state.target.or_else(|| project.board_target()).ok_or("Choose a board to render.")?;
        let board = project.board_view(target).ok_or("This board is no longer available.")?;
        let catalog = super::scene::layers(board);
        let layer = Uuid::parse_str(layer)
            .ok()
            .filter(|id| catalog.iter().any(|layer| layer.id == *id))
            .ok_or("Unknown renderable layer on this view's board.")?;
        if state.target.is_none() {
            state.set_target(target);
        }
        state.sync_layers(&catalog);
        state.set_layer(Some(layer), visible);
        self.repaint_editors(ctx);
        Ok(())
    }

    /// Open on the focused PCB if available, otherwise on the project's sole registered board.
    pub(crate) fn place_render(&mut self, ctx: &Context, placement: Placement) -> Result<(), String> {
        let project = self.session.project().ok_or("Open or create a project to inspect a board.")?;
        let target = self
            .views
            .active
            .render
            .as_ref()
            .and_then(|state| state.target)
            .or(self.views.active.board.target)
            .filter(|&target| project.board_view(target).is_some())
            .or_else(|| project.board_target());
        let source = self.views.active.id();
        let (id, host) = match placement {
            Placement::Here => (source, self.views.host),
            Placement::Beside => (self.views.open_beside(source).ok_or("Could not create a 3D render pane.")?, self.views.host),
            Placement::Window => {
                let host = self.views.open_window(source).ok_or("Could not create a 3D render window.")?;
                (self.views.hosts[&host].focused, host)
            }
        };
        let view = self.views.view_mut(id).ok_or("The 3D render pane is unavailable.")?;
        view.release_input();
        view.definition = None;
        view.library = None;
        view.manufacturing = None;
        let state = view.render.get_or_insert_with(State::default);
        #[cfg(not(target_arch = "wasm32"))]
        if state.sync_opening(&self.session) {
            self.render_worker.cancel_enclosure_for_view(id);
        }
        if let Some(target) = target {
            state.set_target(target);
        }
        self.library_editors.focus(None)?;
        self.home = false;
        if host == self.views.host {
            self.activate_editor(ctx, id);
        }
        ctx.send_viewport_cmd_to(editor_windows::viewport(host), egui::ViewportCommand::Focus);
        self.repaint_editors(ctx);
        Ok(())
    }

    /// Apply a board choice through the same entry point for Browse and live commands.
    pub(crate) fn set_render_board(&mut self, ctx: &Context, view: ViewId, target: BoardTarget) -> Result<(), String> {
        if !matches!(self.dialog, Dialog::None) || self.files.busy() || self.project_action_pending() {
            return Err("Finish the current project operation before choosing a board.".into());
        }
        self.session.project().and_then(|project| project.board_view(target)).ok_or("This board is no longer available.")?;
        let render = self.views.view_mut(view).and_then(|view| view.render.as_mut()).ok_or("Choose a 3D render pane.")?;
        #[cfg(not(target_arch = "wasm32"))]
        if render.target != Some(target) {
            self.render_worker.cancel_enclosure_for_view(view);
        }
        render.set_target(target);
        self.repaint_editors(ctx);
        Ok(())
    }

    /// Adopt only geometry that still matches the viewer and session. Retain camera on edits and undo.
    pub(crate) fn poll_render(&mut self, ctx: &Context) {
        #[cfg(not(target_arch = "wasm32"))]
        self.poll_enclosure(ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.poll_board_image(ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.poll_render_models(ctx);
        let Some((request, result, complete)) = self.render_worker.poll() else { return };
        if let Some(state) = self.views.view_mut(request.view).and_then(|view| view.render.as_mut())
            && state.request == Some(request)
        {
            match result {
                // Fill state may return to this request before the pane draws again.
                _ if !request.source_is_current(&self.session) => state.request = None,
                Ok((mesh, pipeline)) => {
                    state.key = state.key.wrapping_add(1);
                    state.displayed = complete.then_some(request);
                    if complete {
                        // Refit the final bounds only if the user kept the automatic framing.
                        state.fit |= state.partial_fit.take() == Some(state.camera);
                    }
                    #[cfg(target_arch = "wasm32")]
                    {
                        state.skipped = mesh.skipped;
                        state.net_applied = mesh.net_applied;
                    }
                    state.empty = mesh.scene.tris.is_empty() && mesh.scene.trans.is_empty();
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        // Picking and selection must follow the triangles on screen, even during import.
                        state.bodies = mesh.bodies;
                        state.stock = mesh.stock;
                        state.frame_source = Some(mesh.source);
                        state.copper_pass = pick::CopperPass::Raster;
                    }
                    state.mesh = Some((mesh.bounds, mesh.thickness, Arc::new(Mutex::new(Some(mesh.scene)))));
                    state.error = None;
                    if let Some(pipeline) = pipeline {
                        state.pipeline = Some(pipeline);
                    }
                }
                Err(error) => {
                    state.displayed = None;
                    state.mesh = None;
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        state.bodies = None;
                        state.frame_source = None;
                        state.stock = Bounds::EMPTY;
                    }
                    state.frame = None;
                    state.error = Some(error);
                }
            }
        }
        self.repaint_editors(ctx);
    }

    /// True while a STEP preview request still belongs to the unchanged pane, board, opening,
    /// and enclosure scene slot. Unrelated document edits, layer toggles, and pours do not
    /// invalidate an in-flight STEP import.
    #[cfg(not(target_arch = "wasm32"))]
    fn enclosure_job_current(&self, request: &EnclosureRequest) -> bool {
        let root_revision = self.session.history_root_revision();
        request.root_revision == root_revision
            && self.session.project().is_some_and(|project| project.board_view(request.target).is_some())
            && self
                .views
                .view(request.view)
                .and_then(|view| view.render.as_ref())
                .is_some_and(|state| state.enclosure_request(request.view).as_ref() == Some(request))
    }

    /// Cancel any invalidated STEP preview, reap finished stalled file readers, and release the
    /// worker slot once its thread exits (or immediately when a cancelled reader moves into the
    /// bounded stalled-read pool). Cancelled results are discarded; rejection and cancellation
    /// leave any existing reference intact.
    #[cfg(not(target_arch = "wasm32"))]
    fn poll_enclosure(&mut self, ctx: &Context) {
        // A hidden pane may survive a project replacement without drawing a frame.
        for state in self.views.all_mut().filter_map(|view| view.render.as_mut()) {
            if state.enclosure.is_some() || state.enclosure_error.is_some() {
                state.sync_opening(&self.session);
            }
        }
        let reaped = self.render_worker.reap_stalled_enclosure_reads();
        let Some(job) = &self.render_worker.enclosure else {
            if reaped {
                self.repaint_editors(ctx);
            }
            if self.render_worker.enclosure_stalled_full() {
                ctx.request_repaint_after(Duration::from_millis(200));
            }
            return;
        };
        let current = !job.is_cancelled() && self.enclosure_job_current(&job.request);
        let newly_cancelled = !current && !job.is_cancelled();
        if newly_cancelled || job.is_cancelled() {
            // Releases the active slot immediately if the worker is still in filesystem I/O and
            // the stalled-read pool has room (including after a stalled read was just reaped).
            self.render_worker.cancel_enclosure();
        }
        let Some(job) = &self.render_worker.enclosure else {
            self.repaint_editors(ctx);
            return;
        };
        if !job.worker.is_finished() {
            // The completion repaint can arrive before the worker returns. Never join on the UI thread.
            if !self.render_worker.picker_open.load(Ordering::Acquire) {
                ctx.request_repaint_after(Duration::from_millis(40));
            }
            if newly_cancelled || reaped {
                self.repaint_editors(ctx);
            }
            return;
        }
        let Some(job) = self.render_worker.enclosure.take() else { return };
        if current && let Some(state) = self.views.view_mut(job.request.view).and_then(|view| view.render.as_mut()) {
            let result = job.receiver.try_recv().unwrap_or_else(|_| Err("The STEP preview stopped before it completed.".into()));
            match result {
                Ok(Some(preview)) => {
                    state.replace_enclosure(Some(preview));
                    state.enclosure_result_id = Some(job.id);
                }
                Ok(None) => {}
                Err(error) => {
                    state.enclosure_error = Some(error);
                    state.enclosure_result_id = Some(job.id);
                }
            }
        }
        self.repaint_editors(ctx);
    }

    /// Start a temporary STEP reference in 3D pane `view` for the ribbon and `app.preview_step`,
    /// returning the process-local request ID of the started import job. `path` replaces only the
    /// OS file picker; reading, checks and adoption are the same. A refusal keeps the shown
    /// reference unless the project or board it belongs to is gone. A failed import is reported in
    /// the pane and keeps any reference already shown.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn preview_step(&mut self, ctx: &Context, view: ViewId, path: Option<std::path::PathBuf>, y_up: bool) -> Result<u64, String> {
        if !matches!(self.dialog, Dialog::None) || self.files.busy() || self.project_action_pending() {
            return Err("Finish the current project operation before previewing a STEP file.".into());
        }
        if let Some(path) = path.as_deref()
            && !enclosure::is_step_path(path)
        {
            return Err("Choose a .step or .stp file.".into());
        }
        let host = self.views.owner(view).ok_or("Choose a 3D render pane.")?;
        let opening_changed = {
            let state = self.views.view_mut(view).and_then(|view| view.render.as_mut()).ok_or("Choose a 3D render pane.")?;
            // A pane that has not painted since the project changed still names the old opening.
            state.sync_opening(&self.session)
        };
        if opening_changed {
            self.render_worker.cancel_enclosure_for_view(view);
        }
        self.poll_enclosure(ctx);
        if self.render_worker.picker_open.load(Ordering::Acquire) {
            return Err("Close the open STEP file picker first.".into());
        }
        if let Some(job) = &self.render_worker.enclosure {
            if job.is_cancelled() {
                if self.render_worker.enclosure_stalled_full() && job.is_reading() {
                    return Err("Too many earlier STEP file reads are still stalled. Wait for one to finish before starting another.".into());
                }
                return Err("The previous STEP preview is still stopping. Wait for it to finish before starting another.".into());
            }
            return Err("Another STEP preview is still loading. Wait for it, or clear it in its pane.".into());
        }
        if self.render_worker.enclosure_stalled_full() {
            return Err("Too many earlier STEP file reads are still stalled. Wait for one to finish before starting another.".into());
        }
        let state = self.views.view_mut(view).and_then(|view| view.render.as_mut()).ok_or("Choose a 3D render pane.")?;
        let request = state
            .enclosure_request(view)
            .filter(|_| state.mesh.is_some())
            .ok_or("The 3D preview is not ready. Wait for the board to appear in this pane.")?;
        let placement = StepPlacement { y_up, ..StepPlacement::default() };
        let job = enclosure::Job::start(ctx, host, request, placement, path, Arc::clone(&self.render_worker.picker_open))?;
        let request_id = job.id;
        state.enclosure_error = None;
        state.enclosure_result_id = None;
        self.render_worker.enclosure = Some(job);
        self.repaint_editors(ctx);
        Ok(request_id)
    }

    /// Return the compact temporary STEP reference state for 3D pane `view` (`app.inspect_step`),
    /// polling finished workers first so live clients can track completion without full
    /// `inspect_editor` replies.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn inspect_step(&mut self, ctx: &Context, view: ViewId) -> Result<serde_json::Value, String> {
        let opening_changed = {
            let state = self.views.view_mut(view).and_then(|view| view.render.as_mut()).ok_or("Choose a 3D render pane.")?;
            state.sync_opening(&self.session)
        };
        if opening_changed {
            self.render_worker.cancel_enclosure_for_view(view);
        }
        self.poll_enclosure(ctx);
        let state = self.views.view(view).and_then(|view| view.render.as_ref()).ok_or("Choose a 3D render pane.")?;
        let pending = self.render_worker.active_enclosure().filter(|job| state.enclosure_request(view).as_ref() == Some(&job.request));
        let mut status = state.inspect_enclosure(pending);
        if let Some(fields) = status.as_object_mut() {
            fields.insert("view".into(), serde_json::json!(view.0));
        }
        Ok(status)
    }

    /// Remove the temporary STEP reference and its last error from 3D pane `view` and cancel its
    /// pending import, for the ribbon and `app.clear_step`. A pane with none is left unchanged.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn clear_step(&mut self, ctx: &Context, view: ViewId) -> Result<(), String> {
        if !matches!(self.dialog, Dialog::None) || self.files.busy() || self.project_action_pending() {
            return Err("Finish the current project operation before clearing the STEP preview.".into());
        }
        let state = self.views.view_mut(view).and_then(|view| view.render.as_mut()).ok_or("Choose a 3D render pane.")?;
        self.render_worker.cancel_enclosure_for_view(view);
        if state.enclosure.is_some() {
            state.replace_enclosure(None);
        } else {
            state.enclosure_error = None;
            state.enclosure_result_id = None;
        }
        self.repaint_editors(ctx);
        Ok(())
    }

    /// Enable or disable GPU tracing in the addressed pane. Navigation and history stay shared
    /// with the raster preview.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn board_image_action(&mut self, ctx: &Context, view: ViewId, action: &str) -> Result<(), String> {
        if !matches!(self.dialog, Dialog::None) || self.files.busy() || self.project_action_pending() {
            return Err("Finish the current project operation before rendering.".into());
        }
        let state = self.views.view_mut(view).and_then(|view| view.render.as_mut()).ok_or("Choose a 3D render pane.")?;
        let enabled = match action {
            "render" if self.render_worker.raytrace.available() => true,
            "render" => return Err("GPU ray tracing requires a compatible hardware Vulkan or Metal adapter.".into()),
            "cancel" | "preview" => false,
            _ => return Err("Unknown board render action.".into()),
        };
        if state.trace.enabled != enabled {
            if !enabled && let Some(request) = state.request {
                self.render_worker.raytrace.cancel(request);
            }
            state.trace.enabled = enabled;
            state.trace.clear_frames();
            self.repaint_editors(ctx);
        }
        Ok(())
    }

    /// Release the matching pane's pending frame when the worker exits. Publish images and
    /// errors only while tracing is enabled and the board and fill still match.
    #[cfg(not(target_arch = "wasm32"))]
    fn poll_board_image(&mut self, ctx: &Context) {
        let Some(request) = self.render_worker.raytrace.request() else { return };
        let state = self
            .views
            .view_mut(request.view)
            .and_then(|view| view.render.as_mut())
            .filter(|state| state.trace.pending && state.request == Some(request));
        let current = state.as_ref().is_some_and(|state| state.trace.enabled) && request.source_is_current(&self.session);
        if !current {
            self.render_worker.raytrace.cancel(request);
        }
        let Some((_, result)) = self.render_worker.raytrace.poll() else { return };
        if let Some(state) = state {
            let trace = &mut state.trace;
            trace.pending = false;
            match result.filter(|_| current) {
                Some(Ok(image)) if trace.submitted.is_some() => {
                    trace.texture = Some(ctx.load_texture("Ray-traced board", image, egui::TextureOptions::LINEAR));
                }
                Some(Ok(_)) => {}
                Some(Err(error)) => {
                    trace.texture = None;
                    trace.error = Some(error);
                }
                None => trace.submitted = None,
            }
        }
        self.repaint_editors(ctx);
    }

    /// Keep a Browse dialog in the window whose 3D pane opened it.
    pub(crate) fn render_browse_host(&self) -> Option<HostId> {
        match &self.dialog {
            Dialog::BrowseRenderBoard(browse) => Some(browse.host),
            _ => None,
        }
    }

    /// Choose from live boards in this opening. Closing the dialog leaves the display unchanged.
    pub(crate) fn render_board_dialog(&mut self, ctx: &Context, mut browse: Browse) {
        if browse.root_revision != self.session.history_root_revision() || self.views.view(browse.view).is_none_or(|view| view.render.is_none()) {
            return;
        }
        let Some(project) = self.session.project() else { return };
        let boards: Vec<_> = project.boards().map(|board| (board.target, board.name())).collect();
        let response = chrome::browse_boards(ctx, &boards, &mut browse.selected);
        if let (true, Some(target)) = (response.primary, browse.selected) {
            self.message = self.set_render_board(ctx, browse.view, target).err();
        } else if !response.close {
            self.dialog = Dialog::BrowseRenderBoard(browse);
        }
    }

    /// Paint the standard shell in a read-only host, with no PCB edit shortcuts.
    pub(crate) fn render_frame(&mut self, ui: &mut Ui, integrated: bool) -> egui::Rect {
        let ctx = ui.ctx().clone();
        let enabled = matches!(self.dialog, Dialog::None) && !self.files.busy() && !self.project_action_pending();
        let previous = std::mem::replace(&mut self.integrated_titlebar, integrated);
        self.app_bar(ui, enabled);
        self.integrated_titlebar = previous;
        #[cfg(not(target_arch = "wasm32"))]
        let main = self.views.host == self.views.main;
        // Editor actions cannot run here, so their bindings never block the Assistant chords.
        #[cfg(target_arch = "wasm32")]
        let assistant_keys = false;
        #[cfg(not(target_arch = "wasm32"))]
        let assistant_keys = main && self.assistant_shortcuts(&ctx, &crate::keymap::inactive_outside_editors());
        if enabled && !assistant_keys {
            self.render_shortcuts(&ctx);
        }
        let area = ui
            .add_enabled_ui(enabled, |ui| {
                self.render_ribbon(ui);
                let area = ui.available_rect_before_wrap();
                self.editor_workspace(ui, area);
                #[cfg(not(target_arch = "wasm32"))]
                if main {
                    self.host_assistant(&ctx, Some(area), enabled, self.session.project().is_some());
                }
                area
            })
            .inner;
        let dialog_host = self.dialog_host();
        if self.views.host == dialog_host {
            self.project_dialogs(&ctx);
        }
        area
    }

    /// Show and expand the Models panel of render view `id`. Check `target` only when the panel
    /// has nothing to show for it yet, so reopening keeps the last result and a second press
    /// never restarts the reads.
    #[cfg(not(target_arch = "wasm32"))]
    fn open_render_models(&mut self, id: ViewId, target: BoardTarget) {
        if let Some(state) = self.views.view_mut(id).and_then(|view| view.render.as_mut()) {
            state.models_open = true;
            state.models_collapsed = false;
        }
        if self.render_models.needs_check(&self.session, target) {
            self.render_models.check(&self.session, target);
        }
    }

    /// Offer board selection and Fit through the standard workspace ribbon.
    fn render_ribbon(&mut self, ui: &mut Ui) {
        let entries = self.workspace_entries();
        let id = self.views.active.id();
        let Some(state) = self.views.active.render.as_ref() else { return };
        let selected = state.target;
        #[cfg(not(target_arch = "wasm32"))]
        let available = self.render_worker.raytrace.available();
        #[cfg(not(target_arch = "wasm32"))]
        let enabled = state.trace.enabled;
        #[cfg(not(target_arch = "wasm32"))]
        let toggle = RibbonTool {
            active: enabled,
            menu_check: Some(pcbcraft_chrome::menu::CheckKind::Toggle),
            ..tool(
                ToolIcon::Shared("camera"),
                "Ray tracing",
                if available || enabled { "Toggle live GPU ray tracing" } else { "GPU ray tracing requires a hardware Vulkan or Metal adapter" },
                enabled || available && state.mesh.is_some(),
            )
        };
        #[cfg(not(target_arch = "wasm32"))]
        let current_enclosure = state.enclosure_request(id);
        #[cfg(not(target_arch = "wasm32"))]
        let pending_enclosure = self.render_worker.active_enclosure().is_some_and(|job| Some(&job.request) == current_enclosure.as_ref());
        #[cfg(not(target_arch = "wasm32"))]
        let can_open = state.mesh.is_some() && !self.render_worker.enclosure_busy();
        #[cfg(not(target_arch = "wasm32"))]
        let can_clear = state.enclosure.is_some() || state.enclosure_error.is_some() || pending_enclosure;
        let tools = [
            tool(ToolIcon::Shared("folder"), "Browse…", "Choose a board in this project", self.session.project().is_some()),
            RibbonTool { shortcut: "F", ..tool(ToolIcon::Fit, "Fit", "Fit the board", state.mesh.is_some()) },
            #[cfg(not(target_arch = "wasm32"))]
            toggle,
        ];
        #[cfg(not(target_arch = "wasm32"))]
        let models =
            [tool(ToolIcon::Shared("box"), "Check models", "Check each placed footprint's 3D model and show the results", selected.is_some())];
        #[cfg(not(target_arch = "wasm32"))]
        let enclosure_tools = [
            tool(ToolIcon::Shared("folder"), "Preview STEP…", "Temporarily show a STEP file in board coordinates", can_open),
            tool(ToolIcon::Shared("folder"), "Preview Y-up STEP…", "Turn STEP +Y to board +Z before previewing", can_open),
            tool(
                ToolIcon::Shared("close"),
                "Clear STEP",
                if pending_enclosure && state.enclosure.is_none() { "Cancel the pending STEP preview" } else { "Clear the reference from this pane" },
                can_clear,
            ),
        ];
        let search = self.command_search_shortcut();
        let mut action = None;
        #[cfg(not(target_arch = "wasm32"))]
        let mut check_models = false;
        #[cfg(not(target_arch = "wasm32"))]
        let mut enclosure_action = None;
        let response = workspace::ribbon(
            ui,
            "3D render",
            &["View"],
            &mut 0,
            workspace::Workspaces { entries: &entries, search: Some(&search), ..crate::WORKSPACES },
            &[],
            |ui, _| {
                action = workspace::ribbon_group(ui, "Board", &tools);
                #[cfg(not(target_arch = "wasm32"))]
                {
                    workspace::ribbon_separator(ui);
                    check_models = workspace::ribbon_group(ui, "Models", &models).is_some();
                    workspace::ribbon_separator(ui);
                    enclosure_action = workspace::ribbon_group(ui, "Enclosure", &enclosure_tools);
                }
            },
        );
        #[cfg(not(target_arch = "wasm32"))]
        if check_models && let Some(target) = selected {
            self.open_render_models(id, target);
        }
        if response.search {
            self.open_command_search(ui.ctx());
        }
        if let Some(pick) = response.workspace {
            self.pick_workspace(ui.ctx(), pick);
        }
        match action {
            Some(0) => {
                self.dialog = Dialog::BrowseRenderBoard(Browse {
                    view: id,
                    host: self.views.host,
                    root_revision: self.session.history_root_revision(),
                    selected,
                });
            }
            Some(1) => self.fit_view(id),
            #[cfg(not(target_arch = "wasm32"))]
            Some(2) => {
                if let Err(error) = self.board_image_action(ui.ctx(), id, if enabled { "preview" } else { "render" })
                    && let Some(state) = self.views.view_mut(id).and_then(|view| view.render.as_mut())
                {
                    state.trace.error = Some(error);
                }
            }
            _ => {}
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(action) = enclosure_action {
            let result = if action == 2 { self.clear_step(ui.ctx(), id) } else { self.preview_step(ui.ctx(), id, None, action == 1).map(|_| ()) };
            if let Err(error) = result
                && let Some(state) = self.views.view_mut(id).and_then(|view| view.render.as_mut())
            {
                state.enclosure_error = Some(error);
                state.enclosure_result_id = None;
            }
        }
    }

    /// Present the read-only snapshot in either pane. Floating cards follow pane focus.
    /// The navigation bar keeps clear of `covered`, what the window floats over the pane.
    pub(crate) fn render_pane(&mut self, ui: &mut Ui, id: ViewId, window_area: Option<Rect>, covered: &[Rect]) {
        let host = self.views.host;
        let focused = self.views.active.id() == id;
        #[cfg(not(target_arch = "wasm32"))]
        let opening_changed = self.views.view_mut(id).and_then(|view| view.render.as_mut()).is_some_and(|state| state.sync_opening(&self.session));
        #[cfg(not(target_arch = "wasm32"))]
        if opening_changed {
            self.render_worker.cancel_enclosure_for_view(id);
        }
        let navigation = self.preferences.navigation;
        let (name, blocked) = (self.canvas_name(id, "3D canvas"), self.navigation_blocked());
        let mut bar_rect = Rect::NOTHING;
        // The parts PCB Layout or the schematic selects on this board, and what the pointer asks
        // of them; acted on once the pane's state is released.
        #[cfg(not(target_arch = "wasm32"))]
        let highlight: BTreeSet<u64> = self.views.render_highlight(id, &self.session).iter().filter_map(|id| pick::footprint_number(id)).collect();
        #[cfg(not(target_arch = "wasm32"))]
        let follow = self.views.take_render_reveal(id, &self.session, self.preferences.selection_follow);
        #[cfg(not(target_arch = "wasm32"))]
        let mut clicked = None;
        let mut frame_selection = false;
        let probe = self.views.net_probe_for(id, &self.session).and_then(|probe| probe.board_membership.map(|index| (index, probe.name.clone())));
        let mut net_choice = None;
        let Some(view) = self.views.view_mut(id) else { return };
        let (Some(state), nav_toggle) = (view.render.as_mut(), &mut view.nav_toggle) else { return };
        let snapshot = self.session.snapshot();
        if let Some(project) = snapshot.as_deref()
            && state.target.is_none()
            && let Some(target) = project.board_target()
        {
            state.set_target(target);
        }
        let (canvas, _) = ui.allocate_exact_size(ui.available_size(), egui::Sense::hover());
        if !canvas.is_positive() {
            state.canvas_rect = None;
            nav_toggle.reset_last_pos();
            return;
        }
        state.canvas_rect = Some(canvas);
        let card_area = window_area.unwrap_or(canvas);
        let panel_id = ui.make_persistent_id(("3d_panels", host, id));
        state.inspection.net = probe.as_ref().map(|(index, _)| *index);
        let mut browser = Rect::NOTHING;
        if focused {
            // An open Models panel keeps room for its header under the Browser.
            #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
            let mut browser_area = card_area;
            #[cfg(not(target_arch = "wasm32"))]
            if state.models_open && state.target.is_some() {
                browser_area.max.y = (browser_area.max.y - chrome::models_panel_min_height(ui.ctx())).max(browser_area.min.y);
            }
            let boards: Vec<_> = snapshot.iter().flat_map(|project| project.boards()).map(|board| (board.target, board.name())).collect();
            let (rect, toggle, board_choice) =
                chrome::boards_card(ui, panel_id.with("browser"), browser_area, state.browser_collapsed, &boards, state.target, |ui| {
                    if let Some(board) = snapshot.as_ref().and_then(|project| state.target.and_then(|target| project.board_view(target))) {
                        let emphasis = state.net_emphasis(state.inspection.net, &self.session);
                        net_choice = state.inspector.show(ui, board, self.session.revision(), probe.as_ref(), emphasis);
                    }
                });
            browser = rect;
            state.browser_collapsed ^= toggle;
            if let Some(target) = board_choice {
                state.set_target(target);
                ui.ctx().request_repaint();
            }
        }
        // Model coverage, once opened from the ribbon, sits under the Browser on the same edge.
        #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
        let mut models = Rect::NOTHING;
        #[cfg(not(target_arch = "wasm32"))]
        if focused
            && state.models_open
            && let Some(target) = state.target
        {
            let mut area = card_area;
            if browser.is_positive() {
                area.min.y = browser.bottom().min(area.bottom());
            }
            let response = self.render_models.panel(&self.session, ui, panel_id.with("models"), area, state.models_collapsed, target);
            models = response.rect;
            state.models_collapsed ^= response.toggle;
            if response.close {
                // Closing also stops a check still running, which frees its worker slot.
                state.models_open = false;
                self.render_models.cancel();
            }
        }
        let board = snapshot.as_ref().and_then(|project| state.target.and_then(|target| project.board_view(target)));
        let catalog = board.map_or_else(Vec::new, super::scene::layers);
        let layers = board.map_or_else(Vec::new, |board| {
            catalog.iter().map(|layer| (layer.id, layer.name.as_str(), self.board_appearance.color(board, layer))).collect()
        });
        if board.is_some() {
            state.sync_layers(&catalog);
        }
        let mut navigation_area = canvas;
        for card in [browser, models] {
            if card.intersects(canvas) {
                navigation_area.min.x = navigation_area.min.x.max(card.right());
            }
        }
        let navigator = chrome::compass_rect(navigation_area);
        let mut layers_panel = Rect::NOTHING;
        let mut filters_panel = Rect::NOTHING;
        let mut color_layer = None;
        if focused && board.is_some() {
            let mut panel_area = card_area;
            panel_area.min.y = (card_area.top() + navigator.bottom() - canvas.top()).min(card_area.bottom());
            let available_height = panel_area.height().max(0.);
            let mut layer_area = panel_area;
            // Leave room for the filter card, then let the longer layer list use the rest.
            let filters_height = (available_height * 0.38).clamp(49., 214.);
            layer_area.max.y = layer_area.min.y + (available_height - filters_height).max(49.).min(available_height);
            let mut opacity_menu = chrome::OpacityMenu {
                modified: !state.inspection.layers.is_empty() || state.inspection.opacity != chrome::Opacity::default(),
                reset: false,
            };
            let visible_layers = state.layers.get_or_insert_default();
            let (rect, toggle, choice) = chrome::layers_card(
                ui,
                panel_id.with("layers"),
                layer_area,
                state.layers_collapsed,
                chrome::LayerSettings {
                    menu: &mut opacity_menu,
                    visible: visible_layers,
                    substrate_visible: state.visibility.substrate,
                    substrate_opacity: &mut state.inspection.opacity.substrate,
                    opacity: &mut state.inspection.layers,
                },
                &layers,
            );
            layers_panel = rect;
            state.layers_collapsed ^= toggle;
            match choice {
                Some(chrome::LayerAction::Toggle(layer)) => {
                    state.toggle_layer(layer);
                    ui.ctx().request_repaint();
                }
                Some(chrome::LayerAction::EditColor(layer)) => color_layer = Some(layer),
                None => {}
            }

            if layers_panel.is_positive() {
                panel_area.min.y = layers_panel.bottom();
            }
            let filters = &mut state.visibility;
            let previous = *filters;
            let previous_colors = state.use_layout_copper;
            let (rect, toggle) = chrome::visibility_card(
                ui,
                panel_id.with("filters"),
                panel_area,
                state.filters_collapsed,
                filters,
                &mut state.use_layout_copper,
                &mut state.inspection.opacity,
                &mut opacity_menu,
            );
            if opacity_menu.reset {
                state.inspection.opacity = Default::default();
                state.inspection.layers.clear();
                ui.ctx().request_repaint();
            }
            filters_panel = rect;
            state.filters_collapsed ^= toggle;
            if previous != *filters || previous_colors != state.use_layout_copper {
                state.invalidate_scene();
                ui.ctx().request_repaint();
            }
        }
        let visible_layers = layers.iter().enumerate().fold(0, |visible, (index, (id, _, _))| {
            if state.layers.as_ref().is_some_and(|layers| layers.contains(id)) { visible | super::scene::layer_bit(index) } else { visible }
        });
        let completed_fill = board.filter(|_| state.visibility.pours || state.inspection.net.is_some()).and_then(|board| board.completed_zone_fill());
        let mut colors = super::scene::Colors::from_layout(&catalog, &layers, state.use_layout_copper);
        colors.1 = state.inspection.clone();
        if *state.colors != colors {
            state.invalidate_scene();
            state.colors = Arc::new(colors);
            state.color_generation = state.color_generation.wrapping_add(1);
        }
        let current = state.target.map(|target| Request {
            view: id,
            target,
            revision: self.session.revision(),
            net_inspected: state.inspection.net.is_some(),
            fill_generation: completed_fill.as_ref().map(|(generation, _)| *generation),
            library_generation: self.session.libraries().generation(),
            #[cfg(not(target_arch = "wasm32"))]
            scene: state.scene,
            color_generation: state.color_generation,
            visible_layers,
            visibility: state.visibility,
        });
        #[cfg(not(target_arch = "wasm32"))]
        let current_enclosure = state.enclosure_request(id);
        let input = snapshot.as_ref().map(|project| SceneInput {
            #[cfg(not(target_arch = "wasm32"))]
            enclosure: state.enclosure.clone(),
            #[cfg(not(target_arch = "wasm32"))]
            catalog: self.session.model_catalog(),
            // Partial snapshots are for interaction only, not for reuse or ray tracing.
            #[cfg(not(target_arch = "wasm32"))]
            bodies: state.displayed.and(state.bodies.clone()),
            project: Arc::clone(project),
            fill: completed_fill.map(|(_, fill)| fill),
            colors: Arc::clone(&state.colors),
        });
        if let (Some(request), Some(input)) = (current, input.as_ref())
            && state.request != current
        {
            state.error = None;
            #[cfg(not(target_arch = "wasm32"))]
            state.trace.clear_frames();
            if state.displayed == current {
                state.request = current;
            } else {
                match self.render_worker.start(ui.ctx(), host, request, input.clone(), state.pipeline.is_none(), state.mesh.is_none()) {
                    Ok(true) => state.request = current,
                    Ok(false) => {}
                    Err(error) => {
                        state.request = current;
                        state.error = Some(error);
                    }
                }
            }
        }
        let updating = current.is_some() && current != state.displayed;
        let tokens = Tokens::get();
        let painter = ui.painter().with_clip_rect(canvas);
        solidcraft_viewport_egui::paint_background(
            &painter,
            canvas,
            tokens.backdrop,
            None,
            pcbcraft_chrome::canvas_scheme::classic().background.lerp_to_gamma(tokens.backdrop, 0.6),
        );
        // The bar sits clear of the cards, the compass and what the window floats over the pane;
        // Zoom to Selection frames the parts the pane highlights. Fit and the notices keep above it.
        let card_rects = [browser, models, layers_panel, filters_panel, navigator];
        state.cards = Some(card_rects);
        let mut cards = card_rects.into_iter().chain(covered.iter().copied()).collect::<Vec<_>>();
        let bar = canvas_navigation::layout(workspace::catalog::uncovered(canvas, &cards), cfg!(not(target_arch = "wasm32")));
        cards.push(bar.rect);
        let clear = workspace::catalog::uncovered(canvas, &[bar.rect]);
        #[cfg(not(target_arch = "wasm32"))]
        if follow
            && !blocked
            && !state.fit
            && state.frame.is_none()
            && let Some((bounds, _, _)) = &state.mesh
        {
            let boxes = state.selection_boxes(&highlight);
            pan_to_selection(&mut state.camera, canvas, &cards, bounds, &boxes);
        }
        #[cfg(not(target_arch = "wasm32"))]
        let selection_frame = if !state.fit && state.mesh.is_some() {
            state.take_selection_frame(state.pipeline.is_some()).unwrap_or_else(|error| {
                state.zoom_notice = Some((ui.input(|input| input.time) + 5.0, error));
                None
            })
        } else {
            None
        };
        let zoom_notice = state.zoom_notice.and_then(|(until, message)| {
            let remaining = until - ui.input(|input| input.time);
            if remaining <= 0.0 {
                state.zoom_notice = None;
                return None;
            }
            ui.ctx().request_repaint_after(Duration::from_secs_f64(remaining));
            Some(message)
        });
        let Gesture { dragging, click } = if state.mesh.is_some() {
            navigate(ui, canvas, &cards, &mut state.camera, navigation, nav_toggle, focused && !blocked)
        } else {
            nav_toggle.reset_last_pos();
            Gesture::default()
        };
        if let Some((bounds, thickness, scene)) = state.mesh.as_ref()
            && let Some(pipeline) = state.pipeline.as_ref()
        {
            let nominal_thickness = *thickness == Thickness::NominalFallback;
            #[cfg(not(target_arch = "wasm32"))]
            let scene_bounds = *bounds;
            let notices = if bar.rect.is_positive() { Rect::from_min_max(canvas.min, egui::pos2(canvas.right(), bar.rect.top())) } else { canvas };
            #[cfg(not(target_arch = "wasm32"))]
            {
                clicked = click;
            }
            #[cfg(target_arch = "wasm32")]
            let _ = click;
            let compass_held = ui.is_enabled()
                && ui.input(|input| input.pointer.primary_down() && input.pointer.press_origin().is_some_and(|origin| navigator.contains(origin)));
            let navigating = dragging || compass_held;
            #[cfg(not(target_arch = "wasm32"))]
            let pixels_per_point = ui.ctx().pixels_per_point();
            #[cfg(not(target_arch = "wasm32"))]
            let image_rect = canvas.round_to_pixels(pixels_per_point);
            #[cfg(not(target_arch = "wasm32"))]
            let pixels = image_rect.size() * pixels_per_point;
            if std::mem::take(&mut state.fit) {
                fit_clear(&mut state.camera, bounds, canvas, clear);
                state.partial_fit = (state.displayed.is_none() && updating).then_some(state.camera);
            } else {
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(frame) = selection_frame {
                    fit_selection(&mut state.camera, &frame, canvas, &cards);
                    state.partial_fit = None;
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            let pose = raytrace::Pose::for_viewport(state.camera, pixels);
            #[cfg(not(target_arch = "wasm32"))]
            let has_selection = {
                state.copper_pass = if !state.inspection.active()
                    && !navigating
                    && state.trace.submitted == Some(pose)
                    && let Some(texture) = &state.trace.texture
                {
                    painter.image(texture.id(), image_rect, Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
                    pick::CopperPass::Traced
                } else {
                    gpu::paint(ui, canvas, &state.camera, bounds, state.key, scene, pipeline);
                    pick::CopperPass::Raster
                };
                let boxes = state.selection_boxes(&highlight);
                for outline in selection_outlines(canvas, &state.camera, &scene_bounds, &boxes) {
                    painter.add(egui::Shape::convex_polygon(outline, tokens.accent.gamma_multiply(0.2), egui::Stroke::new(1.5, tokens.accent)));
                }
                !boxes.is_empty()
            };
            #[cfg(target_arch = "wasm32")]
            gpu::paint(ui, canvas, &state.camera, bounds, state.key, scene, pipeline, navigating);
            #[cfg(target_arch = "wasm32")]
            let has_selection = false;
            // Keep the same compass and input in both rendering modes.
            let (right, up, back) = state.camera.basis();
            let (view, orbit) = chrome::compass(ui, navigator, [array(right), array(up), array(back)], &mut state.compass_drag);
            if let Some(step) = orbit {
                state.camera.orbit_unlimited(step.dx, step.dy);
                ui.ctx().request_repaint();
            }
            if let Some(view) = view {
                match view {
                    ViewAction::Home => {
                        state.orient(StandardView::Iso);
                        state.fit();
                    }
                    ViewAction::Snap { axis, .. } => snap_view(state, axis),
                    ViewAction::TurnAround => {
                        flip_board_view(&mut state.camera);
                        #[cfg(not(target_arch = "wasm32"))]
                        state.trace.clear_frames();
                    }
                }
                ui.ctx().request_repaint();
            }
            bar_rect = bar.rect;
            if let Some(command) = crate::editor_workspace::pane_navigation(ui, blocked, id, &bar, &name, has_selection, false) {
                if command == canvas_navigation::Command::ZoomToSelection {
                    frame_selection = true;
                } else if navigate_bar(&mut state.camera, command) {
                    state.fit();
                }
                ui.ctx().request_repaint();
            }
            if let Some(board) = board
                && (state.browser_collapsed || !browser.is_positive())
            {
                workspace::canvas_heading(
                    &painter,
                    canvas,
                    browser,
                    layers_panel.union(filters_panel).union(navigator),
                    board.name(),
                    "",
                    [tokens.text, tokens.text_dim],
                    None,
                );
            }
            if nominal_thickness {
                painter.text(
                    canvas.left_bottom() + egui::vec2(12.0, -12.0),
                    egui::Align2::LEFT_BOTTOM,
                    "Nominal thickness · 1.6 mm",
                    egui::FontId::proportional(tokens.font_label),
                    tokens.text_dim,
                );
            }
            #[cfg(not(target_arch = "wasm32"))]
            let trace = &mut state.trace;
            #[cfg(not(target_arch = "wasm32"))]
            if trace.enabled
                && !state.inspection.active()
                && !updating
                && !state.empty
                && trace.error.is_none()
                && let (Some(request), Some(input)) = (current, input)
            {
                let now = Instant::now();
                let pose = raytrace::Pose::for_viewport(state.camera, pixels);
                if trace.observe(pose, navigating, now) && trace.pending {
                    self.render_worker.raytrace.cancel(request);
                }
                update_trace(ui.ctx(), &mut self.render_worker.raytrace, trace, host, request, input, now);
            }
            #[cfg(target_arch = "wasm32")]
            let enclosure_notice: Option<(&str, bool)> = None;
            #[cfg(not(target_arch = "wasm32"))]
            let enclosure_notice = state.enclosure_error.as_deref().map(|error| (error, false)).or_else(|| {
                self.render_worker
                    .active_enclosure()
                    .filter(|job| Some(&job.request) == current_enclosure.as_ref())?
                    .progress
                    .message()
                    .map(|message| (message, true))
            });
            if let Some(message) = zoom_notice {
                paint_zoom_notice(ui, canvas, &cards, message);
            } else if let Some(error) = &state.error {
                chrome::render_notice(ui, notices, error, false);
            } else if let Some((message, busy)) = enclosure_notice {
                chrome::render_notice(ui, notices, message, busy);
            } else if updating {
                let progress = self.render_worker.preview_progress(current).unwrap_or("Updating 3D preview…");
                chrome::render_notice(ui, notices, progress, true);
            } else if state.empty {
                chrome::render_notice(ui, notices, "No visible board geometry.", false);
            } else {
                #[cfg(target_arch = "wasm32")]
                if state.skipped {
                    chrome::render_notice(ui, notices, "Some component models could not be displayed.", false);
                }
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(error) = &trace.error {
                    chrome::render_notice(ui, notices, error, false);
                } else if trace.pending
                    && trace.submitted.is_some()
                    && let Some(message) = current.and_then(|request| self.render_worker.raytrace.progress(request))
                {
                    chrome::render_notice(ui, notices, message, true);
                } else if state.bodies.as_ref().is_some_and(|bodies| bodies.skipped > 0) {
                    chrome::render_notice(ui, notices, "Some component models could not be displayed.", false);
                }
            }
        } else if let Some(message) = zoom_notice {
            paint_zoom_notice(ui, canvas, &cards, message);
        } else {
            match (&state.error, state.target, &state.mesh) {
                (Some(error), _, _) => chrome::render_notice(ui, canvas, error, false),
                (None, None, _) => chrome::render_notice(ui, canvas, "This project has no PCB.", false),
                (None, _, Some(_)) => chrome::render_notice(ui, canvas, "3D rendering requires a graphics device.", false),
                (None, Some(_), None) => {
                    let progress = self.render_worker.preview_progress(current).unwrap_or("Waiting for 3D preview…");
                    chrome::render_notice(ui, canvas, progress, true);
                }
            }
        }
        if focused && let Some(host) = self.views.hosts.get_mut(&host) {
            let cards = [browser, models, layers_panel, filters_panel];
            host.workspace_cards.extend(cards.into_iter().filter(Rect::is_positive));
            if window_area.is_some() {
                host.render_window_cards = Some((id, cards));
            }
        }
        if let Some(choice) = net_choice {
            if let Err(error) =
                self.views.set_net_probe(id, &self.session, choice.map(crate::net_highlight::Source::Board), self.preferences.selection_follow)
            {
                self.message = Some(error);
            }
            self.repaint_editors(ui.ctx());
        }
        if let Some(layer) = color_layer {
            self.begin_layer_color(id, layer.to_string());
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some((pointer, modifiers)) = clicked
            && let Err(error) = self.click_render(ui.ctx(), id, canvas, pointer, modifiers)
        {
            self.message = Some(error);
        }
        if frame_selection && let Err(error) = self.zoom_to_selection(ui.ctx(), id) {
            self.message = Some(error);
        }
        self.note_navigation_bar(bar_rect);
    }
}

/// Unmodified keyboard shortcuts for the focused 3D render pane, matching [`StandardView`].
const VIEW_SHORTCUTS: [(egui::Key, StandardView); 7] = [
    (egui::Key::Num1, StandardView::Top),
    (egui::Key::Num2, StandardView::Bottom),
    (egui::Key::Num3, StandardView::Front),
    (egui::Key::Num4, StandardView::Back),
    (egui::Key::Num5, StandardView::Left),
    (egui::Key::Num6, StandardView::Right),
    (egui::Key::Num0, StandardView::Iso),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RenderShortcut {
    Orient(StandardView),
    Fit,
}

/// Consume one key press only when no modifier key is held (unlike `InputState::consume_key`,
/// which ignores Shift on non-letter keys such as digits).
fn consume_unmodified_key(input: &mut egui::InputState, key: egui::Key) -> bool {
    let mut consumed = false;
    input.events.retain(|event| {
        if !consumed
            && let egui::Event::Key { key: event_key, pressed: true, modifiers, .. } = event
            && *event_key == key
            && modifiers.matches_exact(egui::Modifiers::NONE)
        {
            consumed = true;
            return false;
        }
        true
    });
    consumed
}

impl PcbApp {
    /// Named-view and fit keyboard shortcuts for the focused 3D render pane.
    fn render_shortcuts(&mut self, ctx: &Context) {
        if !ctx.input(|input| input.focused) || self.navigation_blocked() || egui::Popup::is_any_open(ctx) || ctx.egui_wants_keyboard_input() {
            return;
        }
        let id = self.views.active.id();
        let Some(state) = self.views.view_mut(id).and_then(|view| view.render.as_mut()) else { return };
        let action = ctx.input_mut(|input| {
            if !input.modifiers.is_none() {
                return None;
            }
            for (key, view) in VIEW_SHORTCUTS {
                if consume_unmodified_key(input, key) {
                    return Some(RenderShortcut::Orient(view));
                }
            }
            consume_unmodified_key(input, egui::Key::F).then_some(RenderShortcut::Fit)
        });
        match action {
            Some(RenderShortcut::Orient(view)) => {
                state.orient(view);
                self.repaint_editors(ctx);
            }
            Some(RenderShortcut::Fit) => {
                state.fit();
                self.repaint_editors(ctx);
            }
            None => {}
        }
    }
}

/// A ribbon control uses the shared tool presentation and icon set.
fn tool(icon: ToolIcon, label: &'static str, description: &'static str, enabled: bool) -> RibbonTool<'static> {
    RibbonTool { icon, label, description, shortcut: "", enabled, active: false, menu_check: None }
}

/// Schedule at most one GPU frame while retaining the newest camera and canvas aspect.
#[cfg(not(target_arch = "wasm32"))]
fn update_trace(
    ctx: &Context,
    worker: &mut raytrace::Worker,
    trace: &mut LiveTrace,
    host: HostId,
    request: Request,
    input: SceneInput,
    now: Instant,
) {
    let Some(settle) = trace.settle_remaining(now) else { return };
    if !settle.is_zero() {
        ctx.request_repaint_after(settle);
        return;
    }
    if worker.request().is_some() {
        ctx.request_repaint_after(Duration::from_millis(40));
        return;
    }
    let Some((pose, _)) = trace.pose else { return };
    match worker.start(ctx, host, request, input, pose) {
        Ok(()) => {
            trace.submitted = Some(pose);
            trace.pending = true;
        }
        Err(error) => {
            trace.error = Some(error);
            ctx.request_repaint();
        }
    }
}

/// Window-edge cards can cover a whole split pane. Paint above them without taking input.
fn paint_zoom_notice(ui: &Ui, canvas: Rect, cards: &[Rect], message: &str) {
    let pane = canvas.intersect(ui.clip_rect());
    if !pane.is_positive() {
        return;
    }
    let layer = egui::LayerId::new(egui::Order::Foreground, ui.make_persistent_id("zoom_notice"));
    let painter = ui.ctx().layer_painter(layer).with_clip_rect(pane);
    let t = Tokens::get();
    let font = egui::FontId::proportional(t.font_body);
    let text = painter.layout(message.to_owned(), font, t.text, (pane.width() - 24.0).max(1.0));
    let size = text.size() + egui::vec2(20.0, 12.0);
    let clear = workspace::catalog::uncovered(pane, cards);
    let area = if clear.width() >= size.x && clear.height() >= size.y { clear } else { pane };
    let y = (area.bottom() - 12.0 - size.y / 2.0).max(area.center().y);
    let panel = Rect::from_center_size(egui::pos2(area.center().x, y), size);
    painter.rect_filled(panel, t.radius_lg, t.panel);
    painter.galley(panel.min + egui::vec2(10.0, 6.0), text, t.text);
}

/// Unlike board Fit, a selection can move off the canvas centre to clear floating controls.
#[cfg(not(target_arch = "wasm32"))]
fn fit_selection(camera: &mut Camera, bounds: &Bounds, canvas: Rect, cards: &[Rect]) {
    let clear = workspace::catalog::uncovered(canvas, cards);
    let frame = if clear.is_positive() { clear } else { canvas };
    if !frame.is_positive() || !camera.fit_aspect(bounds, f64::from(frame.width() / frame.height())) {
        return;
    }
    let (w, h) = (f64::from(canvas.width()), f64::from(canvas.height()));
    let offset = frame.center() - canvas.center();
    camera.zoom_at(h / f64::from(frame.height()), None);
    // In perspective, near corners move farther than the target when panning. Check the
    // projected box and widen the centred fit if the pan would clip a corner.
    for _ in 0..4 {
        let mut shifted = *camera;
        shifted.pan(f64::from(offset.x), f64::from(offset.y), h);
        let mut scale = 1.0_f64;
        for corner in super::components::corners(bounds) {
            if let Some((x, y, _)) = shifted.to_screen(corner, w, h, bounds.diagonal().max(1.0)) {
                let delta = canvas.min + egui::vec2(x as f32, y as f32) - frame.center();
                scale = scale.max(f64::from(2.0 * (delta.x.abs() / frame.width()).max(delta.y.abs() / frame.height())));
            }
        }
        if scale <= 1.0 {
            *camera = shifted;
            return;
        }
        camera.zoom_at(scale * 1.05, None);
    }
    camera.pan(f64::from(offset.x), f64::from(offset.y), h);
}

/// Fit `bounds` inside `clear`, the part of `canvas` the navigation bar leaves free. The board's
/// centre stays the camera target in the middle of the canvas, the orbit pivot, so the
/// bounds are framed in the largest canvas-centred area inside `clear` and the view is widened
/// by the share of the canvas height that area leaves out. Without such an area the whole
/// canvas is used.
fn fit_clear(camera: &mut Camera, bounds: &Bounds, canvas: Rect, clear: Rect) {
    let c = canvas.center();
    let half = egui::vec2((c.x - clear.left()).min(clear.right() - c.x), (c.y - clear.top()).min(clear.bottom() - c.y));
    let frame = Rect::from_center_size(c, 2.0 * half);
    let frame = if clear.is_positive() && frame.is_positive() { frame } else { canvas };
    if camera.fit_aspect(bounds, f64::from(frame.width() / frame.height())) {
        camera.zoom_at(f64::from(canvas.height() / frame.height()), None);
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod reveal;
#[cfg(not(target_arch = "wasm32"))]
use reveal::pan_to_selection;

/// The screen outlines of `boxes` in the scene frame, seen through `camera` on `canvas`. A box
/// with a corner behind the camera is left out; `scene` sizes the depth range only.
#[cfg(not(target_arch = "wasm32"))]
fn selection_outlines(canvas: Rect, camera: &Camera, scene: &Bounds, boxes: &[Bounds]) -> Vec<Vec<egui::Pos2>> {
    let (w, h) = (f64::from(canvas.width()), f64::from(canvas.height()));
    let radius = scene.diagonal().max(1.0);
    boxes
        .iter()
        .filter_map(|bounds| {
            let points = super::components::corners(bounds)
                .into_iter()
                .map(|corner| camera.to_screen(corner, w, h, radius).map(|(x, y, _)| canvas.min + egui::vec2(x as f32, y as f32)))
                .collect::<Option<Vec<_>>>()?;
            let outline = pick::hull(points);
            (!outline.is_empty()).then_some(outline)
        })
        .collect()
}

/// Step the orbit camera's distance by the editors' zoom step for a navigation bar command;
/// true when the command asks for Fit, which needs the displayed bounds and the pane's aspect.
/// Zoom to Selection is the pane's own: it frames the highlighted parts.
fn navigate_bar(camera: &mut Camera, command: canvas_navigation::Command) -> bool {
    let step = f64::from(crate::canvas_camera::ZOOM_STEP);
    match command {
        canvas_navigation::Command::ZoomIn => camera.zoom_at(1.0 / step, None),
        canvas_navigation::Command::ZoomOut => camera.zoom_at(step, None),
        canvas_navigation::Command::Fit => return true,
        canvas_navigation::Command::ZoomToSelection => {}
    }
    false
}

/// What the pointer did on the canvas in one frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Gesture {
    /// A canvas drag or button-free navigation motion is under way.
    dragging: bool,
    /// Where a primary click landed clear of the controls, with the modifiers held.
    click: Option<(egui::Pos2, egui::Modifiers)>,
}

/// Intersect the starting pointer ray with the view plane through the orbit target.
/// This works over empty space too, without picking scene geometry on each motion.
fn zoom_anchor(camera: &Camera, canvas: Rect, point: egui::Pos2) -> Option<solidcore_record::Vec3> {
    use solidcraft_viewport::vec::Vec3Ops;
    if !canvas.is_positive() {
        return None;
    }
    let offset = point - canvas.min;
    let (origin, direction) = camera.ray(f64::from(offset.x), f64::from(offset.y), f64::from(canvas.width()), f64::from(canvas.height()));
    let normal = camera.basis().2;
    let distance = (camera.target - origin).dot(normal) / direction.dot(normal);
    distance.is_finite().then(|| origin + direction * distance)
}

/// Read pointer motion from this canvas only. Left drag orbits, middle drag pans, and a left
/// click that does not move past the drag threshold is reported for picking.
/// Active navigation modes pan, orbit, or zoom without holding a button.
fn navigate(
    ui: &Ui,
    canvas: Rect,
    controls: &[Rect],
    camera: &mut Camera,
    navigation: crate::preferences::Navigation,
    nav_toggle: &mut crate::nav_mode::NavToggleState,
    nav_enabled: bool,
) -> Gesture {
    if !ui.is_enabled() {
        nav_toggle.reset_last_pos();
        return Gesture::default();
    }
    let response = ui.interact(canvas, ui.scope_id().with("orbit_board"), egui::Sense::click_and_drag());
    let (origin, hovered, scroll, button_held) = ui.input(|input| {
        (
            input.pointer.press_origin(),
            input.pointer.hover_pos(),
            input.smooth_scroll_delta.y,
            input.pointer.primary_down() || input.pointer.middle_down(),
        )
    });
    let over_controls = |point| controls.iter().any(|rect| rect.contains(point));
    let canvas_gesture = origin.is_some_and(|point| !over_controls(point));
    if canvas_gesture {
        let d = response.drag_delta();
        if response.dragged_by(egui::PointerButton::Primary) {
            camera.orbit_unlimited(f64::from(d.x), f64::from(d.y));
        } else if response.dragged_by(egui::PointerButton::Middle) {
            camera.pan(f64::from(d.x), f64::from(d.y), f64::from(canvas.height()));
        }
    }
    if response.contains_pointer() && hovered.is_some_and(|point| !over_controls(point)) && scroll != 0.0 {
        camera.zoom_at((-f64::from(scroll) * 0.003).exp(), None);
    }
    let mut mode_moving = false;
    if let Some((mode, delta)) = nav_toggle.step_motion(ui.ctx(), nav_enabled, hovered, true) {
        match mode {
            crate::nav_mode::NavMode::Pan if delta != egui::Vec2::ZERO => {
                camera.pan(f64::from(delta.x), f64::from(delta.y), f64::from(canvas.height()));
                mode_moving = true;
            }
            crate::nav_mode::NavMode::Orbit if delta != egui::Vec2::ZERO => {
                camera.orbit_unlimited(f64::from(delta.x), f64::from(delta.y));
                mode_moving = true;
            }
            crate::nav_mode::NavMode::Zoom if delta.y != 0.0 => {
                let dir = if navigation.reverse_zoom { -1.0 } else { 1.0 };
                let factor = (f64::from(delta.y) * f64::from(crate::nav_mode::ZOOM_SENSITIVITY) * f64::from(navigation.zoom_speed()) * dir).exp();
                let anchor = match navigation.zoom_around {
                    crate::ZoomAround::Pointer => nav_toggle.anchor.and_then(|point| zoom_anchor(camera, canvas, point)),
                    crate::ZoomAround::Center => None,
                };
                camera.zoom_at(factor, anchor);
                mode_moving = true;
            }
            _ => {}
        }
        if mode_moving {
            ui.ctx().request_repaint();
        }
    }
    // egui clears press_origin on release. The response owns the click; exclude overlays
    // at its interaction position rather than requiring a button still held down.
    let click = response
        .clicked_by(egui::PointerButton::Primary)
        .then(|| response.interact_pointer_pos())
        .flatten()
        .filter(|&point| !over_controls(point))
        .map(|point| (point, ui.input(|input| input.modifiers)));
    Gesture { dragging: (button_held && response.is_pointer_button_down_on() && canvas_gesture) || mode_moving, click }
}

/// Look from the opposite side without changing the pivot, magnification or screen up.
fn flip_board_view(camera: &mut Camera) {
    camera.rotate_in_view(solidcore_record::Vec3::new(0., std::f64::consts::PI, 0.));
}

/// Match the shared compass gesture by reversing when the selected axis already faces the camera.
fn snap_view(state: &mut State, axis: &str) {
    let (view, opposite) = match axis {
        "x" => (StandardView::Right, StandardView::Left),
        "-x" => (StandardView::Left, StandardView::Right),
        "y" => (StandardView::Back, StandardView::Front),
        "-y" => (StandardView::Front, StandardView::Back),
        "z" => (StandardView::Top, StandardView::Bottom),
        "-z" => (StandardView::Bottom, StandardView::Top),
        _ => return,
    };
    state.orient(if state.camera.aligned_standard_view(1e-5) == Some(view) { opposite } else { view });
}

/// Pass the shared camera's basis to the toolkit without a renderer dependency in chrome.
fn array(v: solidcore_record::Vec3) -> [f64; 3] {
    [v.x, v.y, v.z]
}

/// Step the harness until the current revision's preview result arrives or the wait expires.
#[cfg(test)]
pub(crate) fn wait_for_preview(h: &mut egui_kittest::Harness<'_, PcbApp>) {
    wait_for_preview_matching(h, |_| true);
}

/// Wait for the requested presentation when an older result is already on screen.
///
/// Panics after 30 s. The deadline only guards against a hung worker; fill previews take
/// several seconds while the full app suite runs in parallel.
#[cfg(test)]
fn wait_for_preview_matching(h: &mut egui_kittest::Harness<'_, PcbApp>, matches: impl Fn(Request) -> bool) {
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        h.step();
        let app = h.state();
        if let Some(state) = &app.views.active.render
            && state.request.is_some_and(|request| request.revision == app.session.revision() && matches(request))
            && (state.error.is_some() || state.mesh.is_some() && state.displayed == state.request)
        {
            break;
        }
        assert!(
            Instant::now() < until,
            "3D preview did not settle: {:?}",
            app.views.active.render.as_ref().map(|state| (state.request, &state.error)),
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    mod populated;
    use super::super::copper;
    use super::*;
    use crate::tests::{click, click_canvas_at, harness, queue_click, resistor_at_origin, resistor_with_board_at_origin};
    use egui_kittest::kittest::{NodeT, Queryable};
    use pcbcraft_board_solid::display_board;
    use pcbcraft_engine::{
        Session,
        board::{
            drawing::ADD_DRAWING,
            setup::{LayerPurpose, Side},
        },
    };
    use serde_json::json;
    use solidcore_record::Vec3;

    #[test]
    fn forked_preview_keeps_custom_camera_on_first_render() {
        let mut h = harness();
        h.state_mut().run("project.new", &json!({"create_board": true}));
        let session = &mut h.state_mut().session;
        session.apply("pcb.initialize_board_setup", &json!({"copper_layers": 2, "expected_revision": session.revision()})).unwrap();
        outline(session, [[0, 0], [50_000_000, 0], [50_000_000, 30_000_000], [0, 30_000_000]]);
        let ctx = h.ctx.clone();
        h.state_mut().place_render(&ctx, Placement::Here).unwrap();
        wait_for_preview(&mut h);
        let state = h.state_mut().views.active.render.as_mut().unwrap();
        state.camera.orbit(40., -15.);
        state.camera.pan(100., 0., 600.);
        state.fit = false;
        let camera = state.camera;
        let fork = state.fork();
        assert_ne!(fork.scene, state.scene);
        *state = fork;
        wait_for_preview(&mut h);
        let state = h.state().views.active.render.as_ref().unwrap();
        assert!(!state.fit);
        assert_eq!(state.camera, camera);
    }

    fn wait_for_enclosure(app: &mut PcbApp, ctx: &Context) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.render_worker.enclosure_busy() {
            app.poll_enclosure(ctx);
            assert!(Instant::now() < deadline, "STEP preview slot was not released");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Import a real STEP reference into an offset board's preview and simulate a late result
    /// after clearing. Fit changes; the board coordinate frame, document and revision do not.
    #[test]
    fn step_enclosure_updates_fit_without_editing_the_board_or_adopting_stale_results() {
        let mut h = harness();
        h.state_mut().run("project.new", &json!({"create_board":true}));
        let session = &mut h.state_mut().session;
        session.apply("pcb.initialize_board_setup", &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        outline(session, [[5_000_000, -3_000_000], [55_000_000, -3_000_000], [55_000_000, 27_000_000], [5_000_000, 27_000_000]]);
        let before = session.inspect();
        let revision = session.revision();
        let ctx = h.ctx.clone();
        h.state_mut().place_render(&ctx, Placement::Here).unwrap();
        wait_for_preview(&mut h);
        let id = h.state().views.active.id();
        let state = h.state().views.active.render.as_ref().unwrap();
        let request = state.enclosure_request(id).unwrap();
        let (bare, _, _) = state.mesh.as_ref().unwrap();
        let bare = (bare.min.x, bare.max.x);
        assert!((bare.0 + 25.0).abs() < 0.001 && (bare.1 - 25.0).abs() < 0.001);

        let body = pcbcraft_geometry::Body::cuboid("Reference", [70_000_000, -10_000_000, 0], [10_000_000; 3]).unwrap();
        let bytes = pcbcraft_geometry::write_step("Reference", &[body]).unwrap();
        let preview = Arc::new(pcbcraft_board_solid::enclosure::preview(&bytes, StepPlacement::default()).unwrap());
        // Bypass only the OS picker; use the real asynchronous completion and scene rebuild.
        let finish = |app: &mut PcbApp, request, result| {
            app.render_worker.enclosure = Some(enclosure::Job::start_with(&ctx, app.views.host, request, move |_| result));
            wait_for_enclosure(app, &ctx);
        };
        finish(h.state_mut(), request, Ok(Some(Arc::clone(&preview))));
        wait_for_preview(&mut h);
        let state = h.state().views.active.render.as_ref().unwrap();
        let (combined, _, _) = state.mesh.as_ref().unwrap();
        assert!((combined.min.x - bare.0).abs() < 0.001 && (combined.max.x - 50.0).abs() < 0.001);
        let imported_request = state.enclosure_request(id).unwrap();
        finish(h.state_mut(), imported_request.clone(), Err("unreadable file".into()));
        assert!(h.state().views.active.render.as_ref().unwrap().enclosure.is_some());
        h.state_mut().views.active.render.as_mut().unwrap().replace_enclosure(None);
        finish(h.state_mut(), imported_request, Ok(Some(preview)));
        wait_for_preview(&mut h);
        let state = h.state().views.active.render.as_ref().unwrap();
        assert!(state.enclosure.is_none());
        let (restored, _, _) = state.mesh.as_ref().unwrap();
        assert!((restored.min.x - bare.0).abs() < 0.001 && (restored.max.x - bare.1).abs() < 0.001);
        assert_eq!(h.state().session.revision(), revision);
        assert_eq!(h.state().session.inspect(), before);
    }

    #[test]
    fn step_enclosure_rejects_a_missing_board_even_when_the_pane_still_targets_it() {
        let mut h = harness();
        h.state_mut().run("project.new", &json!({"create_board": true}));
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.place_render(&ctx, Placement::Here).unwrap();
        let id = app.views.active.id();
        let state = app.views.active.render.as_mut().unwrap();
        // Model the pane and job left behind after the target disappears from the project.
        let target = state.target.as_mut().unwrap();
        target.board = Uuid::from_u128(target.board.as_u128() ^ 1);
        state.enclosure_error = Some("Previous import failed".into());
        let request = state.enclosure_request(id).unwrap();
        assert!(!app.enclosure_job_current(&request));
        app.poll_enclosure(&ctx);
        assert!(app.views.active.render.as_ref().unwrap().enclosure_error.is_none());
    }

    #[test]
    fn step_enclosure_drops_loaded_and_pending_references_on_undoable_project_replacement() {
        let mut h = harness();
        h.state_mut().run("project.new", &json!({"create_board": true}));
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.place_render(&ctx, Placement::Here).unwrap();
        let id = app.views.active.id();
        let root = app.session.history_root_revision();
        let body = pcbcraft_geometry::Body::cuboid("Reference", [0; 3], [8_000_000; 3]).unwrap();
        let bytes = pcbcraft_geometry::write_step("Reference", &[body]).unwrap();
        let preview = Arc::new(pcbcraft_board_solid::enclosure::preview(&bytes, StepPlacement::default()).unwrap());
        let state = app.views.active.render.as_mut().unwrap();
        state.replace_enclosure(Some(preview));
        state.enclosure_error = Some("Previous import failed".into());
        let request = state.enclosure_request(id).unwrap();
        assert!(app.enclosure_job_current(&request));
        let (sender, receiver) = mpsc::channel::<()>();
        let job = enclosure::Job::start_with(&ctx, app.views.host, request.clone(), move |_| {
            let _ = receiver.recv_timeout(Duration::from_secs(10));
            Ok(None)
        });
        let cancel = Arc::clone(&job.cancel);
        app.render_worker.enclosure = Some(job);
        assert!(app.render_worker.enclosure_busy());

        app.session.apply("project.new", &json!({"create_board": true})).unwrap();
        assert_eq!(app.session.history_root_revision(), root);
        assert_ne!(app.session.project().unwrap().id(), request.target.project);
        assert!(!app.enclosure_job_current(&request));
        app.poll_enclosure(&ctx);
        assert!(cancel.load(Ordering::Acquire));
        // The slot stays held until the cancelled worker actually exits.
        assert!(app.render_worker.enclosure_busy());
        drop(sender);
        wait_for_enclosure(app, &ctx);
        let state = app.views.active.render.as_ref().unwrap();
        assert!(state.enclosure.is_none());
        assert!(state.enclosure_error.is_none());
    }

    /// Leaving and re-entering 3D on the same pane must discard a pending STEP import,
    /// even when the project, board and revision stayed the same.
    #[test]
    fn step_enclosure_drops_pending_import_when_render_workspace_reopens() {
        let mut h = harness();
        h.state_mut().run("project.new", &json!({"create_board": true}));
        let session = &mut h.state_mut().session;
        session.apply("pcb.initialize_board_setup", &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        outline(session, [[0, 0], [50_000_000, 0], [50_000_000, 30_000_000], [0, 30_000_000]]);
        let body = pcbcraft_geometry::Body::cuboid("Reference", [0; 3], [8_000_000; 3]).unwrap();
        let bytes = pcbcraft_geometry::write_step("Reference", &[body]).unwrap();
        let preview = Arc::new(pcbcraft_board_solid::enclosure::preview(&bytes, StepPlacement::default()).unwrap());
        let ctx = h.ctx.clone();
        h.state_mut().enter_workspace(&ctx, "render", Placement::Here).unwrap();
        wait_for_preview(&mut h);
        let id = h.state().views.active.id();
        let original = h.state().views.active.render.as_ref().unwrap().enclosure_request(id).unwrap();
        let (sender, receiver) = mpsc::channel();
        let job = enclosure::Job::start_with(&ctx, h.state().views.host, original.clone(), move |_| {
            receiver.recv_timeout(Duration::from_secs(30)).unwrap()
        });
        let cancel = Arc::clone(&job.cancel);
        h.state_mut().render_worker.enclosure = Some(job);

        h.state_mut().enter_workspace(&ctx, "board", Placement::Here).unwrap();
        // Workspace changes are queued until the current frame finishes on all hosts.
        h.step();
        assert!(h.state().views.active.render.is_none());
        h.state_mut().enter_workspace(&ctx, "render", Placement::Here).unwrap();
        wait_for_preview(&mut h);
        let state = h.state().views.active.render.as_ref().unwrap();
        let reopened = state.enclosure_request(id).unwrap();
        assert_eq!((reopened.view, reopened.target, reopened.root_revision), (original.view, original.target, original.root_revision));
        // Leaving and reopening 3D cancels the stale job while keeping the slot until exit.
        assert!(cancel.load(Ordering::Acquire));
        assert!(h.state().render_worker.enclosure_busy());

        // Even if the cancelled worker finishes with a preview, the result is discarded and the slot is freed.
        sender.send(Ok(Some(preview))).unwrap();
        wait_for_enclosure(h.state_mut(), &ctx);
        let state = h.state().views.active.render.as_ref().unwrap();
        assert!(state.enclosure.is_none());
        assert!(state.enclosure_error.is_none());
        assert_ne!(state.enclosure_request(id).as_ref(), Some(&original));
    }

    /// Clearing a reference cancels the background decode worker, holds the worker slot until
    /// that obsolete thread exits so concurrent STEP imports cannot overlap, and then releases
    /// the slot for another pane.
    #[test]
    fn step_enclosure_cancels_stalled_import_and_releases_slot_for_other_pane() {
        let mut h = harness();
        h.state_mut().run("project.new", &json!({"create_board": true}));
        let session = &mut h.state_mut().session;
        session.apply("pcb.initialize_board_setup", &json!({"copper_layers": 2, "expected_revision": session.revision()})).unwrap();
        outline(session, [[0, 0], [50_000_000, 0], [50_000_000, 30_000_000], [0, 30_000_000]]);
        let ctx = h.ctx.clone();
        h.state_mut().place_render(&ctx, Placement::Here).unwrap();
        let pane_a = h.state().views.active.id();
        wait_for_preview(&mut h);

        let body_a = pcbcraft_geometry::Body::cuboid("RefA", [0; 3], [8_000_000; 3]).unwrap();
        let preview_a = Arc::new(
            pcbcraft_board_solid::enclosure::preview(&pcbcraft_geometry::write_step("RefA", &[body_a]).unwrap(), StepPlacement::default()).unwrap(),
        );
        h.state_mut().views.view_mut(pane_a).unwrap().render.as_mut().unwrap().replace_enclosure(Some(Arc::clone(&preview_a)));
        wait_for_preview(&mut h);

        // Open a second 3D render pane beside pane A.
        h.state_mut().place_render(&ctx, Placement::Beside).unwrap();
        let pane_b = h.state().views.active.id();
        assert_ne!(pane_a, pane_b);
        wait_for_preview(&mut h);
        let host = h.state().views.host;

        let dir = tempfile::tempdir().unwrap();
        let path_b = dir.path().join("ref_b.step");
        let body_b = pcbcraft_geometry::Body::cuboid("RefB", [10_000_000, 0, 0], [8_000_000; 3]).unwrap();
        std::fs::write(&path_b, pcbcraft_geometry::write_step("RefB", &[body_b]).unwrap()).unwrap();

        // Hold the worker in its notification callback, after it has sent a successful result.
        let req_a = h.state().views.view(pane_a).unwrap().render.as_ref().unwrap().enclosure_request(pane_a).unwrap();
        let (sent, received) = mpsc::channel();
        let (release, hold) = mpsc::channel();
        let job = enclosure::Job::spawn(
            req_a,
            Progress::new(&ctx, host, "test"),
            move |_, _| Ok(Some(preview_a)),
            move |_| {
                sent.send(()).unwrap();
                hold.recv_timeout(Duration::from_secs(10)).unwrap();
            },
        )
        .unwrap();
        h.state_mut().render_worker.enclosure = Some(job);
        received.recv_timeout(Duration::from_secs(5)).unwrap();
        h.state_mut().poll_enclosure(&ctx);
        assert!(h.state().render_worker.active_enclosure().is_some());
        let refused = h.state_mut().preview_step(&ctx, pane_b, Some(path_b.clone()), false).unwrap_err();
        assert!(refused.contains("still loading"), "{refused}");

        // Neither Clear nor a subsequent poll can release the slot based on receipt alone.
        h.state_mut().clear_step(&ctx, pane_a).unwrap();
        h.state_mut().poll_enclosure(&ctx);
        assert!(h.state().render_worker.enclosure_busy());
        assert!(h.state().render_worker.active_enclosure().is_none());
        let refused = h.state_mut().preview_step(&ctx, pane_b, Some(path_b.clone()), false).unwrap_err();
        assert!(refused.contains("still stopping"), "{refused}");

        release.send(()).unwrap();
        wait_for_enclosure(h.state_mut(), &ctx);
        h.state_mut().preview_step(&ctx, pane_b, Some(path_b), false).unwrap();
        wait_for_enclosure(h.state_mut(), &ctx);
        assert!(h.state().views.view(pane_a).unwrap().render.as_ref().unwrap().enclosure.is_none());
        assert!(h.state().views.view(pane_b).unwrap().render.as_ref().unwrap().enclosure.is_some());
    }

    /// Clearing a STEP import stalled in filesystem I/O abandons that read into the bounded
    /// stalled-read pool so another pane can preview an unrelated file immediately, while
    /// blocking the abandoned thread from entering STEP decoding if OS I/O later returns.
    /// Once `MAX_STALLED_STEP_READS` reads remain stalled, further imports are refused until one
    /// finishes and is reaped.
    #[test]
    fn step_enclosure_abandons_stalled_read_for_other_pane_and_bounds_pool() {
        let mut h = harness();
        h.state_mut().run("project.new", &json!({"create_board": true}));
        let session = &mut h.state_mut().session;
        session.apply("pcb.initialize_board_setup", &json!({"copper_layers": 2, "expected_revision": session.revision()})).unwrap();
        outline(session, [[0, 0], [50_000_000, 0], [50_000_000, 30_000_000], [0, 30_000_000]]);
        let ctx = h.ctx.clone();
        h.state_mut().place_render(&ctx, Placement::Here).unwrap();
        let pane_a = h.state().views.active.id();
        wait_for_preview(&mut h);
        h.state_mut().place_render(&ctx, Placement::Beside).unwrap();
        let pane_b = h.state().views.active.id();
        assert_ne!(pane_a, pane_b);
        wait_for_preview(&mut h);
        let host = h.state().views.host;

        let dir = tempfile::tempdir().unwrap();
        let path_b = dir.path().join("ref_b.step");
        let body_b = pcbcraft_geometry::Body::cuboid("RefB", [10_000_000, 0, 0], [8_000_000; 3]).unwrap();
        let bytes_b = pcbcraft_geometry::write_step("RefB", &[body_b]).unwrap();
        std::fs::write(&path_b, &bytes_b).unwrap();

        let req_a = h.state().views.view(pane_a).unwrap().render.as_ref().unwrap().enclosure_request(pane_a).unwrap();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let entered_decode = Arc::new(AtomicBool::new(false));
        let entered_decode_w = Arc::clone(&entered_decode);
        let stalled_bytes = bytes_b.clone();
        h.state_mut().render_worker.enclosure = Some(enclosure::Job::start_with_reader(
            &ctx,
            host,
            req_a.clone(),
            move |_| {
                started_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
                Ok(Some(stalled_bytes))
            },
            move |_, _| {
                entered_decode_w.store(true, Ordering::SeqCst);
                Ok(None)
            },
        ));
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        // While active, another pane cannot start a concurrent STEP preview.
        let refused = h.state_mut().preview_step(&ctx, pane_b, Some(path_b.clone()), false).unwrap_err();
        assert!(refused.contains("still loading"), "{refused}");

        // Clearing pane A abandons the stalled read immediately and frees pane B to import.
        h.state_mut().clear_step(&ctx, pane_a).unwrap();
        assert!(!h.state().render_worker.enclosure_busy());
        assert_eq!(h.state().render_worker.stalled_enclosure_reads.len(), 1);
        h.state_mut().preview_step(&ctx, pane_b, Some(path_b.clone()), false).unwrap();
        wait_for_enclosure(h.state_mut(), &ctx);
        assert!(h.state().views.view(pane_a).unwrap().render.as_ref().unwrap().enclosure.is_none());
        assert!(h.state().views.view(pane_b).unwrap().render.as_ref().unwrap().enclosure.is_some());
        wait_for_preview(&mut h);

        // When the stalled OS read eventually returns bytes, it exits without entering decode and is reaped.
        release_tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !h.state().render_worker.stalled_enclosure_reads.is_empty() {
            h.state_mut().poll_enclosure(&ctx);
            assert!(Instant::now() < deadline, "finished stalled read was not reaped");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!entered_decode.load(Ordering::SeqCst), "abandoned read must never enter STEP decoding");

        // Abandoning MAX_STALLED_STEP_READS reads fills the bounded pool and refuses further previews.
        let mut releasers = Vec::with_capacity(MAX_STALLED_STEP_READS);
        for _ in 0..MAX_STALLED_STEP_READS {
            let (tx, rx) = mpsc::channel();
            let (rel_tx, rel_rx) = mpsc::channel();
            let entered = Arc::clone(&entered_decode);
            h.state_mut().render_worker.enclosure = Some(enclosure::Job::start_with_reader(
                &ctx,
                host,
                req_a.clone(),
                move |_| {
                    tx.send(()).unwrap();
                    let _ = rel_rx.recv_timeout(Duration::from_secs(10));
                    Ok(Some(Vec::new()))
                },
                move |_, _| {
                    entered.store(true, Ordering::SeqCst);
                    Ok(None)
                },
            ));
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
            h.state_mut().clear_step(&ctx, pane_a).unwrap();
            releasers.push(rel_tx);
        }
        assert_eq!(h.state().render_worker.stalled_enclosure_reads.len(), MAX_STALLED_STEP_READS);
        assert!(h.state().render_worker.enclosure_busy());
        let full = h.state_mut().preview_step(&ctx, pane_b, Some(path_b.clone()), false).unwrap_err();
        assert!(full.contains("Too many earlier STEP file reads are still stalled"), "{full}");

        // Releasing one stalled read frees room for pane B to preview again.
        releasers.remove(0).send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while h.state().render_worker.enclosure_stalled_full() {
            h.state_mut().poll_enclosure(&ctx);
            assert!(Instant::now() < deadline, "released stalled read was not reaped");
            std::thread::sleep(Duration::from_millis(5));
        }
        h.state_mut().preview_step(&ctx, pane_b, Some(path_b), false).unwrap();
        wait_for_enclosure(h.state_mut(), &ctx);

        for rel in releasers {
            let _ = rel.send(());
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while !h.state().render_worker.stalled_enclosure_reads.is_empty() {
            h.state_mut().poll_enclosure(&ctx);
            assert!(Instant::now() < deadline, "remaining stalled reads were not reaped");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!entered_decode.load(Ordering::SeqCst));
    }

    /// Clear STEP is enabled during a pending initial import and cancels it immediately.
    #[test]
    fn clear_step_button_cancels_pending_initial_import() {
        let mut h = harness();
        h.state_mut().run("project.new", &json!({"create_board": true}));
        let session = &mut h.state_mut().session;
        session.apply("pcb.initialize_board_setup", &json!({"copper_layers": 2, "expected_revision": session.revision()})).unwrap();
        outline(session, [[0, 0], [50_000_000, 0], [50_000_000, 30_000_000], [0, 30_000_000]]);
        let ctx = h.ctx.clone();
        h.state_mut().enter_workspace(&ctx, "render", Placement::Here).unwrap();
        wait_for_preview(&mut h);
        let id = h.state().views.active.id();
        let host = h.state().views.host;
        let request = h.state().views.active.render.as_ref().unwrap().enclosure_request(id).unwrap();
        let exited = Arc::new(AtomicBool::new(false));
        let exited_w = Arc::clone(&exited);
        h.state_mut().render_worker.enclosure = Some(enclosure::Job::start_with(&ctx, host, request, move |cancel| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !cancel.load(Ordering::Acquire) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            exited_w.store(true, Ordering::Release);
            Ok(None)
        }));
        h.step();
        // Ribbon tools are labelled for AccessKit by their tooltip; this one names the pending cancel.
        queue_click(&mut h, "Cancel the pending STEP preview");
        h.step();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !exited.load(Ordering::Acquire) || h.state().render_worker.enclosure_busy() {
            h.state_mut().poll_enclosure(&ctx);
            assert!(Instant::now() < deadline, "Clear STEP did not cancel pending initial import and release its slot");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Live clients load, inspect and clear a STEP reference without the OS picker. A refused
    /// file keeps the shown reference, one import runs at a time, and the project is unchanged.
    #[test]
    fn window_commands_preview_inspect_and_clear_a_step_reference() {
        let mut h = harness();
        h.state_mut().run("project.new", &json!({"create_board": true}));
        let session = &mut h.state_mut().session;
        session.apply("pcb.initialize_board_setup", &json!({"copper_layers": 2, "expected_revision": session.revision()})).unwrap();
        outline(session, [[0, 0], [50_000_000, 0], [50_000_000, 30_000_000], [0, 30_000_000]]);
        let before = session.inspect();
        let ctx = h.ctx.clone();
        let other = h.state().views.active.id().0;
        h.state_mut().place_render(&ctx, Placement::Beside).unwrap();
        let id = h.state().views.active.id();
        let view = id.0;
        let reference = |h: &egui_kittest::Harness<'_, PcbApp>| {
            let inspection = crate::window_commands::inspect_editor(h.state());
            let entry = inspection["views"].as_array().unwrap().iter().find(|entry| entry["id"] == view).unwrap();
            entry["render"]["step_reference"].clone()
        };
        let settle = |h: &mut egui_kittest::Harness<'_, PcbApp>| {
            let until = Instant::now() + Duration::from_secs(30);
            while reference(h)["pending"] == true {
                assert!(Instant::now() < until, "STEP import did not settle");
                h.step();
                std::thread::sleep(Duration::from_millis(5));
            }
            reference(h)
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("enclosure.step");
        // Y-up in the file: +Y becomes board +Z and +Z becomes board -Y.
        let body = pcbcraft_geometry::Body::cuboid("Enclosure", [8_000_000, 2_000_000, -64_000_000], [100_000_000, 20_000_000, 60_000_000]).unwrap();
        let bytes = pcbcraft_geometry::write_step("Enclosure", &[body]).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let load = json!({"view": view, "path": path, "y_up": true});

        assert!(h.state_mut().run_window_command(&ctx, "app.preview_step", &load).unwrap_err().contains("not ready"));
        wait_for_preview(&mut h);
        let empty =
            json!({"source": null, "occurrences": null, "bounds": null, "request_id": null, "pending": false, "progress": null, "error": null});
        assert_eq!(reference(&h), empty);
        for (command, params) in [
            ("app.preview_step", json!({"view": view, "path": "enclosure.step"})),
            ("app.preview_step", json!({"view": view})),
            ("app.preview_step", json!({"view": other, "path": path})),
            ("app.inspect_step", json!({"view": other})),
            ("app.clear_step", json!({"view": other})),
        ] {
            assert!(h.state_mut().run_window_command(&ctx, command, &params).is_err(), "{command} {params}");
        }
        // Non-STEP suffixes fail immediately before spawning a worker or touching the filesystem.
        for bad_name in ["notes.txt", "no_extension", "enclosure.step.bak"] {
            let bad = dir.path().join(bad_name);
            let error = h.state_mut().run_window_command_result(&ctx, "app.preview_step", &json!({"view": view, "path": bad})).unwrap_err();
            assert_eq!(error, "Choose a .step or .stp file.", "{bad_name}");
            assert_eq!(reference(&h), empty);
            assert!(h.state().render_worker.enclosure.is_none());
        }
        let initial_inspect = h.state_mut().run_window_command_result(&ctx, "app.inspect_step", &json!({"view": view})).unwrap().unwrap();
        let mut expected_initial = empty.clone();
        expected_initial["view"] = json!(view);
        assert_eq!(initial_inspect, json!({"step_reference": expected_initial}));

        let ack = h.state_mut().run_window_command_result(&ctx, "app.preview_step", &load).unwrap().unwrap();
        assert_eq!(reference(&h)["pending"], true);
        let first = reference(&h)["request_id"].as_u64().unwrap();
        assert_eq!(ack, json!({"step_reference": {"view": view, "request_id": first, "pending": true}}));
        // Poll completion through `app.inspect_step` without relying on full `inspect_editor`.
        let loaded = {
            let until = Instant::now() + Duration::from_secs(30);
            loop {
                let status = h.state_mut().run_window_command_result(&ctx, "app.inspect_step", &json!({"view": view})).unwrap().unwrap();
                let step = status["step_reference"].clone();
                assert_eq!(step["view"], view);
                if step["pending"] == false {
                    break step;
                }
                assert!(Instant::now() < until, "STEP import did not settle via app.inspect_step");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        assert_eq!(loaded["request_id"], first);
        assert_eq!(reference(&h)["request_id"], first);
        assert!(loaded["error"].is_null(), "{loaded}");
        assert_eq!(loaded["source"]["size_bytes"], bytes.len());
        assert_eq!(loaded["source"]["sha256"].as_str().unwrap().len(), 64);
        assert_eq!(loaded["occurrences"], 1);
        for (corner, expected) in [("min_nm", [8_000_000, 4_000_000, 2_000_000]), ("max_nm", [108_000_000, 64_000_000, 22_000_000])] {
            for (axis, expected) in expected.into_iter().enumerate() {
                let actual = loaded["bounds"][corner][axis].as_i64().unwrap();
                assert!((actual - expected).abs() <= 1_000, "{corner} axis {axis}: {actual}");
            }
        }

        // A slower client must not mistake the same bytes in a different orientation for its result.
        wait_for_preview(&mut h);
        h.state_mut().run_window_command(&ctx, "app.preview_step", &json!({"view": view, "path": path})).unwrap();
        let mut previous = reference(&h)["request_id"].as_u64().unwrap();
        assert_ne!(previous, first);
        let rotated = settle(&mut h);
        assert_eq!(rotated["request_id"], previous);
        assert_eq!(rotated["source"], loaded["source"]);
        assert_ne!(rotated["bounds"], loaded["bounds"]);
        wait_for_preview(&mut h);
        std::fs::write(&path, b"not a STEP file").unwrap();
        for refused in [path.clone(), dir.path().join("missing.step")] {
            h.state_mut().run_window_command(&ctx, "app.preview_step", &json!({"view": view, "path": refused})).unwrap();
            let current = reference(&h)["request_id"].as_u64().unwrap();
            assert_ne!(current, previous);
            previous = current;
            let state = settle(&mut h);
            assert_eq!(state["request_id"], current);
            assert!(state["error"].is_string(), "{state}");
            assert_eq!(state["source"], loaded["source"], "a refused file keeps the shown reference");
        }

        // One import runs at a time, and clearing cancels it along with the shown reference.
        let host = h.state().views.host;
        let request = h.state().views.view(id).unwrap().render.as_ref().unwrap().enclosure_request(id).unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let observed = Arc::clone(&cancelled);
        h.state_mut().render_worker.enclosure = Some(enclosure::Job::start_with(&ctx, host, request, move |cancel| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !cancel.load(Ordering::Acquire) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            observed.store(cancel.load(Ordering::Acquire), Ordering::Release);
            Ok(None)
        }));
        let pending = reference(&h)["request_id"].as_u64().unwrap();
        assert_ne!(pending, previous);
        assert!(h.state_mut().run_window_command(&ctx, "app.preview_step", &load).unwrap_err().contains("still loading"));
        assert_eq!(reference(&h)["request_id"], pending);
        h.state_mut().run_window_command(&ctx, "app.clear_step", &json!({"view": view})).unwrap();
        assert_eq!(reference(&h), empty);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !cancelled.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "app.clear_step did not cancel the pending import");
            std::thread::sleep(Duration::from_millis(5));
        }
        h.state_mut().run_window_command(&ctx, "app.clear_step", &json!({"view": view})).unwrap();
        assert_eq!(h.state().session.inspect(), before);
    }

    /// Unrelated project edits (including undo and layer toggles) do not cancel a pending
    /// STEP import, whereas switching boards still cancels it immediately.
    #[test]
    fn step_enclosure_survives_document_edits_and_cancels_on_board_switch() {
        let mut h = harness();
        h.state_mut().run("project.new", &json!({"create_board": true}));
        let session = &mut h.state_mut().session;
        session.apply("pcb.initialize_board_setup", &json!({"copper_layers": 2, "expected_revision": session.revision()})).unwrap();
        outline(session, [[0, 0], [50_000_000, 0], [50_000_000, 30_000_000], [0, 30_000_000]]);
        let ctx = h.ctx.clone();
        h.state_mut().enter_workspace(&ctx, "render", Placement::Here).unwrap();
        wait_for_preview(&mut h);
        let id = h.state().views.active.id();
        let host = h.state().views.host;
        let initial_revision = h.state().session.revision();

        let body = pcbcraft_geometry::Body::cuboid("Reference", [60_000_000, 0, 0], [10_000_000; 3]).unwrap();
        let bytes = pcbcraft_geometry::write_step("Reference", &[body]).unwrap();
        let release = Arc::new(AtomicBool::new(false));
        let release_w = Arc::clone(&release);
        let request = h.state().views.active.render.as_ref().unwrap().enclosure_request(id).unwrap();
        h.state_mut().render_worker.enclosure = Some(enclosure::Job::start_with(&ctx, host, request, move |cancel| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !release_w.load(Ordering::Acquire) && !cancel.load(Ordering::Acquire) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            pcbcraft_board_solid::enclosure::preview_cancellable(&bytes, StepPlacement::default(), &|| cancel.load(Ordering::Acquire))
                .map(|value| value.map(Arc::new))
        }));

        // Apply board edits and undo while the STEP import is in flight, plus toggle substrate.
        {
            let session = &mut h.state_mut().session;
            session
                .apply(
                    "pcb.add_via",
                    &json!({"at":{"x_nm":10_000_000,"y_nm":10_000_000},"via_diameter_nm":2_000_000,"via_drill_nm":1_000_000,"expected_revision":session.revision()}),
                )
                .unwrap();
            session.execute("edit.undo", &serde_json::Value::Null).unwrap();
            assert_ne!(session.revision(), initial_revision);
            // A same-project version restore is an edit, not a new opening.
            let version = session.snapshot().unwrap();
            session.apply("project.rename", &json!({"name": "Later"})).unwrap();
            let restore = pcbcraft_engine::version_restore::PreparedRestore::new(session.snapshot().unwrap(), &version).unwrap();
            assert!(restore.is_effectful());
            session.restore_version(restore, "v1").unwrap();
        }
        h.state_mut().views.active.render.as_mut().unwrap().toggle_layer(None);
        h.step();
        h.state_mut().poll_enclosure(&ctx);
        assert!(h.state().render_worker.enclosure.is_some(), "document edit must not cancel pending STEP import");
        assert!(!h.state().render_worker.enclosure.as_ref().unwrap().cancel.load(Ordering::Acquire));

        // Release the worker and verify the STEP reference is adopted on the edited session.
        release.store(true, Ordering::Release);
        let deadline = Instant::now() + Duration::from_secs(5);
        while h.state().views.active.render.as_ref().unwrap().enclosure.is_none() {
            h.state_mut().poll_enclosure(&ctx);
            assert!(Instant::now() < deadline, "STEP preview was not adopted after document edits");
            std::thread::sleep(Duration::from_millis(5));
        }
        wait_for_preview(&mut h);
        let state = h.state().views.active.render.as_ref().unwrap();
        assert!(state.enclosure.is_some());
        let (combined, _, _) = state.mesh.as_ref().unwrap();
        assert!((combined.max.x - 45.0).abs() < 0.001, "expected enclosure bounds after edit, got {:?}", combined);

        // Switching to another board still cancels a pending STEP import immediately.
        let req2 = state.enclosure_request(id).unwrap();
        let exited = Arc::new(AtomicBool::new(false));
        let exited_w = Arc::clone(&exited);
        h.state_mut().render_worker.enclosure = Some(enclosure::Job::start_with(&ctx, host, req2.clone(), move |cancel| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !cancel.load(Ordering::Acquire) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            exited_w.store(true, Ordering::Release);
            Ok(None)
        }));
        let other_board = BoardTarget { project: req2.target.project, board: Uuid::from_u128(req2.target.board.as_u128() ^ 1) };
        h.state_mut().views.active.render.as_mut().unwrap().set_target(other_board);
        h.state_mut().poll_enclosure(&ctx);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !exited.load(Ordering::Acquire) || h.state().render_worker.enclosure_busy() {
            h.state_mut().poll_enclosure(&ctx);
            assert!(Instant::now() < deadline, "board switch did not cancel pending STEP import and release its slot");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn flip_view_reverses_the_camera_and_preserves_screen_up() {
        use solidcraft_viewport::vec::Vec3Ops;
        for view in [StandardView::Top, StandardView::Iso, StandardView::Bottom] {
            let mut camera = Camera::default();
            camera.set_view(view);
            let (_, up, back) = camera.basis();
            flip_board_view(&mut camera);
            let (_, flipped_up, flipped_back) = camera.basis();
            assert!(up.dot(flipped_up) > 0.99999 && back.dot(flipped_back) < -0.99999);
            flip_board_view(&mut camera);
            assert!(back.dot(camera.basis().2) > 0.99999);
        }
    }

    /// The bar's zoom steps move the orbit camera by the editors' step and back; Fit is left to
    /// the pane, which knows the displayed bounds.
    #[test]
    fn navigation_bar_steps_the_orbit_distance() {
        use pcbcraft_chrome::canvas_navigation::Command;
        let mut camera = Camera { distance: 10.0, ..Camera::default() };
        assert!(!navigate_bar(&mut camera, Command::ZoomIn));
        assert!((camera.distance - 8.0).abs() < 1e-9, "{}", camera.distance);
        assert!(!navigate_bar(&mut camera, Command::ZoomOut));
        assert!((camera.distance - 10.0).abs() < 1e-9, "{}", camera.distance);
        assert!(navigate_bar(&mut camera, Command::Fit));
        assert!((camera.distance - 10.0).abs() < 1e-9);
    }

    #[test]
    fn zoom_notice_wraps_above_filters_in_a_narrow_split() {
        let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 300.0));
        let pane = Rect::from_min_max(egui::pos2(780.0, 0.0), screen.max);
        let layers = Rect::from_min_max(egui::pos2(700.0, 0.0), egui::pos2(960.0, 150.0));
        let filters = Rect::from_min_max(egui::pos2(700.0, 150.0), screen.max);
        let message = "Cannot zoom: selection no longer visible";
        let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
        let mut output = Context::default().run_ui(input, |ui| {
            paint_zoom_notice(ui, pane, &[layers, filters], message);
            let layer = egui::LayerId::new(egui::Order::Middle, ui.make_persistent_id("filters"));
            ui.ctx().layer_painter(layer).rect_filled(filters, 0.0, egui::Color32::RED);
        });
        // This shape-only pass has no renderer to consume the font atlas update.
        output.textures_delta.clear();
        let mut saw_card = false;
        for shape in &output.shapes {
            match &shape.shape {
                egui::Shape::Rect(rect) if rect.rect == filters => saw_card = true,
                egui::Shape::Text(text) if text.galley.text() == message => {
                    let bounds = text.visual_bounding_rect();
                    assert!(saw_card && filters.contains_rect(bounds));
                    assert!(pane.contains_rect(shape.clip_rect) && shape.clip_rect.contains_rect(bounds));
                    assert!(text.galley.rows.len() > 1);
                    return;
                }
                _ => {}
            }
        }
        panic!("missing zoom notice");
    }

    #[test]
    fn selection_frames_beside_a_card_covering_the_canvas_center() {
        let canvas = Rect::from_min_size(egui::pos2(100., 50.), egui::vec2(800., 600.));
        let card = Rect::from_min_max(canvas.min, egui::pos2(550., 650.));
        let bar = Rect::from_min_max(egui::pos2(550., 570.), canvas.max);
        let overlay = Rect::from_min_max(egui::pos2(700., 50.), egui::pos2(900., 150.));
        let cards = [card, bar, overlay];
        let clear = workspace::catalog::uncovered(canvas, &cards);
        let bounds = Bounds { min: Vec3::new(-2., -1., 0.), max: Vec3::new(2., 1., 4.) };
        for view in [StandardView::Top, StandardView::Bottom, StandardView::Iso] {
            let mut camera = Camera::default();
            camera.set_view(view);
            fit_selection(&mut camera, &bounds, canvas, &cards);
            let outline = selection_outlines(canvas, &camera, &bounds, &[bounds]);
            assert!(clear.contains_rect(Rect::from_points(&outline[0])));
        }
    }

    /// Fit frames the board inside the area the bar leaves clear, not behind the bar, and keeps
    /// the board's centre as the orbit pivot in the middle of the canvas, so orbiting or
    /// snapping to an axis after Fit still turns the board about its centre.
    #[test]
    fn fit_keeps_the_board_above_the_navigation_bar() {
        let canvas = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400., 300.));
        let clear = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400., 240.));
        let bounds = Bounds { min: Vec3::new(-50., -40., 0.), max: Vec3::new(50., 40., 2.) };
        let mut camera = Camera::default();
        fit_clear(&mut camera, &bounds, canvas, clear);
        let radius = bounds.diagonal();
        let center = (bounds.min + bounds.max) * 0.5;
        let at_center =
            |camera: &Camera| [camera.target.x - center.x, camera.target.y - center.y, camera.target.z - center.z].iter().all(|d| d.abs() < 1e-9);
        assert!(at_center(&camera), "{:?}", camera.target);
        for _ in 0..2 {
            for x in [bounds.min.x, bounds.max.x] {
                for y in [bounds.min.y, bounds.max.y] {
                    for z in [bounds.min.z, bounds.max.z] {
                        let (sx, sy, _) = camera.to_screen(Vec3::new(x, y, z), 400., 300., radius).unwrap();
                        assert!((0.0..=400.0).contains(&sx) && (0.0..=240.0).contains(&sy), "({x}, {y}, {z}) at ({sx}, {sy})");
                    }
                }
            }
            camera.orbit(40.0, -15.0);
            assert!(at_center(&camera), "orbit keeps the pivot at the board's centre");
        }
    }

    /// Add an outline contour through the same revision-checked command used by the PCB editor.
    fn outline(session: &mut Session, points: [[i64; 2]; 4]) {
        let project = session.project().unwrap();
        let board = project.board_view(project.board_target().unwrap()).unwrap();
        let layer = board.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
        let points = points.map(|[x_nm, y_nm]| json!({"x_nm": x_nm, "y_nm": y_nm}));
        session
            .apply(ADD_DRAWING, &json!({"layer":layer, "points":points, "closed":true, "stroke_nm":250_000, "expected_revision":session.revision()}))
            .unwrap();
    }

    /// Live orientation, fit, card, visibility and layer commands change only the addressed
    /// render pane, refuse other workspaces, leave the project untouched, and are reported
    /// back through the editor inspection.
    #[test]
    fn live_render_controls_address_only_the_render_pane() {
        let mut h = harness();
        resistor_with_board_at_origin(&mut h);
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.session.apply("pcb.initialize_board_setup", &json!({"copper_layers":2,"expected_revision":app.session.revision()})).unwrap();
        let schematic = app.views.active.id();
        app.place_render(&ctx, Placement::Beside).unwrap();
        let render = app.views.active.id();
        assert_ne!(render, schematic);
        let other_camera = app.views.view(schematic).unwrap().camera.saved_state();
        let project_before = app.session.inspect();
        let view = render.0;
        let run = |app: &mut PcbApp, id, params| app.run_window_command(&ctx, id, &params);

        for orientation in ["isometric", "top", "bottom", "front", "back", "left", "right"] {
            run(app, "view.set_render_orientation", json!({"view":view,"orientation":orientation})).unwrap();
            assert_eq!(app.views.view(render).unwrap().render.as_ref().unwrap().orientation(), Some(orientation));
        }
        let state = app.views.view_mut(render).unwrap().render.as_mut().unwrap();
        state.fit = false;
        let camera = state.camera;
        run(app, "view.fit", json!({"view":view})).unwrap();
        assert!(app.views.view(render).unwrap().render.as_ref().unwrap().fit);
        for (id, params) in [
            ("view.center", json!({"view":view,"at":{"x_nm":0,"y_nm":0}})),
            ("view.zoom", json!({"view":view,"zoom_percent":200})),
            ("view.set_render_orientation", json!({"view":schematic.0,"orientation":"top"})),
        ] {
            assert!(run(app, id, params).is_err(), "{id} should refuse the addressed workspace");
        }
        // The pane frames its highlighted parts; with nothing selected it refuses like a canvas.
        assert_eq!(run(app, "view.zoom_to_selection", json!({"view":view})), Err("Select something in this view first".to_owned()));
        assert!(app.views.view(render).unwrap().render.as_ref().unwrap().frame.is_none());
        assert_eq!(app.views.view(render).unwrap().render.as_ref().unwrap().camera, camera);
        for card in ["browser", "layers", "visibility_filters", "models"] {
            run(app, "view.set_render_card", json!({"view":view,"card":card,"collapsed":true})).unwrap();
        }
        run(app, "view.set_render_card", json!({"view":view,"card":"layers","collapsed":false})).unwrap();
        for filter in ["substrate", "tracks", "pours", "smd", "through_hole", "vias", "components", "plating"] {
            run(app, "view.set_render_visibility", json!({"view":view,"filter":filter,"visible":false})).unwrap();
        }
        run(app, "view.set_render_visibility", json!({"view":view,"filter":"layout_copper_colors","visible":true})).unwrap();

        let project = app.session.project().unwrap();
        let target = project.board_target().unwrap();
        let board = project.board_view(target).unwrap();
        let layer = super::super::scene::layers(board).into_iter().find(|layer| layer.purpose == LayerPurpose::Copper).unwrap().id;
        assert!(run(app, "view.set_layer", json!({"view":view,"layer":layer,"active":true,"visible":false})).is_err());
        for visible in [true, false] {
            run(app, "view.set_layer", json!({"view":view,"layer":layer,"visible":visible})).unwrap();
            let state = app.views.view(render).unwrap().render.as_ref().unwrap();
            assert_eq!(state.layers.as_ref().unwrap().contains(&layer), visible);
        }
        let inspection = crate::window_commands::inspect_editor(app);
        let inspected = &inspection["views"].as_array().unwrap().iter().find(|entry| entry["id"] == view).unwrap()["render"];
        assert_eq!(inspected["cards_collapsed"], json!({"browser":true,"layers":false,"visibility_filters":true,"models":true}));
        assert_eq!(
            inspected["visibility"],
            json!({"substrate":false,"tracks":false,"pours":false,"smd":false,"through_hole":false,"vias":false,"plating":false,"components":false})
        );
        assert_eq!(inspected["layout_copper_colors"], true);
        assert_eq!(inspected["orientation"], "right");

        let request = Request {
            view: render,
            target,
            revision: app.session.revision(),
            net_inspected: false,
            fill_generation: None,
            library_generation: 0,
            scene: 0,
            color_generation: 0,
            visible_layers: 0,
            visibility: Visibility::default(),
        };
        let _pending = app.render_worker.raytrace.test_pending_frame(&ctx, app.views.host, request);
        let state = app.views.view_mut(render).unwrap().render.as_mut().unwrap();
        state.request = Some(request);
        state.trace.enabled = true;
        state.trace.pending = true;
        let progress = app.inspect_render_state(app.views.view(render).unwrap().render.as_ref().unwrap());
        assert_eq!(progress["ray_tracing"], "rendering");
        assert_eq!(progress["ray_tracing_progress"], "Building test frame…");
        run(app, "app.board_image", json!({"view":view,"action":"preview"})).unwrap();
        let disabled = app.inspect_render_state(app.views.view(render).unwrap().render.as_ref().unwrap());
        assert_eq!(disabled["ray_tracing"], "off");
        assert!(disabled["ray_tracing_progress"].is_null());

        assert_eq!(app.views.view(schematic).unwrap().camera.saved_state(), other_camera);
        assert_eq!(app.session.inspect(), project_before);
    }

    /// The nearest pan brings the whole outline to the viewport edge rather than centring it.
    #[test]
    fn render_follow_pans_only_to_the_nearest_clear_edge() {
        let canvas = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400., 300.));
        let bar = Rect::from_min_max(egui::pos2(0., 240.), canvas.max);
        let bounds = Bounds { min: Vec3::new(-2., -1., 0.), max: Vec3::new(2., 1., 2.) };
        let mut camera = Camera { distance: 50., ..Camera::default() };
        camera.pan(800., 600., 300.);
        pan_to_selection(&mut camera, canvas, &[bar], &bounds, &[bounds]);
        let outline = selection_outlines(canvas, &camera, &bounds, &[bounds]);
        let rect = Rect::from_points(&outline[0]);
        assert!(canvas.expand(0.01).contains_rect(rect));
        assert!((rect.right() - canvas.right()).abs() < 0.01);
        assert!((rect.bottom() - bar.top()).abs() < 0.01);
    }

    #[test]
    fn render_follow_uses_the_space_beside_partial_overlays() {
        let canvas = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000., 600.));
        let compass = Rect::from_min_max(egui::pos2(870., 8.), egui::pos2(992., 130.));
        let bar = Rect::from_min_max(egui::pos2(350., 540.), egui::pos2(650., 600.));
        let bounds = Bounds { min: Vec3::new(-1., -1., 0.), max: Vec3::new(1., 1., 0.) };
        let mut camera = Camera { distance: 100., ..Camera::default() };
        camera.set_view(StandardView::Top);
        camera.pan(600., 0., 600.);
        pan_to_selection(&mut camera, canvas, &[compass, bar], &bounds, &[bounds]);
        let rect = Rect::from_points(&selection_outlines(canvas, &camera, &bounds, &[bounds])[0]);
        assert!((rect.right() - canvas.right()).abs() < 0.01);
        assert!((rect.center().y - canvas.center().y).abs() < 0.01);

        let other = Bounds { min: Vec3::new(-11., -1., 0.), max: Vec3::new(-9., 1., 0.) };
        let parts = [bounds, other];
        let outlines = selection_outlines(canvas, &camera, &bounds, &parts);
        let left = Rect::from_points(&outlines[1]);
        let between = Rect::from_min_max(egui::pos2(left.right() + 1., 0.), egui::pos2(rect.left() - 1., 600.));
        assert!(between.is_positive() && canvas.contains_rect(left));
        let before = camera;
        pan_to_selection(&mut camera, canvas, &[between], &bounds, &parts);
        assert_eq!(camera, before);
    }

    #[test]
    fn render_follow_ignores_empty_corners_of_an_oblique_outline() {
        let canvas = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000., 600.));
        let bounds = Bounds { min: Vec3::new(-4., -4., 0.), max: Vec3::new(4., 4., 0.) };
        let mut away = Camera { distance: 100., ..Camera::default() };
        away.set_view(StandardView::Iso);
        away.pan(800., 0., 600.);
        let mut visible = away;
        pan_to_selection(&mut visible, canvas, &[], &bounds, &[bounds]);
        assert_ne!(visible, away);
        let outline = &selection_outlines(canvas, &visible, &bounds, &[bounds])[0];
        let rect = Rect::from_points(outline);
        // A floating control clips the top right of the enclosing rectangle, not the diamond.
        let corner = rect.right_top() + egui::vec2(-0.1 * rect.width(), 0.1 * rect.height());
        let card = Rect::from_min_max(egui::pos2(corner.x, canvas.top()), egui::pos2(canvas.right(), corner.y));
        assert!(rect.intersect(card).is_positive());
        assert!(outline.iter().all(|p| p.x < corner.x || p.y > corner.y));
        let mut camera = visible;
        pan_to_selection(&mut camera, canvas, &[card], &bounds, &[bounds]);
        assert_eq!(camera, visible);
        pan_to_selection(&mut away, canvas, &[card], &bounds, &[bounds]);
        assert_eq!(away, visible, "no extra displacement beyond the nearest canvas edge");
    }

    #[test]
    fn render_follow_waits_for_a_restored_placement_in_the_replacement_preview() {
        use crate::{editor_view::Workspace, preferences::SelectionFollow};
        let mut h = harness();
        h.state_mut().start_new_project_in(Workspace::Board);
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        populated::populate(&mut app.session);
        let [front, _] = populated::placements(&app.session);
        let delete = json!({"footprints":[pick::footprint_id(front)],"expected_revision":app.session.revision()});
        app.session.apply(pcbcraft_engine::DELETE_FOOTPRINTS, &delete).unwrap();
        let layout = app.views.active.id();
        app.place_render(&ctx, Placement::Beside).unwrap();
        wait_for_preview(&mut h);
        let app = h.state_mut();
        let render = app.views.active.id();
        let state = app.views.active.render.as_mut().unwrap();
        state.fit = false;
        state.camera.set_view(StandardView::Top);
        state.camera.pan(4000., 0., 600.);
        let away = state.camera;
        assert!(state.selection_boxes(&BTreeSet::from([front])).is_empty());
        app.session.execute("edit.undo", &serde_json::Value::Null).unwrap();
        app.preferences.selection_follow = SelectionFollow::Both;
        let params = json!({"view":layout.0,"footprints":[pick::footprint_id(front)]});
        app.run_window_command(&ctx, "view.select_footprints", &params).unwrap();
        assert_eq!(app.zoom_render_to_selection(&ctx, render).unwrap_err(), "The 3D view has not shown the selected parts yet");
        assert!(app.views.active.render.as_ref().unwrap().frame.is_none());
        assert!(app.views.reveal_needs_repaint(), "wake a recipient painted before its source");
        for _ in 0..2 {
            assert!(!app.views.take_render_reveal(render, &app.session, SelectionFollow::Both));
            assert_ne!(app.views.pending_reveals(), 0);
            assert!(!app.views.reveal_needs_repaint(), "waiting for the worker must not wake unrelated hosts");
        }
        app.views.active.render.as_mut().unwrap().camera.pan(100., 0., 600.);
        assert!(!app.views.take_render_reveal(render, &app.session, SelectionFollow::Both));
        assert_eq!(app.views.pending_reveals(), 0, "manual navigation cancels the deferred pan");
        app.views.active.render.as_mut().unwrap().camera = away;
        app.run_window_command(&ctx, "view.select_footprints", &params).unwrap();
        assert!(app.views.reveal_needs_repaint(), "a new selection needs its own wake");
        assert!(!app.views.take_render_reveal(render, &app.session, SelectionFollow::Both));
        assert!(!app.views.reveal_needs_repaint());
        wait_for_preview(&mut h);
        let state = h.state_mut().views.active.render.as_mut().unwrap();
        assert_ne!(state.camera, away);
        state.camera = away;
        h.step();
        assert_eq!(h.state().views.active.render.as_ref().unwrap().camera, away);
    }

    /// A PCB or schematic selection may reveal the part once, not lock the camera to it.
    #[test]
    fn render_follows_selection_once_without_zoom_or_focus_changes() {
        use crate::{editor_view::Workspace, preferences::SelectionFollow::*};
        let mut h = harness();
        h.state_mut().start_new_project_in(Workspace::Board);
        populated::populate(&mut h.state_mut().session);
        let ctx = h.ctx.clone();
        let layout = h.state().views.active.id();
        h.state_mut().place_render(&ctx, Placement::Beside).unwrap();
        let render = h.state().views.active.id();
        wait_for_preview(&mut h);
        let [front, _] = populated::placements(&h.state().session);
        let camera = |app: &PcbApp| app.views.view(render).unwrap().render.as_ref().unwrap().camera;
        let app = h.state_mut();
        let state = app.views.active.render.as_mut().unwrap();
        let bounds = state.bodies.as_ref().unwrap().footprint_bounds(front);
        state.camera.set_view(StandardView::Top);
        state.camera.target = bounds.center();
        state.camera.distance = 100.0;
        state.fit = false;
        let centered = state.camera;
        let mut away = centered;
        away.pan(4000., 0., 600.);
        let select = |app: &mut PcbApp| {
            let params = json!({"view":layout.0,"footprints":[pick::footprint_id(front)]});
            app.run_window_command(&ctx, "view.select_footprints", &params).unwrap();
        };
        assert_eq!(app.views.primary(), layout);
        app.activate_editor(&ctx, layout);
        let set_camera = |app: &mut PcbApp, camera| app.views.view_mut(render).unwrap().render.as_mut().unwrap().camera = camera;
        for (policy, follows) in [(Off, false), (PrimaryFollowsSecondary, false), (SecondaryFollowsPrimary, true), (Both, true)] {
            let app = h.state_mut();
            app.preferences.selection_follow = policy;
            set_camera(app, away);
            select(app);
            h.step();
            let after = camera(h.state());
            assert_eq!(after != away, follows, "{policy:?}");
            assert_eq!(Camera { target: away.target, ..after }, away);
            assert_eq!(h.state().views.active.id(), layout);

            set_camera(h.state_mut(), away);
            h.step();
            assert_eq!(camera(h.state()), away, "{policy:?}: no second pan without another selection");
            set_camera(h.state_mut(), centered);
            select(h.state_mut());
            h.step();
            assert_eq!(camera(h.state()), centered, "{policy:?}: already visible");
        }

        let app = h.state_mut();
        set_camera(app, away);
        let symbol = app.session.inspect()["project"]["schematic"]["symbols"][0]["id"].clone();
        app.views.active.switch(Workspace::Schematic, &app.session);
        let params = json!({"view":layout.0,"items":{"symbols":[symbol],"wires":[]}});
        app.run_window_command(&ctx, "view.select", &params).unwrap();
        h.step();
        assert_ne!(camera(h.state()), away);
        assert_eq!(Camera { target: away.target, ..camera(h.state()) }, away);
        assert_eq!(h.state().views.active.id(), layout);
    }

    /// Inspecting a pin without a footprint must not reveal the symbol selected beside it.
    #[test]
    fn render_follow_does_not_fall_back_to_a_kept_symbol_during_inspection() {
        use crate::{editor_view::Workspace, preferences::SelectionFollow};
        use pcbcraft_engine::board::correspondence::{Source, TerminalTarget};
        let mut h = harness();
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.start_new_project_in(Workspace::Board);
        populated::populate(&mut app.session);
        let symbol = app.session.inspect()["project"]["schematic"]["symbols"][0]["id"].clone();
        let add = json!({"definition":"resistor","x_nm":20000000,"y_nm":0,"expected_revision":app.session.revision()});
        app.session.apply(pcbcraft_engine::PLACE_SYMBOL, &add).unwrap();
        let project = app.session.project().unwrap();
        let terminal = project.symbols().last().unwrap().terminals()[0];
        let pin = Source::Terminal(TerminalTarget { sheet: project.sheet_target(), terminal });
        let layout = app.views.active.id();
        app.place_render(&ctx, Placement::Beside).unwrap();
        let render = app.views.active.id();
        wait_for_preview(&mut h);
        let app = h.state_mut();
        app.activate_editor(&ctx, layout);
        app.views.active.switch(Workspace::Schematic, &app.session);
        app.set_selection_filters(layout, &json!({"symbols":true,"pins":true})).unwrap();
        app.preferences.selection_follow = SelectionFollow::Both;
        let params = json!({"view":layout.0,"items":{"symbols":[symbol],"wires":[]}});
        app.run_window_command(&ctx, "view.select", &params).unwrap();
        h.step();
        let app = h.state_mut();
        let state = app.views.view_mut(render).unwrap().render.as_mut().unwrap();
        state.fit = false;
        state.camera.set_view(StandardView::Top);
        state.camera.pan(4000., 0., 600.);
        let away = state.camera;
        let camera = |app: &PcbApp| app.views.view(render).unwrap().render.as_ref().unwrap().camera;
        app.select_inspection(layout, vec![pin], "add").unwrap();
        h.step();
        assert_eq!(h.state().views.active.schematic.selection.symbols.len(), 1);
        assert_eq!(camera(h.state()), away);

        // An additive pick restores the prior inspection after scheduling the edit selection.
        let app = h.state_mut();
        let inspection = app.views.active.inspection.clone();
        assert_eq!(inspection, [pin]);
        app.run_window_command(&ctx, "view.select", &params).unwrap();
        app.views.active.inspection = inspection;
        h.step();
        assert_eq!(camera(h.state()), away);
        h.state_mut().select_inspection(layout, vec![pin], "toggle").unwrap();
        h.step();
        assert_eq!(camera(h.state()), away);
        h.state_mut().run_window_command(&ctx, "view.select", &params).unwrap();
        h.step();
        assert_ne!(camera(h.state()), away);
        h.state_mut().views.view_mut(render).unwrap().render.as_mut().unwrap().camera = away;
        h.step();
        assert_eq!(camera(h.state()), away);
    }

    /// Clicking a part in the 3D view selects its footprint in PCB Layout as view state only; the
    /// pane highlights and frames what PCB Layout or the schematic selects on its board, and
    /// agents reach the same selection through `view.select_footprints` on the pane.
    #[test]
    fn render_clicks_select_footprints_in_pcb_layout() {
        use crate::editor_view::Workspace;
        let mut h = harness();
        h.state_mut().start_new_project_in(Workspace::Board);
        populated::populate(&mut h.state_mut().session);
        let ctx = h.ctx.clone();
        let layout = h.state().views.active.id();
        h.state_mut().place_render(&ctx, Placement::Beside).unwrap();
        let render = h.state().views.active.id();
        assert_ne!(render, layout);
        wait_for_preview(&mut h);
        let [front, back] = populated::placements(&h.state().session);
        let app = h.state_mut();
        let (project_before, revision) = (app.session.inspect(), app.session.revision());
        let canvas = Rect::from_min_size(egui::pos2(100., 50.), egui::vec2(800., 600.));
        // Where the centre of a part's face toward the camera shows when looking from `view`.
        let aim = |app: &mut PcbApp, footprint: u64, view: StandardView| {
            let state = app.views.view_mut(render).unwrap().render.as_mut().unwrap();
            let bounds = state.mesh.as_ref().unwrap().0;
            state.camera.set_view(view);
            fit_clear(&mut state.camera, &bounds, canvas, canvas);
            let part = state.bodies.as_ref().unwrap().footprint_bounds(footprint);
            let z = if state.camera.basis().2.z > 0. { part.max.z } else { part.min.z };
            let (x, y, _) = state.camera.to_screen(Vec3::new(part.center().x, part.center().y, z), 800., 600., bounds.diagonal()).unwrap();
            canvas.min + egui::vec2(x as f32, y as f32)
        };
        let ids = |numbers: &[u64]| numbers.iter().map(|&number| pick::footprint_id(number)).collect::<BTreeSet<_>>();
        let selected = |app: &PcbApp| app.views.view(layout).unwrap().board.probe_footprints();

        let top = aim(app, front, StandardView::Top);
        let input_ctx = Context::default();
        let mut pointer_frame = |events, controls: &[Rect]| {
            let mut click = None;
            let input = egui::RawInput { screen_rect: Some(canvas), events, ..Default::default() };
            let mut output = input_ctx.run_ui(input, |ui| {
                let state = app.views.view_mut(render).unwrap().render.as_mut().unwrap();
                click = navigate(ui, canvas, controls, &mut state.camera, Default::default(), &mut Default::default(), false).click;
            });
            output.textures_delta.clear();
            click
        };
        let button =
            |pressed| egui::Event::PointerButton { pos: top, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        // Register the canvas, then press and release on separate frames, first under a card.
        let card = [Rect::from_center_size(top, egui::vec2(20., 20.))];
        assert!(pointer_frame(vec![egui::Event::PointerMoved(top)], &card).is_none());
        assert!(pointer_frame(vec![button(true)], &card).is_none());
        assert!(pointer_frame(vec![button(false)], &card).is_none());
        assert!(pointer_frame(vec![button(true)], &[]).is_none());
        let (point, modifiers) = pointer_frame(vec![button(false)], &[]).expect("a canvas click on release");
        app.click_render(&ctx, render, canvas, point, modifiers).unwrap();
        assert_eq!(selected(app), ids(&[front]));
        assert_eq!(app.views.render_highlight(render, &app.session), ids(&[front]));
        let bottom = aim(app, back, StandardView::Bottom);
        app.click_render(&ctx, render, canvas, bottom, egui::Modifiers::SHIFT).unwrap();
        assert_eq!(selected(app), ids(&[front, back]), "Shift adds the part under the pointer");
        app.click_render(&ctx, render, canvas, bottom, egui::Modifiers::COMMAND).unwrap();
        assert_eq!(selected(app), ids(&[front]), "Command removes a selected part");
        // From below the board hides the top part, so a plain click there selects nothing.
        let hidden = aim(app, front, StandardView::Bottom);
        app.click_render(&ctx, render, canvas, hidden, egui::Modifiers::NONE).unwrap();
        assert!(selected(app).is_empty());
        assert_eq!((app.session.inspect(), app.session.revision()), (project_before.clone(), revision), "selection is view state");

        let run = |app: &mut PcbApp, id: &str, params: serde_json::Value| app.run_window_command(&ctx, id, &params);
        run(app, "view.select_footprints", json!({"view":render.0,"footprints":[pick::footprint_id(back)]})).unwrap();
        assert_eq!(selected(app), ids(&[back]));
        let inspection = crate::window_commands::inspect_editor(app);
        let inspected = &inspection["views"].as_array().unwrap().iter().find(|entry| entry["id"] == render.0).unwrap()["render"];
        assert_eq!(inspected["selected_footprints"], json!([pick::footprint_id(back)]));
        let unknown = json!(["footprint-999999"]);
        assert_eq!(
            run(app, "view.select_footprints", json!({"view":render.0,"footprints":unknown})),
            run(app, "view.select_footprints", json!({"view":layout.0,"footprints":unknown})),
            "the pane refuses as PCB Layout does"
        );
        let reference = run(app, "view.select_footprints", json!({"view":render.0,"footprints":[pick::footprint_id(back)],"element":"reference"}));
        assert!(reference.unwrap_err().contains("needs a PCB view"));
        assert_eq!(selected(app), ids(&[back]));

        // Zoom to Selection frames the highlighted part's box on the pane's next paint, and a
        // subsequent Fit or compass Home clears the pending selection frame (and vice versa).
        let camera = app.views.view(render).unwrap().render.as_ref().unwrap().camera;
        run(app, "view.zoom_to_selection", json!({"view":render.0})).unwrap();
        let state = app.views.view(render).unwrap().render.as_ref().unwrap();
        assert_eq!(state.frame, Some(BTreeSet::from([back])));
        assert_eq!(state.selection_frame(state.frame.as_ref().unwrap()), Some(state.bodies.as_ref().unwrap().footprint_bounds(back)));
        assert!(!state.fit);
        assert_eq!(state.camera, camera);
        run(app, "view.fit", json!({"view":render.0})).unwrap();
        let state = app.views.view(render).unwrap().render.as_ref().unwrap();
        assert!(state.fit, "view.fit must request a board fit");
        assert!(state.frame.is_none(), "view.fit must clear a pending Zoom to Selection frame");
        run(app, "view.zoom_to_selection", json!({"view":render.0})).unwrap();
        let state = app.views.view(render).unwrap().render.as_ref().unwrap();
        assert_eq!(state.frame, Some(BTreeSet::from([back])));
        assert!(!state.fit, "view.zoom_to_selection must clear a pending board fit");
        assert!(state.partial_fit.is_none());
        // Direct State::fit (used by compass Home, nav bar Fit and F key) also clears state.frame.
        app.views.view_mut(render).unwrap().render.as_mut().unwrap().fit();
        let state = app.views.view(render).unwrap().render.as_ref().unwrap();
        assert!(state.fit);
        assert!(state.frame.is_none());

        // The highlight keeps its part through a move and its undo.
        let moved = json!({"footprint":pick::footprint_id(back),"x_nm":0,"y_nm":20000000,"rotation":0,"side":"back","expected_revision":app.session.revision()});
        app.session.apply("pcb.set_footprint_transform", &moved).unwrap();
        assert_eq!(app.views.render_highlight(render, &app.session), ids(&[back]));
        app.session.execute("edit.undo", &serde_json::Value::Null).unwrap();
        assert_eq!(app.views.render_highlight(render, &app.session), ids(&[back]));
        assert_eq!(app.session.inspect()["project"], project_before["project"]);

        // Delete the front placement without repainting: the old frame still hits it.
        let top = aim(app, front, StandardView::Top);
        let delete = json!({"footprints":[pick::footprint_id(front)],"expected_revision":app.session.revision()});
        app.session.apply(pcbcraft_engine::DELETE_FOOTPRINTS, &delete).unwrap();
        let state = app.views.view(render).unwrap().render.as_ref().unwrap();
        assert_eq!(state.pick_at(canvas, top), Some(front));
        for modifier in [egui::Modifiers::SHIFT, egui::Modifiers::CTRL, egui::Modifiers::COMMAND] {
            app.click_render(&ctx, render, canvas, top, modifier).unwrap();
            assert_eq!(selected(app), ids(&[back]));
        }
        app.click_render(&ctx, render, canvas, top, egui::Modifiers::NONE).unwrap();
        assert!(selected(app).is_empty());
        app.session.execute("edit.undo", &serde_json::Value::Null).unwrap();
        assert_eq!(app.session.inspect()["project"], project_before["project"]);
        run(app, "view.select_footprints", json!({"view":render.0,"footprints":[pick::footprint_id(back)]})).unwrap();

        // A schematic selection highlights its parts on the pane's board; clicking a highlighted
        // part in 3D still selects it in PCB Layout, and with no PCB Layout of that board open
        // a click on any part explains how to select from 3D.
        let symbol = app.session.inspect()["project"]["schematic"]["symbols"][0]["id"].clone();
        let schematic = app.views.open_beside(layout).unwrap();
        app.views.bind(schematic);
        app.views.active.switch(Workspace::Schematic, &app.session);
        app.views.bind(render);
        run(app, "view.select", json!({"view":schematic.0,"items":{"symbols":[symbol.clone()],"wires":[]}})).unwrap();
        assert_eq!(app.views.render_highlight(render, &app.session), ids(&[front]));
        assert_eq!(selected(app), ids(&[back]), "schematic cross-probe does not change PCB selection");
        let before = (app.session.inspect(), app.session.revision());
        app.click_render(&ctx, render, canvas, top, egui::Modifiers::SHIFT).unwrap();
        assert_eq!(selected(app), ids(&[front, back]), "Shift extends the edit selection, not the schematic highlight");
        run(app, "view.select", json!({"view":schematic.0,"items":{"symbols":[symbol.clone()],"wires":[]}})).unwrap();
        assert_eq!(app.views.render_highlight(render, &app.session), ids(&[front]));
        app.click_render(&ctx, render, canvas, top, egui::Modifiers::CTRL).unwrap();
        assert_eq!(selected(app), ids(&[back]), "Ctrl leaves the other selected placement alone");
        assert_eq!((app.session.inspect(), app.session.revision()), before);
        run(app, "view.select", json!({"view":schematic.0,"items":{"symbols":[],"wires":[]}})).unwrap();
        assert!(app.views.render_highlight(render, &app.session).is_empty());
        let empty = aim(app, front, StandardView::Bottom);
        app.click_render(&ctx, render, canvas, empty, egui::Modifiers::SHIFT).unwrap();
        assert_eq!(selected(app), ids(&[back]));
        app.click_render(&ctx, render, canvas, empty, egui::Modifiers::NONE).unwrap();
        assert!(selected(app).is_empty(), "a plain miss clears PCB selection even without a highlight");
        run(app, "view.select", json!({"view":schematic.0,"items":{"symbols":[symbol.clone()],"wires":[]}})).unwrap();
        let top = aim(app, front, StandardView::Top);
        app.click_render(&ctx, render, canvas, top, egui::Modifiers::NONE).unwrap();
        assert_eq!(selected(app), ids(&[front]), "clicking a schematic-highlighted part selects it in PCB Layout");
        app.views.bind(layout);
        app.views.active.switch(Workspace::Schematic, &app.session);
        app.views.bind(render);
        run(app, "view.select", json!({"view":layout.0,"items":{"symbols":[symbol],"wires":[]}})).unwrap();
        assert_eq!(app.views.render_highlight(render, &app.session), ids(&[front]));
        let top = aim(app, front, StandardView::Top);
        assert_eq!(
            app.click_render(&ctx, render, canvas, top, egui::Modifiers::NONE),
            Err("Open PCB Layout for this board to select its parts from 3D.".to_owned())
        );
        let bottom = aim(app, back, StandardView::Bottom);
        assert_eq!(
            app.click_render(&ctx, render, canvas, bottom, egui::Modifiers::NONE),
            Err("Open PCB Layout for this board to select its parts from 3D.".to_owned())
        );
    }

    #[test]
    fn render_clicks_do_not_import_report_highlights_into_the_edit_selection() {
        use pcbcraft_engine::persistence::{ENTRY_POINT, decode_documents, encode_documents, project_board_path};

        let mut h = harness();
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.start_new_project_in(crate::editor_view::Workspace::Board);
        populated::populate(&mut app.session);
        let [front, back] = populated::placements(&app.session);
        // There is no footprint lock command. Open a split board with the front part locked.
        let mut docs = encode_documents(app.session.snapshot().unwrap()).unwrap();
        let path = project_board_path(&docs[ENTRY_POINT]).unwrap().unwrap();
        let mut document: serde_json::Value = serde_json::from_slice(&docs[&path]).unwrap();
        document["format"] = json!("pcbcraft-board/34");
        let footprints = document["footprints"].as_array_mut().unwrap();
        footprints.iter_mut().find(|part| part["id"] == front).unwrap()["locked"] = json!(true);
        docs.insert(path, serde_json::to_vec(&document).unwrap());
        app.session.open_snapshot(decode_documents(&docs).unwrap());
        app.views.sync(&app.session);
        let layout = app.views.active.id();
        let board = app.views.active.board.target.unwrap();
        let part = app.session.project().unwrap().board_view(board).unwrap().footprint_part(&pick::footprint_id(front)).unwrap();
        app.place_render(&ctx, Placement::Beside).unwrap();
        let render = app.views.active.id();
        wait_for_preview(&mut h);
        let app = h.state_mut();
        let before = (app.session.inspect(), app.session.revision());
        let canvas = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800., 600.));
        let state = app.views.view_mut(render).unwrap().render.as_mut().unwrap();
        let bounds = state.mesh.as_ref().unwrap().0;
        state.camera.set_view(StandardView::Bottom);
        fit_clear(&mut state.camera, &bounds, canvas, canvas);
        let body = state.bodies.as_ref().unwrap().footprint_bounds(back);
        let (x, y, _) = state.camera.to_screen(body.center(), 800., 600., bounds.diagonal()).unwrap();
        let point = egui::pos2(x as f32, y as f32);
        assert_eq!(state.pick_at(canvas, point), Some(back));
        for include_locked in [true, false] {
            app.views.view_mut(layout).unwrap().filters.include_locked = include_locked;
            for modifier in [egui::Modifiers::SHIFT, egui::Modifiers::COMMAND] {
                app.views.probe_update_parts(layout, board, &BTreeSet::from([part]), &app.session);
                assert_eq!(app.views.render_highlight(render, &app.session), BTreeSet::from([pick::footprint_id(front)]));
                app.click_render(&ctx, render, canvas, point, modifier).unwrap();
                let expected = if modifier.shift { BTreeSet::from([pick::footprint_id(back)]) } else { BTreeSet::new() };
                assert_eq!(app.views.view(layout).unwrap().board.selection, expected);
            }
        }
        let locked = json!({"view":render.0,"footprints":[pick::footprint_id(front)]});
        assert_eq!(
            app.run_window_command(&ctx, "view.select_footprints", &locked).unwrap_err(),
            "Locked footprint selection is disabled in this view"
        );
        app.views.view_mut(layout).unwrap().filters.footprints = false;
        assert_eq!(
            app.click_render(&ctx, render, canvas, point, egui::Modifiers::SHIFT).unwrap_err(),
            "Footprint selection is disabled in this view"
        );
        assert!(app.views.view(layout).unwrap().board.selection.is_empty());
        assert_eq!((app.session.inspect(), app.session.revision()), before);
    }

    /// First targeting preserves filter opacity, visibility, orientation and collapsed cards.
    #[test]
    fn presentation_before_the_first_board_survives_paint_and_layer_changes() {
        for layer_first in [false, true] {
            let mut h = harness();
            resistor_at_origin(&mut h);
            let ctx = h.ctx.clone();
            let app = h.state_mut();
            app.place_render(&ctx, Placement::Here).unwrap();
            let view = app.views.active.id();
            assert!(app.views.active.render.as_ref().unwrap().target.is_none());
            app.run_window_command(&ctx, "view.set_render_opacity", &json!({"view":view.0,"filter":"tracks","percent":35})).unwrap();
            app.run_window_command(&ctx, "view.set_render_orientation", &json!({"view":view.0,"orientation":"top"})).unwrap();
            app.run_window_command(&ctx, "view.set_render_visibility", &json!({"view":view.0,"filter":"tracks","visible":false})).unwrap();
            app.run_window_command(&ctx, "view.set_render_card", &json!({"view":view.0,"card":"browser","collapsed":true})).unwrap();
            app.session.apply("pcb.create_board", &json!({"expected_revision":app.session.revision()})).unwrap();
            let target = app.session.project().unwrap().board_target().unwrap();
            let changed_layer = if layer_first {
                app.session.apply("pcb.initialize_board_setup", &json!({"copper_layers":2,"expected_revision":app.session.revision()})).unwrap();
                let board = app.session.project().unwrap().board_view(target).unwrap();
                let layer = super::super::scene::layers(board).first().unwrap().id;
                app.run_window_command(&ctx, "view.set_layer", &json!({"view":view.0,"layer":layer,"visible":false})).unwrap();
                Some(layer)
            } else {
                None
            };
            h.step();
            let state = h.state().views.view(view).unwrap().render.as_ref().unwrap();
            assert_eq!(state.target, Some(target));
            assert_eq!(state.orientation(), Some("top"));
            assert!(!state.visibility.tracks);
            assert_eq!(state.inspection.opacity.tracks, 35);
            assert!(state.browser_collapsed);
            if let Some(layer) = changed_layer {
                assert!(!state.layers.as_ref().unwrap().contains(&layer));
            }
        }
    }

    /// Only the focused workspace publishes cards, and they keep pointer input across the split.
    #[test]
    fn split_board_and_render_panels_follow_focus() {
        use crate::preferences::PanelPlacement;

        let mut h = harness();
        h.set_size(egui::vec2(1280., 850.));
        resistor_with_board_at_origin(&mut h);
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.browser.open = true;
        outline(&mut app.session, [[-7_000_000, -5_000_000], [7_000_000, -5_000_000], [7_000_000, 5_000_000], [-7_000_000, 5_000_000]]);
        let render = app.views.active.id();
        let pcb = app.views.open_beside(render).unwrap();
        app.views.switch_workspace(pcb, crate::editor_view::Workspace::Board, &app.session);
        app.activate_editor(&ctx, render);
        app.place_render(&ctx, Placement::Here).unwrap();
        wait_for_preview(&mut h);

        for placement in [PanelPlacement::WindowEdges, PanelPlacement::FocusedPane] {
            h.state_mut().preferences.panel_placement = placement;
            h.state_mut().activate_editor(&ctx, pcb);
            h.run();
            assert_eq!(h.get_all_by_label("Collapse Browser").count(), 1);
            assert!(h.query_by_label("Board substrate").is_none());
            assert!(h.query_by_label("Collapse Visibility filters").is_none());
            let host = &h.state().views.hosts[&h.state().views.host];
            let pcb_pane = host.rects.iter().find(|(id, _)| *id == pcb).unwrap().1;
            let render_pane = host.rects.iter().find(|(id, _)| *id == render).unwrap().1;
            let browser = h.get_by_label("Collapse Browser").rect();
            assert_eq!(pcb_pane.contains_rect(browser), placement == PanelPlacement::FocusedPane);
            assert!(h.state().views.view(render).unwrap().render.as_ref().unwrap().mesh.is_some());

            h.state_mut().activate_editor(&ctx, render);
            h.run();
            assert_eq!(h.get_all_by_label("Collapse Browser").count(), 1);
            h.get_by_label("Board substrate");
            assert!(h.query_by_label("Board setup…").is_none());
            let filters = h.get_by_label("Collapse Visibility filters").rect();
            assert_eq!(render_pane.contains_rect(filters), placement == PanelPlacement::FocusedPane);
            let pcb_cards = &h.state().views.view(pcb).unwrap().canvas_cards;
            assert_eq!(
                pcb_cards.iter().any(|card| card.contains(filters.center())),
                placement == PanelPlacement::WindowEdges,
                "only window-edge cards occlude the neighboring PCB canvas"
            );
            click_canvas_at(&mut h, filters.center());
            assert_eq!(h.state().views.active.id(), render);
            let expand = h.get_by_label("Expand Visibility filters").rect().center();
            click_canvas_at(&mut h, expand);
        }
    }

    /// Resetting a row or both cards must preserve layer visibility and unrelated row settings on single resets.
    #[test]
    fn opacity_menus_reset_one_or_all_without_touching_visibility() {
        let mut h = harness();
        h.set_size(egui::vec2(1280., 980.));
        resistor_with_board_at_origin(&mut h);
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.session.apply("pcb.initialize_board_setup", &json!({"copper_layers":2,"expected_revision":app.session.revision()})).unwrap();
        app.place_render(&ctx, Placement::Here).unwrap();
        let id = app.views.active.id();
        let board = app.session.project().unwrap().boards().next().unwrap();
        let layer = super::super::scene::layers(board)[0].id;
        for params in [json!({"view":id.0,"layer":layer,"percent":50}), json!({"view":id.0,"filter":"tracks","percent":35})] {
            app.run_window_command(&ctx, "view.set_render_opacity", &params).unwrap();
        }
        h.run_steps(5);
        let before = h.state().views.active.render.as_ref().unwrap().layers.clone();
        h.get_by_label("Tracks opacity").click();
        h.run_steps(4);
        h.get_by_label("Reset").click();
        h.run_steps(3);
        let state = h.state().views.active.render.as_ref().unwrap();
        assert_eq!(state.inspection.opacity.tracks, 100);
        assert_eq!(state.inspection.layers[&layer], 50);
        assert!(state.visibility.tracks);
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        h.get_by_label("Layers options").click();
        h.run_steps(4);
        h.get_by_label("Reset all opacity").click();
        h.run_steps(4);
        let state = h.state().views.active.render.as_ref().unwrap();
        assert_eq!(state.layers, before);
        assert!(!state.layers_collapsed);
        assert!(!state.inspection.active());
    }

    /// A 3D swatch edits the shared palette while its row and eye retain their visibility.
    #[test]
    fn layer_swatches_open_the_shared_picker_and_recolor_the_preview() {
        let mut h = harness();
        h.set_size(egui::vec2(1280., 850.));
        resistor_with_board_at_origin(&mut h);
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.session.apply("pcb.initialize_board_setup", &json!({"copper_layers":2,"expected_revision":app.session.revision()})).unwrap();
        outline(&mut app.session, [[-7_000_000, -5_000_000], [7_000_000, -5_000_000], [7_000_000, 5_000_000], [-7_000_000, 5_000_000]]);
        app.place_render(&ctx, Placement::Here).unwrap();
        wait_for_preview(&mut h);
        let initial_layers = h.state().views.active.render.as_ref().unwrap().layers.clone();
        let authored = pcbcraft_engine::persistence::encode_documents(h.state().session.snapshot().unwrap()).unwrap();

        let hex = |h: &mut egui_kittest::Harness<'_, PcbApp>| {
            h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Hex").click();
            h.run();
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            h.run();
            h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Hex").type_text("#4C287E");
            h.run();
        };
        for (purpose, name, copper_mode) in [(LayerPurpose::Mask, "Front mask", false), (LayerPurpose::Copper, "Top", true)] {
            let before = h.state().views.active.render.as_ref().unwrap().color_generation;
            click(&mut h, &format!("Change color for layer {name}"));
            hex(&mut h);
            click(&mut h, "Apply color");
            wait_for_preview_matching(&mut h, |request| request.color_generation != before);
            let app = h.state();
            let state = app.views.active.render.as_ref().unwrap();
            assert_eq!(state.layers, initial_layers);
            assert_eq!(state.use_layout_copper, copper_mode);
            let board = app.session.project().unwrap().board_view(state.target().unwrap()).unwrap();
            let layer = board.layers().into_iter().find(|l| l.purpose == purpose && l.side == Some(Side::Front)).unwrap();
            assert_eq!(app.board_appearance.color(board, &layer).to_array(), [0x4C, 0x28, 0x7E, 255]);
            assert_eq!(state.colors.0.get(&layer.id), Some(&[0x4C, 0x28, 0x7E, 255]));
        }
        assert_eq!(pcbcraft_engine::persistence::encode_documents(h.state().session.snapshot().unwrap()).unwrap(), authored);
    }

    /// A successful fill preview must have displayed the requested mesh before checking its contents.
    fn assert_preview_empty(h: &egui_kittest::Harness<'_, PcbApp>, expected_empty: bool) {
        let state = h.state().views.active.render.as_ref().unwrap();
        assert!(state.error.is_none(), "{:?}", state.error);
        assert!(state.mesh.is_some());
        assert_eq!(state.displayed, state.request);
        assert_eq!(state.empty, expected_empty);
    }

    /// Intermediate uploads keep the worker busy and never signal readiness to live clients.
    #[test]
    fn progressive_preview_prefers_the_complete_frame() {
        let mut h = crate::tests::fill_harness();
        let ctx = h.ctx.clone();
        h.state_mut().place_render(&ctx, Placement::Here).unwrap();
        wait_for_preview_matching(&mut h, |request| request.fill_generation.is_some());
        let app = h.state_mut();
        let request = app.views.active.render.as_ref().unwrap().request.unwrap();
        let project = app.session.snapshot().unwrap();
        let (sender, receiver) = mpsc::channel();
        let (frames, partial) = mpsc::sync_channel(1);
        app.render_worker.pending =
            Some(PreviewJob { request, receiver, partial, progress: Progress::new(&ctx, app.views.host, "Loading 3D components…") });
        let frame = || {
            (
                Mesh {
                    source: FrameSource {
                        inspection: Default::default(),
                        project: Arc::clone(&project),
                        request,
                        openings: Arc::default(),
                        reference: None,
                    },
                    bodies: None,
                    bounds: Bounds::EMPTY,
                    stock: Bounds::EMPTY,
                    thickness: Thickness::NominalFallback,
                    scene: GpuScene::default(),
                },
                None,
            )
        };
        frames.send(frame()).unwrap();
        app.poll_render(&ctx);
        let state = app.views.active.render.as_ref().unwrap();
        assert_eq!(state.inspect(None, None)["status"], "building");
        assert!(app.render_worker.pending.is_some());
        let key = state.key;
        let state = app.views.active.render.as_mut().unwrap();
        state.fit = false;
        state.partial_fit = Some(state.camera);
        frames.send(frame()).unwrap();
        sender.send((Ok(frame()), None)).unwrap();
        app.poll_render(&ctx);
        let state = app.views.active.render.as_ref().unwrap();
        assert_eq!(state.inspect(None, None)["status"], "ready");
        assert_eq!(state.key, key + 1);
        assert!(state.fit);
        assert!(state.partial_fit.is_none());
        assert!(app.render_worker.pending.is_none());
    }

    /// A stale result must release its request even when fill state returns to that request before the pane draws.
    #[test]
    fn rejected_fill_preview_can_be_requested_again() {
        let mut h = crate::tests::fill_harness();
        let ctx = h.ctx.clone();
        h.state_mut().place_render(&ctx, Placement::Here).unwrap();
        wait_for_preview_matching(&mut h, |request| request.fill_generation.is_some());
        let app = h.state_mut();
        let state = app.views.active.render.as_mut().unwrap();
        let request = Request { fill_generation: None, ..state.request.unwrap() };
        assert!(!request.source_is_current(&app.session), "the fill finished before the preview");
        let hidden = Request { visibility: Visibility { pours: false, ..request.visibility }, ..request };
        assert!(hidden.source_is_current(&app.session));
        assert!(!(Request { net_inspected: true, ..hidden }).source_is_current(&app.session));
        state.request = Some(request);
        let (sender, receiver) = mpsc::channel();
        sender.send((Err("superseded preview".into()), None)).unwrap();
        app.render_worker.pending = Some(PreviewJob {
            request,
            receiver,
            partial: mpsc::channel().1,
            progress: Progress::new(&ctx, app.views.host, "Building board preview…"),
        });
        app.poll_render(&ctx);
        app.queue_zone_unfill(&ctx, &json!({"board":request.target.board})).unwrap();
        assert!(request.source_is_current(&app.session));
        let state = app.views.active.render.as_ref().unwrap();
        assert!(state.request.is_none());
        assert!(state.error.is_none());
        assert!(app.render_worker.pending.is_none());
        wait_for_preview_matching(&mut h, |candidate| candidate == request);
        assert_preview_empty(&h, false);
    }

    /// A 3D-only pane follows completed and removed pours without an authored board revision.
    #[test]
    fn copper_pours_follow_the_fill_and_layer_visibility() {
        let mut h = crate::tests::fill_harness();
        h.set_size(egui::vec2(1280., 900.));
        h.run();
        let ctx = h.ctx.clone();
        let revision = h.state().session.revision();
        let (target, layer, name, generation) = {
            let project = h.state().session.project().unwrap();
            let target = project.board_target().unwrap();
            let board = project.board_view(target).unwrap();
            let (generation, fill) = board.completed_zone_fill().unwrap();
            let layer = fill.zones[0].layer;
            let name = board.layers().into_iter().find(|entry| entry.id == layer).unwrap().name;
            (target, layer, name, generation)
        };

        let app = h.state_mut();
        app.place_render(&ctx, Placement::Here).unwrap();
        let state = app.views.active.render.as_mut().unwrap();
        state.layers = Some(BTreeSet::from([layer]));
        state.visibility = Visibility {
            substrate: false,
            tracks: false,
            pours: true,
            smd: false,
            through_hole: false,
            vias: false,
            plating: false,
            components: false,
        };
        wait_for_preview_matching(&mut h, |request| request.fill_generation == Some(generation));
        assert_preview_empty(&h, false);

        queue_click(&mut h, "Copper pours");
        wait_for_preview_matching(&mut h, |request| !request.visibility.pours);
        assert_preview_empty(&h, true);
        queue_click(&mut h, "Copper pours");
        wait_for_preview_matching(&mut h, |request| request.visibility.pours);
        assert_preview_empty(&h, false);

        let eye = format!("Show layer {name}");
        queue_click(&mut h, &eye);
        wait_for_preview_matching(&mut h, |request| request.visible_layers == 0);
        assert_preview_empty(&h, true);
        queue_click(&mut h, &eye);
        wait_for_preview_matching(&mut h, |request| request.visible_layers != 0);
        assert_preview_empty(&h, false);

        h.state_mut().queue_zone_unfill(&ctx, &json!({"board":target.board})).unwrap();
        wait_for_preview_matching(&mut h, |request| request.fill_generation.is_none());
        assert_preview_empty(&h, true);
        h.state_mut().queue_zone_refill(&ctx, &json!({"board":target.board})).unwrap();
        wait_for_preview_matching(&mut h, |request| request.fill_generation.is_some_and(|ready| ready != generation));
        assert_preview_empty(&h, false);
        assert_eq!(h.state().session.revision(), revision);
    }

    /// A discarded frame releases the pane and its submitted pose even if the fill changes back before a redraw.
    #[test]
    fn stale_trace_completion_allows_retry_at_the_same_pose() {
        let mut h = crate::tests::fill_harness();
        let ctx = h.ctx.clone();
        h.state_mut().place_render(&ctx, Placement::Here).unwrap();
        wait_for_preview_matching(&mut h, |request| request.fill_generation.is_some());
        let app = h.state_mut();
        let state = app.views.active.render.as_mut().unwrap();
        let request = Request { fill_generation: None, ..state.request.unwrap() };
        let pose = raytrace::Pose::for_viewport(state.camera, egui::vec2(900., 600.));
        let started = Instant::now();
        state.request = Some(request);
        state.trace = LiveTrace { enabled: true, pose: Some((pose, started)), submitted: Some(pose), pending: true, ..LiveTrace::default() };

        let sender = app.render_worker.raytrace.test_pending_frame(&ctx, app.views.host, request);
        assert!(!request.source_is_current(&app.session));
        app.poll_board_image(&ctx);
        assert!(app.views.active.render.as_ref().unwrap().trace.pending, "cancellation still holds the slot until completion");
        let image = egui::ColorImage::filled([1, 1], egui::Color32::BLACK);
        sender.send(Ok(image)).unwrap();
        app.poll_board_image(&ctx);
        app.queue_zone_unfill(&ctx, &json!({"board":request.target.board})).unwrap();

        assert!(request.source_is_current(&app.session));
        assert!(app.render_worker.raytrace.request().is_none());
        let trace = &app.views.active.render.as_ref().unwrap().trace;
        assert!(!trace.pending);
        assert!(trace.texture.is_none());
        assert!(trace.error.is_none());
        assert_eq!(trace.settle_remaining(started + LiveTrace::SETTLE), Some(Duration::ZERO));
    }

    #[test]
    fn live_tracing_waits_through_a_drag_and_restarts_the_delay_on_release() {
        let mut trace = LiveTrace { enabled: true, ..LiveTrace::default() };
        let started = Instant::now();
        let first = raytrace::Pose::for_viewport(Camera::default(), egui::vec2(900.0, 600.0));
        assert!(trace.observe(first, false, started));
        assert_eq!(trace.settle_remaining(started), Some(LiveTrace::SETTLE));
        let first_ready = started + LiveTrace::SETTLE;
        assert_eq!(trace.settle_remaining(first_ready), Some(Duration::ZERO));
        trace.submitted = Some(first);
        trace.texture =
            Some(Context::default().load_texture("test frame", egui::ColorImage::filled([1, 1], egui::Color32::BLACK), Default::default()));
        trace.pending = true;

        let mut moved = first;
        moved.camera.orbit(25.0, -10.0);
        assert!(trace.observe(moved, true, first_ready));
        assert!(trace.submitted.is_none());
        assert!(trace.texture.is_none());
        trace.pending = false;
        let released = first_ready + Duration::from_secs(2);
        assert_eq!(trace.settle_remaining(released), None);
        assert!(trace.observe(moved, false, released));

        // Another zoom in the same burst starts a fresh delay from the latest camera.
        let zoomed = released + Duration::from_millis(400);
        moved.camera.zoom_at(0.9, None);
        assert!(trace.observe(moved, false, zoomed));
        assert_eq!(trace.settle_remaining(zoomed), Some(LiveTrace::SETTLE));
        let settled = zoomed + LiveTrace::SETTLE;
        assert_eq!(trace.settle_remaining(settled), Some(Duration::ZERO));
        trace.submitted = Some(moved);
        assert_eq!(trace.settle_remaining(settled), None);
        let resized = raytrace::Pose::for_viewport(moved.camera, egui::vec2(1800.0, 1200.0));
        assert!(trace.observe(resized, false, settled));
        assert!(trace.submitted.is_none());
        assert_eq!(trace.settle_remaining(settled), Some(LiveTrace::SETTLE));
        trace.clear_frames();
        assert!(trace.enabled);
        assert_eq!(trace.settle_remaining(settled), None);
    }

    /// Verify the arc's reflected sweep and layer visibility along with back-face label strokes.
    #[test]
    fn render_circular_tracks_and_standalone_board_text() {
        use crate::render_workspace::scene::{Material, Selection, layer_bit, layers};
        use pcbcraft_engine::{
            board::arc::{ArcTrack, Direction, SET_ARCS},
            schematic::Point,
        };

        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        session.apply("pcb.initialize_board_setup", &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
        outline(&mut session, [[-6_000_000, -6_000_000], [6_000_000, -6_000_000], [6_000_000, 6_000_000], [-6_000_000, 6_000_000]]);
        let board = session.project().unwrap().boards().next().unwrap();
        let front = copper::layers(board)[0].id;
        let silk = board.layers().into_iter().find(|l| l.purpose == LayerPurpose::Silkscreen && l.side == Some(Side::Back)).unwrap().id;
        let arc = ArcTrack {
            id: uuid::Uuid::from_u128(17),
            layer: front,
            width_nm: 250_000,
            center: Point { x_nm: 0, y_nm: 0 },
            start: Point { x_nm: 3_000_000, y_nm: 0 },
            end: Point { x_nm: 0, y_nm: 3_000_000 },
            direction: Direction::Clockwise,
        };
        session
            .apply(
                ADD_DRAWING,
                &json!({
                    "layer":silk, "points":[{"x_nm":-1_000_000,"y_nm":-2_000_000}],"closed":false,"stroke_nm":150_000,
                    "text":{"content":"F","height_nm":1_500_000,"width_nm":1_500_000,
                        "rotation_mdeg":90_000,"horizontal":"start","vertical":"top","mirrored":true},
                    "expected_revision":session.revision()
                }),
            )
            .unwrap();
        session
            .apply(
                SET_ARCS,
                &json!({"board":session.project().unwrap().board_target().unwrap().board,"arcs":[arc],"expected_revision":session.revision()}),
            )
            .unwrap();
        let board = session.project().unwrap().boards().next().unwrap();
        let covers = |triangles: &[[Vec3; 3]], [x, y]: [f64; 2]| {
            triangles.iter().any(|&[a, b, c]| {
                let cross = |p: Vec3, q: Vec3| (q.x - p.x) * (y - p.y) - (q.y - p.y) * (x - p.x);
                let sides = [cross(a, b), cross(b, c), cross(c, a)];
                sides.iter().all(|side| *side >= 0.) || sides.iter().all(|side| *side <= 0.)
            })
        };
        let selection = |tracks| Visibility { tracks, ..Visibility::ALL };
        let on_arc = 3. * std::f64::consts::FRAC_1_SQRT_2;
        for (layer_mask, tracks, visible) in [(1, true, true), (2, true, false), (1, false, false)] {
            let mut triangles = Vec::new();
            copper::visit(board, 1_600_000, copper::RASTER_OFFSET_MM, copper::CHORD_NM, layer_mask, selection(tracks), |layer, t, _| {
                assert_eq!(layer, Some(front));
                triangles.push(t);
            })
            .unwrap();
            assert_eq!(covers(&triangles, [on_arc, -on_arc]), visible);
            assert!(!covers(&triangles, [on_arc, on_arc]));
            assert!(!covers(&triangles, [1.5, -1.5]), "the chord is air");
        }

        let silk_mask = layer_bit(layers(board).iter().position(|l| l.id == silk).unwrap());
        let mut triangles = Vec::new();
        let selected = Selection { layers: silk_mask, visibility: Visibility::ALL, fill: None, artwork_only: false };
        super::super::surfaces::visit(
            board,
            1_600_000,
            copper::RASTER_OFFSET_MM,
            super::super::scene::Detail::STANDARD,
            selected,
            |material, layer, t| {
                assert!(material == Material::Silkscreen);
                assert_eq!(layer, silk);
                assert!(t[0].z < -1.6);
                triangles.push(t);
            },
        )
        .unwrap();
        assert!(!triangles.is_empty());
        let drawing = board.drawings().into_iter().find(|drawing| drawing.text.is_some()).unwrap();
        for point in drawing.text_paths().iter().flatten() {
            assert!(covers(&triangles, [point.x_nm as f64 * 1e-6, -point.y_nm as f64 * 1e-6]));
        }
    }

    /// View layers independently or together from the Layers panel without editing the board.
    #[test]
    fn copper_layers_isolate_pads_and_tracks_without_refitting() {
        let mut h = harness();
        h.set_size(egui::vec2(1024., 900.));
        resistor_with_board_at_origin(&mut h);
        let session = &mut h.state_mut().session;
        session.apply("pcb.initialize_board_setup", &json!({"copper_layers":4,"expected_revision":session.revision()})).unwrap();
        outline(session, [[-7_000_000, -5_000_000], [7_000_000, -5_000_000], [7_000_000, 5_000_000], [-7_000_000, 5_000_000]]);
        session.apply(
            pcbcraft_engine::PLACE_FOOTPRINT,
            &json!({"symbol":"symbol-2","definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0,"expected_revision":session.revision()}),
        ).unwrap();
        let project = session.project().unwrap();
        let [front, inner, empty, back] = copper::layers(project.boards().next().unwrap())[..] else { panic!("expected four copper layers") };
        let [front, inner, empty, back] = [front, inner, empty, back].map(|layer| (layer.id, layer.name.clone()));
        session.apply(
            "pcb.add_tracks",
            &json!({"layer":inner.0,"width_nm":350_000,"points":[{"x_nm":-4_000_000,"y_nm":2_000_000},{"x_nm":4_000_000,"y_nm":2_000_000}],"expected_revision":session.revision()}),
        ).unwrap();
        session.apply(
            "pcb.add_via",
            &json!({"at":{"x_nm":4_000_000,"y_nm":-2_000_000},"via_diameter_nm":650_000,"via_drill_nm":300_000,"expected_revision":session.revision()}),
        ).unwrap();
        let board = session.project().unwrap().boards().next().unwrap();
        let mask = board.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Mask && layer.side == Some(Side::Front)).unwrap().id;
        let silk = board.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(Side::Back)).unwrap().id;
        for (layer, y_nm) in [(mask, 3_000_000), (silk, -3_000_000)] {
            session
                .apply(
                    ADD_DRAWING,
                    &json!({
                        "layer":layer, "points":[{"x_nm":-4_000_000,"y_nm":y_nm},{"x_nm":4_000_000,"y_nm":y_nm}],
                        "closed":false, "stroke_nm":300_000, "expected_revision":session.revision()
                    }),
                )
                .unwrap();
        }
        let board = session.project().unwrap().boards().next().unwrap();
        let pad = board.footprints().next().unwrap().pads[0].center;
        let mut result = Vec::new();
        let selection = super::super::scene::Selection { layers: u128::MAX, visibility: Visibility::ALL, fill: None, artwork_only: false };
        super::super::surfaces::visit(
            board,
            1_600_000,
            copper::RASTER_OFFSET_MM,
            super::super::scene::Detail::STANDARD,
            selection,
            |material, _, triangle| {
                result.push((material, triangle));
            },
        )
        .unwrap();
        let covers = |material, x, y, front| {
            result.iter().any(|&(kind, [a, b, c])| {
                let cross = |p: Vec3, q: Vec3| (q.x - p.x) * (y - p.y) - (q.y - p.y) * (x - p.x);
                kind == material
                    && (a.z > 0.0) == front
                    && [cross(a, b), cross(b, c), cross(c, a)].into_iter().all(|cross| if front { cross >= 0.0 } else { cross <= 0.0 })
            })
        };
        use super::super::scene::Material;
        let [pad_x, pad_y] = pcbcraft_board_solid::board1_xy(pad).map(|nm| nm as f64 * 1e-6);
        assert!(!covers(Material::Mask, pad_x, pad_y, true));
        assert!(covers(Material::Mask, pad_x, pad_y, false));
        assert!(!covers(Material::Mask, 0.0, -3.0, true));
        assert!(covers(Material::Mask, 0.0, -3.0, false));
        assert!(covers(Material::Silkscreen, 0.0, 3.0, false));
        assert!(!covers(Material::Silkscreen, 0.0, 3.0, true));
        for side in [true, false] {
            assert!(covers(Material::MaskOverCopper, 4.22, 2.0, side), "via land shows through the mask");
            assert!(!covers(Material::MaskOverCopper, 4.0, 2.0, side), "the via drill stays open");
            assert!(!covers(Material::MaskOverCopper, 0.0, -2.0, side), "inner tracks cannot tint an outer face");
        }
        assert!(!covers(Material::MaskOverCopper, pad_x, pad_y, true), "an exposed pad has no mask tint");
        h.run();
        let before = h.state().session.inspect();
        click(&mut h, "Choose workspace");
        queue_click(&mut h, "3D render");
        wait_for_preview(&mut h);
        let camera = h.state().views.active.render.as_ref().unwrap().camera;
        let artwork: Vec<_> = super::super::scene::layers(h.state().session.project().unwrap().boards().next().unwrap())
            .into_iter()
            .enumerate()
            .skip(4)
            .map(|(index, layer)| (super::super::scene::layer_bit(index), layer.name))
            .collect();
        assert_eq!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Board").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True),);
        for name in ["Board substrate", front.1.as_str()] {
            assert_eq!(h.get_by_label(name).accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
            assert_eq!(h.get_by_label(&format!("Show layer {name}")).accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
        }
        assert_eq!(artwork.len(), 4);
        let mut mask = artwork.iter().fold(9, |mask, (bit, _)| mask | bit);
        assert_eq!(h.state().views.active.render.as_ref().unwrap().request.unwrap().visible_layers, mask);
        for (bit, name) in artwork {
            let (_, _, previous_scene) = h.state().views.active.render.as_ref().unwrap().mesh.as_ref().unwrap();
            let previous_scene = Arc::clone(previous_scene);
            queue_click(&mut h, &name);
            mask ^= bit;
            h.step();
            let state = h.state().views.active.render.as_ref().unwrap();
            assert_eq!(state.request.unwrap().visible_layers, mask);
            let (_, _, visible_scene) = state.mesh.as_ref().expect("keep the board on screen during a visibility update");
            assert!(Arc::ptr_eq(&previous_scene, visible_scene));
            wait_for_preview_matching(&mut h, |request| request.visible_layers == mask);
            assert_eq!(h.get_by_label(&name).accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
            assert_eq!(h.get_by_label(&format!("Show layer {name}")).accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
        }

        let browser = h.get_by_label("Collapse Browser").rect();
        assert!(browser.center().x < h.ctx.content_rect().center().x);
        queue_click(&mut h, "Show layer Board substrate");
        wait_for_preview_matching(&mut h, |request| !request.visibility.substrate);
        assert_eq!(h.state().views.active.render.as_ref().unwrap().request.unwrap().visible_layers, 9);
        queue_click(&mut h, "Vias");
        wait_for_preview_matching(&mut h, |request| !request.visibility.vias);
        for (name, expected_mask, expected_ids, expected_empty) in [
            (&back.1, 1, BTreeSet::from([front.0]), false),
            (&inner.1, 3, BTreeSet::from([front.0, inner.0]), false),
            (&front.1, 2, BTreeSet::from([inner.0]), false),
            (&inner.1, 0, BTreeSet::new(), true),
            (&empty.1, 4, BTreeSet::from([empty.0]), true),
        ] {
            queue_click(&mut h, name);
            wait_for_preview_matching(&mut h, |request| request.visible_layers == expected_mask);
            let state = h.state().views.active.render.as_ref().unwrap();
            let request = state.request.unwrap();
            assert_eq!(request.visible_layers, expected_mask);
            assert!(!request.visibility.substrate);
            assert!(!request.visibility.vias);
            assert_eq!(state.fork().layers, Some(expected_ids));
            assert!(state.error.is_none(), "{:?}", state.error);
            assert_eq!(state.empty, expected_empty);
            assert_eq!(state.camera, camera);
        }
        let panel = h.get_by_label("Collapse Layers").rect();
        assert!(panel.center().x > h.ctx.content_rect().center().x);
        assert!(panel.top() > browser.bottom() + 50.);
        queue_click(&mut h, "Vias");
        wait_for_preview_matching(&mut h, |request| request.visibility.vias);
        let state = h.state().views.active.render.as_ref().unwrap();
        assert!(state.request.unwrap().visibility.vias);
        assert!(!state.empty);
        click(&mut h, "Collapse Layers");
        assert!(h.query_by_label("Board substrate").is_none());
        assert!(h.state().views.active.render.as_ref().unwrap().fork().layers_collapsed);
        click(&mut h, "Expand Layers");
        queue_click(&mut h, "Board substrate");
        wait_for_preview_matching(&mut h, |request| request.visibility.substrate);
        let state = h.state().views.active.render.as_ref().unwrap();
        assert_eq!(state.request.unwrap().visible_layers, 4);
        assert!(!state.empty);
        assert_eq!(h.state().session.inspect(), before);
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        let mut depths = Vec::new();
        copper::visit(
            board,
            1_600_000,
            copper::RASTER_OFFSET_MM,
            copper::CHORD_NM,
            3,
            Visibility { vias: false, ..Visibility::ALL },
            |_, points, _| depths.push(points[0].z),
        )
        .unwrap();
        assert!(depths.iter().any(|&z| (z - copper::RASTER_OFFSET_MM).abs() < 1e-8));
        let inner_nm = pcbcraft_board_solid::copper_depths_nm(board, 1_600_000).into_iter().find(|(id, _)| *id == inner.0).map(|(_, nm)| nm).unwrap();
        assert!(inner_nm > 0 && inner_nm < 1_600_000, "inner copper lies inside the board");
        assert!(depths.iter().any(|&z| (z + inner_nm as f64 * 1e-6).abs() < 1e-8), "inner copper follows the stackup depth");
    }

    /// Check the left Browser's board choices independently of the current single-board engine.
    #[test]
    fn board_browser_shows_multiple_boards_on_the_left() {
        let mut h = egui_kittest::Harness::new_ui_state(
            |ui, selected| {
                let bounds = ui.available_rect_before_wrap();
                let (rect, _, choice) =
                    chrome::boards_card(ui, ui.scope_id().with("browser"), bounds, false, &[(1, "Board A"), (2, "Board B")], Some(*selected), |_| {});
                assert!(rect.right() < bounds.center().x);
                if let Some(board) = choice {
                    *selected = board;
                }
            },
            1,
        );
        h.run();
        h.get_by_label("Board B").click();
        h.run();
        assert_eq!(*h.state(), 2);
    }

    /// Build an offset board with a cutout and a drill, then exercise opening, Browse and undo.
    #[test]
    fn workspace_previews_the_board_and_recovers_after_undo() {
        let mut h = harness();
        h.state_mut().run("project.new", &json!({"create_board":true, "name":"Render test"}));
        {
            let session = &mut h.state_mut().session;
            session.apply("pcb.initialize_board_setup", &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
            outline(session, [[5_000_000, -3_000_000], [55_000_000, -3_000_000], [55_000_000, 27_000_000], [5_000_000, 27_000_000]]);
            outline(session, [[30_000_000, 8_000_000], [38_000_000, 8_000_000], [38_000_000, 14_000_000], [30_000_000, 14_000_000]]);
            session
                .apply(
                    "pcb.add_via",
                    &json!({"at":{"x_nm":12_000_001,"y_nm":6_000_003},"via_diameter_nm":4_000_000,"via_drill_nm":3_000_000,"expected_revision":session.revision()}),
                )
                .unwrap();
        }
        h.run();
        let before = h.state().session.inspect();
        let target = h.state().session.project().unwrap().board_target().unwrap();
        let board = h.state().session.project().unwrap().board_view(target).unwrap();
        let drill_vertices = |chord| {
            let (mesh, _) = display_board(board, chord).unwrap();
            mesh.positions_nm
                .into_iter()
                .filter(|&[x, y, z]| z == 0 && (((x - 12_000_001) as f64).hypot((y + 6_000_003) as f64) - 1_500_000.).abs() <= 1.)
                .collect::<std::collections::BTreeSet<_>>()
                .len()
        };
        let coarse = drill_vertices(10_000);
        assert!(coarse >= 12);
        assert!(drill_vertices(copper::CHORD_NM) >= 2 * coarse);

        click(&mut h, "Choose workspace");
        // The preview spinner repaints until the worker finishes. Step through the click
        // in the bounded worker wait instead of asking the harness to settle first.
        queue_click(&mut h, "3D render");
        wait_for_preview(&mut h);
        let state = h.state().views.active.render.as_ref().unwrap();
        assert_eq!(state.target, Some(target));
        assert_eq!(h.state().workspace_key(), "render");
        assert!(h.state().views.active.input(&h.state().session).is_none());
        let (bounds, thickness, _) = state.mesh.as_ref().unwrap();
        let extent = bounds.max - bounds.min;
        assert!((extent.x - 50.0).abs() < 0.001 && (extent.y - 30.0).abs() < 0.001 && (extent.z - 1.6).abs() < 0.001);
        assert_eq!(thickness.nm(), 1_600_000);
        let board = h.state().session.project().unwrap().board_view(target).unwrap();
        let (mesh, thickness) = display_board(board, copper::CHORD_NM).unwrap();
        let mut plated_wall_faces = 0;
        let mut rim = (f64::INFINITY, f64::NEG_INFINITY);
        let mut lands = rim;
        super::super::scene::visit(
            &mesh,
            board,
            thickness.nm(),
            copper::RASTER_OFFSET_MM,
            super::super::scene::Selection {
                layers: 3,
                visibility: Visibility { substrate: false, ..Visibility::ALL },
                fill: None,
                artwork_only: false,
            },
            |material, _, points, normals| {
                assert!(matches!(material, super::super::scene::Material::Copper));
                let range = if normals.iter().all(|normal| normal.z.abs() < 0.01) {
                    assert!(normals[0] != normals[1] || normals[0] != normals[2]);
                    plated_wall_faces += 1;
                    &mut rim
                } else {
                    &mut lands
                };
                for point in points {
                    range.0 = range.0.min(point.z);
                    range.1 = range.1.max(point.z);
                }
            },
        )
        .unwrap();
        assert!(plated_wall_faces > 100, "the round via should have finely tessellated copper walls");
        assert!((rim.0 - lands.0).abs() < 1e-9 && (rim.1 - lands.1).abs() < 1e-9, "both rims should meet the lands");

        click(&mut h, "Choose a board in this project");
        assert!(matches!(h.state().dialog, Dialog::BrowseRenderBoard(_)));
        h.get_by_label("Browse Boards");
        click(&mut h, "Cancel");
        assert!(matches!(h.state().dialog, Dialog::None));
        let valid = h.state().views.active.render.as_ref().unwrap();
        let key = valid.key;
        let camera = valid.camera;
        click(&mut h, "Choose a board in this project");
        click(&mut h, "Open");
        let valid = h.state().views.active.render.as_ref().unwrap();
        assert_eq!(valid.key, key);
        assert_eq!(valid.camera, camera);

        // The engine supports one physical board per project. A recoverable error on that
        // board makes confirmation observable even when the selected target stays the same.
        let failed = h.state_mut().views.active.render.as_mut().unwrap();
        failed.displayed = None;
        failed.mesh = None;
        failed.error = Some("Preview worker unavailable".into());
        click(&mut h, "Choose a board in this project");
        queue_click(&mut h, "Open");
        wait_for_preview(&mut h);
        assert!(matches!(h.state().dialog, Dialog::None));
        let rebuilt = h.state().views.active.render.as_ref().unwrap();
        assert_eq!(rebuilt.target, Some(target));
        assert_eq!(rebuilt.camera, camera);
        assert!(rebuilt.mesh.is_some());
        assert!(rebuilt.error.is_none());
        assert_eq!(rebuilt.key, key + 1);
        assert_eq!(h.state().session.inspect(), before);

        click(&mut h, "Assistant");
        h.get_by_role(egui::accesskit::Role::MultilineTextInput);
        click(&mut h, "Close Assistant");

        let camera = {
            let state = h.state_mut().views.active.render.as_mut().unwrap();
            state.camera.set_view(StandardView::Bottom);
            state.camera
        };
        outline(&mut h.state_mut().session, [[50_000_000, 20_000_000], [60_000_000, 20_000_000], [60_000_000, 30_000_000], [50_000_000, 30_000_000]]);
        wait_for_preview(&mut h);
        assert!(
            h.state()
                .views
                .active
                .render
                .as_ref()
                .unwrap()
                .error
                .as_deref()
                .is_some_and(|error| error.contains("Board Outline contours cross or touch"))
        );
        h.state_mut().session.execute("edit.undo", &serde_json::Value::Null).unwrap();
        wait_for_preview(&mut h);
        let state = h.state().views.active.render.as_ref().unwrap();
        assert!(state.mesh.is_some());
        assert_eq!(state.camera, camera);
    }

    #[test]
    fn nav_mode_hit_testing_uses_the_new_render_pane_without_a_2d_canvas() {
        let mut h = harness();
        h.set_size(egui::vec2(1800., 900.));
        resistor_with_board_at_origin(&mut h);
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        outline(&mut app.session, [[-7_000_000, -5_000_000], [7_000_000, -5_000_000], [7_000_000, 5_000_000], [-7_000_000, 5_000_000]]);
        let pcb = app.views.active.id();
        app.views.switch_workspace(pcb, crate::editor_view::Workspace::Board, &app.session);
        app.place_render(&ctx, Placement::Beside).unwrap();
        app.views.active.render.as_mut().unwrap().models_open = true;
        wait_for_preview(&mut h);

        let app = h.state_mut();
        assert_ne!(app.views.active.id(), pcb);
        assert!(app.views.active.camera.painted_rect().is_none());
        let render = app.views.active.render.as_ref().unwrap();
        let canvas = render.mesh_ready_rect().unwrap();
        let cards = render.cards.unwrap();
        let [_, models, _, _, compass] = cards;
        assert!(models.is_positive());
        assert!(!app.pointer_can_start_nav_mode(&ctx, models.center()));
        assert!(app.pointer_can_start_nav_mode(&ctx, canvas.center()));
        assert!(!app.pointer_can_start_nav_mode(&ctx, compass.center()));

        // The headless harness has no GPU pipeline to paint and register the bar.
        let bar = canvas_navigation::layout(workspace::catalog::uncovered(canvas, &cards), false).rect;
        app.views.active.render.as_mut().unwrap().mesh = None;
        assert!(!app.pointer_can_start_nav_mode(&ctx, bar.center()));
        app.note_navigation_bar(bar);
        assert!(app.pointer_can_start_nav_mode(&ctx, bar.center()));
    }

    /// Named-view and fit keyboard shortcuts orient or fit only the focused 3D render pane
    /// matching `StandardView`, ignore modified chords, dialogs, text fields and unfocused panes,
    /// and never edit the project.
    #[test]
    fn named_view_and_fit_shortcuts_match_standard_views_and_respect_focus_gates() {
        let mut h = harness();
        h.set_size(egui::vec2(1280., 850.));
        resistor_with_board_at_origin(&mut h);
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.session.apply("pcb.initialize_board_setup", &json!({"copper_layers": 2, "expected_revision": app.session.revision()})).unwrap();
        outline(&mut app.session, [[-7_000_000, -5_000_000], [7_000_000, -5_000_000], [7_000_000, 5_000_000], [-7_000_000, 5_000_000]]);
        let pcb = app.views.active.id();
        app.views.switch_workspace(pcb, crate::editor_view::Workspace::Board, &app.session);
        app.place_render(&ctx, Placement::Beside).unwrap();
        let render = app.views.active.id();
        assert_ne!(render, pcb);
        wait_for_preview(&mut h);
        let project_before = h.state().session.inspect();

        let cases = [
            (egui::Key::Num1, StandardView::Top, "top"),
            (egui::Key::Num2, StandardView::Bottom, "bottom"),
            (egui::Key::Num3, StandardView::Front, "front"),
            (egui::Key::Num4, StandardView::Back, "back"),
            (egui::Key::Num5, StandardView::Left, "left"),
            (egui::Key::Num6, StandardView::Right, "right"),
            (egui::Key::Num0, StandardView::Iso, "isometric"),
        ];
        for (key, view, label) in cases {
            h.key_press(key);
            h.run();
            let state = h.state().views.view(render).unwrap().render.as_ref().unwrap();
            let mut expected = state.camera;
            expected.set_view(view);
            assert_eq!(state.camera, expected, "{label} camera should match StandardView::{view:?}");
            assert_eq!(state.orientation(), Some(label));
        }

        // Fit shortcut requests a fit without changing the current orientation.
        h.key_press(egui::Key::Num3);
        h.run();
        let before_fit = {
            let state = h.state_mut().views.view_mut(render).unwrap().render.as_mut().unwrap();
            state.fit = false;
            state.camera
        };
        h.key_press(egui::Key::F);
        h.run();
        let state = h.state().views.view(render).unwrap().render.as_ref().unwrap();
        assert!(state.fit, "F should request a 3D view fit");
        assert_eq!(state.camera, before_fit, "Fit should preserve orientation");
        assert_eq!(state.orientation(), Some("front"));

        // Modified chords must not trigger named-view or fit shortcuts.
        h.state_mut().views.view_mut(render).unwrap().render.as_mut().unwrap().fit = false;
        for (modifiers, key) in [
            (egui::Modifiers::COMMAND, egui::Key::Num1),
            (egui::Modifiers::SHIFT, egui::Key::Num2),
            (egui::Modifiers::ALT, egui::Key::Num0),
            (egui::Modifiers::COMMAND, egui::Key::F),
            (egui::Modifiers::SHIFT, egui::Key::F),
        ] {
            h.key_press_modifiers(modifiers, key);
            h.run();
            let state = h.state().views.view(render).unwrap().render.as_ref().unwrap();
            assert_eq!(state.orientation(), Some("front"), "{modifiers:?}+{key:?} must not change orientation");
            assert!(!state.fit, "{modifiers:?}+{key:?} must not trigger fit");
        }

        // Open dialogs and focused text inputs must block 3D view shortcuts.
        click(&mut h, "Choose a board in this project");
        assert!(matches!(h.state().dialog, Dialog::BrowseRenderBoard(_)));
        h.key_press(egui::Key::Num1);
        h.key_press(egui::Key::F);
        h.run();
        let state = h.state().views.view(render).unwrap().render.as_ref().unwrap();
        assert_eq!(state.orientation(), Some("front"));
        assert!(!state.fit);
        click(&mut h, "Cancel");

        click(&mut h, "Assistant");
        h.get_by_role(egui::accesskit::Role::MultilineTextInput).click();
        h.run();
        h.key_press(egui::Key::Num2);
        h.key_press(egui::Key::F);
        h.run();
        let state = h.state().views.view(render).unwrap().render.as_ref().unwrap();
        assert_eq!(state.orientation(), Some("front"));
        assert!(!state.fit);
        click(&mut h, "Close Assistant");

        // Focusing the sibling PCB pane leaves the 3D render pane untouched by 3D view keys.
        h.state_mut().activate_editor(&ctx, pcb);
        h.run();
        h.key_press(egui::Key::Num1);
        h.run();
        let state = h.state().views.view(render).unwrap().render.as_ref().unwrap();
        assert_eq!(state.orientation(), Some("front"));
        assert!(!state.fit);

        assert_eq!(h.state().session.inspect(), project_before);
    }
}
