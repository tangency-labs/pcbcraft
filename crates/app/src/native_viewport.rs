//! Offscreen viewport adapter shared by read-only board and model previews.
use eframe::egui_wgpu::{self, RenderState, wgpu};
use egui::{Rect, Ui};
use solidcore_record::Vec3;
use solidcraft_viewport::{Camera, vec::Bounds};
use solidcraft_viewport_gpu::view::{Frame, SceneSlot};
#[cfg(not(target_arch = "wasm32"))]
use solidcraft_viewport_gpu::view::{GpuTarget, Renderer};
#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(any(test, target_arch = "wasm32"))]
mod transparency;
#[cfg(target_arch = "wasm32")]
use browser::Renderer;
use std::sync::{Arc, Mutex};

/// Convert the shared camera vector to the GPU vertex layout.
fn vector(v: Vec3) -> [f32; 3] {
    [v.x as f32, v.y as f32, v.z as f32]
}

pub(crate) type Pipeline = Arc<Mutex<Renderer>>;

/// Build a renderer with its own offscreen depth buffer. Each pane has a separate picture and
/// camera, because the shared callback resource supports only one prepared frame per render pass.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn pipeline(rs: &RenderState) -> Pipeline {
    Arc::new(Mutex::new(renderer(&rs.device, rs.target_format)))
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn renderer(device: &wgpu::Device, format: wgpu::TextureFormat) -> Renderer {
    let window = GpuTarget { format, depth: None, samples: 1, tess: false, oit: false, edges: false };
    let scene = GpuTarget { depth: Some(wgpu::TextureFormat::Depth24Plus), ..window };
    Renderer::with_window_target(device, scene, window, None)
}

/// Shown in a preview pane when the browser cannot create its renderer.
#[cfg(target_arch = "wasm32")]
pub(crate) const UNAVAILABLE: &str = "3D rendering is unavailable in this browser.";

/// Build a pane's renderer inside error scopes. wgpu stops the whole app on an uncaptured
/// device error, so a browser that rejects the preview shaders must report it to the pane.
#[cfg(target_arch = "wasm32")]
pub(crate) async fn try_pipeline(rs: &RenderState) -> Result<Pipeline, String> {
    let scopes =
        [wgpu::ErrorFilter::Validation, wgpu::ErrorFilter::Internal, wgpu::ErrorFilter::OutOfMemory].map(|filter| rs.device.push_error_scope(filter));
    let renderer = Renderer::new(&rs.device, rs.target_format);
    // Popping takes effect at once, innermost first, so later frames stay outside these scopes.
    let captured = scopes.into_iter().rev().map(|scope| scope.pop()).collect::<Vec<_>>();
    // The log carries a stable code, never the browser's error text. Codes follow the pop order.
    let mut failure = None;
    for (code, error) in ["out_of_memory", "internal", "validation"].into_iter().zip(captured) {
        if error.await.is_some() {
            failure.get_or_insert(code);
        }
    }
    match failure {
        Some(code) => {
            log::warn!("preview: renderer unavailable; code={code}");
            Err(UNAVAILABLE.into())
        }
        None => Ok(Arc::new(Mutex::new(renderer))),
    }
}

/// Pass a pane's camera and the current mesh to the shared offscreen renderer.
pub(crate) fn paint(
    ui: &Ui,
    rect: Rect,
    camera: &Camera,
    bounds: &Bounds,
    key: u64,
    slot: &SceneSlot,
    pipeline: &Pipeline,
    #[cfg(target_arch = "wasm32")] navigating: bool,
) {
    #[cfg(not(target_arch = "wasm32"))]
    let frame = frame(rect, ui.ctx().pixels_per_point(), camera, bounds, key, slot);
    #[cfg(target_arch = "wasm32")]
    let frame = frame(rect, ui.ctx().pixels_per_point(), camera, bounds, key, slot, navigating);
    ui.painter().add(egui_wgpu::Callback::new_paint_callback(rect, Callback { pipeline: pipeline.clone(), frame }));
}

pub(crate) fn frame(
    rect: Rect,
    scale: f32,
    camera: &Camera,
    bounds: &Bounds,
    key: u64,
    slot: &SceneSlot,
    #[cfg(target_arch = "wasm32")] navigating: bool,
) -> Frame {
    let projection = camera.view_proj_bounds(f64::from(rect.width() / rect.height()), bounds);
    let eye = vector(camera.eye());
    let empty = Arc::new(Mutex::new(None));
    Frame {
        product_lights: None,
        product: false,
        upload_error: None,
        key,
        slot: slot.clone(),
        sketch_key: 0,
        sketch_slot: empty.clone(),
        hl_key: 0,
        hl_slot: empty.clone(),
        hover_body: None,
        pv_key: 0,
        pv_slot: empty,
        pv_hide: false,
        preview_bounds: None,
        view_proj: projection.to_f32(),
        turned_depth: None,
        back: vector(camera.back()),
        size_px: (rect.size() * scale).into(),
        // Read-only previews do not apply section planes.
        clip: [[0.0; 4]; solidcraft_viewport::MAX_SECTION_PLANES],
        clip_hatch: [0; solidcraft_viewport::MAX_SECTION_PLANES],
        selection_all: false,
        cap: [0.0; 4],
        images: Vec::new(),
        clouds: Vec::new(),
        analysis: [0.0; 8],
        analysis_colors: [0.0; 36],
        access: None,
        outline: false,
        eye: [eye[0], eye[1], eye[2], 0.0],
        ao_radius: 0.0,
        ao_samples: 0,
        edge_px: solidcraft_viewport_gpu::view::EDGE_PX,
        occlusion: false,
        // The shared viewport falls back to native resolution when the target budget is exceeded.
        #[cfg(not(target_arch = "wasm32"))]
        ssaa: 2.0,
        #[cfg(target_arch = "wasm32")]
        ssaa: if navigating { 1.0 } else { 2.0 },
        hover_tint: [0.0; 3],
        selection_tint: [0.0; 3],
        hatch: Default::default(),
        sky: [0.0; 4],
        moving: None,
        motions: Default::default(),
        ground: None,
    }
}

struct Callback {
    pipeline: Pipeline,
    frame: Frame,
}

impl egui_wgpu::CallbackTrait for Callback {
    /// Prepare the offscreen picture belonging to this pane; sibling callbacks have separate renderers.
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &egui_wgpu::ScreenDescriptor,
        encoder: &mut wgpu::CommandEncoder,
        _resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if let Ok(mut renderer) = self.pipeline.lock() {
            renderer.prepare(device, queue, encoder, &self.frame);
        }
        Vec::new()
    }

    /// Composite this pane's picture in the egui pass at its DPI-adjusted rectangle.
    fn paint(&self, info: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, _resources: &egui_wgpu::CallbackResources) {
        let vp = info.viewport_in_pixels();
        if let Ok(renderer) = self.pipeline.lock() {
            renderer.paint(&self.frame, pass, [vp.left_px as f32, vp.top_px as f32, vp.width_px as f32, vp.height_px as f32]);
        }
    }
}
