//! GPU path tracing for the live board camera.

use super::{
    native::{Progress, Request, SceneInput},
    scene::{self, Colors, Material},
};
use crate::editor_layout::HostId;
use eframe::egui_wgpu::{RenderState, wgpu};
use egui::{ColorImage, Context};
use pcbcraft_engine::Project;
use solidcore_record::Vec3;
use solidcraft_geom::{Aabb3, Mesh};
use solidcraft_render::{
    ProductMesh, ProductScene,
    job::{
        CancelToken, DenoiseSettings, DirectionalLightOptions, DirectionalLights, ErrorCode, ImageHost, ImageRequest, JobId, JobOptions, Phase,
        StudioLighting, finishing::Finishing,
    },
    lighting::environment::EnvironmentSource,
};
use solidcraft_viewport::{
    Camera,
    surface::{OpaqueSurface, srgb8_to_linear},
};
use std::{
    collections::BTreeMap,
    f64::consts::{FRAC_PI_2, PI, TAU},
    sync::{Arc, Mutex, OnceLock, Weak, mpsc},
    time::Duration,
};

pub(super) type Outcome = Result<ColorImage, String>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Pose {
    pub camera: Camera,
    pub size: [u32; 2],
}

struct Pending {
    request: Request,
    cancel: CancelToken,
    receiver: mpsc::Receiver<Outcome>,
    progress: Progress,
}

/// One GPU frame at a time for the entire editor. The slot is held until the worker exits,
/// including after cancellation, so repeated clicks or closing panes cannot accumulate threads.
#[derive(Default)]
pub(super) struct Worker {
    backend: Option<Arc<Backend>>,
    pending: Option<Pending>,
    serial: u64,
}

/// The path tracer owns an independent device on the application's hardware adapter. Its
/// pipeline is initialized by the render worker, and reused until the editor closes.
struct Backend {
    adapter: wgpu::Adapter,
    host: OnceLock<Result<ImageHost, String>>,
    scene: Mutex<Option<CachedScene>>,
    studio: OnceLock<Result<Arc<EnvironmentSource>, String>>,
}

struct CachedScene {
    request: Request,
    // Preserve allocation identity without keeping the board snapshot alive.
    project: Weak<Project>,
    scene: ProductScene,
}

impl CachedScene {
    fn matches(&self, request: Request, project: &Arc<Project>) -> bool {
        self.request == request && std::ptr::eq(self.project.as_ptr(), Arc::as_ptr(project))
    }
}

impl Worker {
    /// Discover a compatible hardware adapter from the running viewport without creating a
    /// ray-tracing device. Windows retains the viewport's Vulkan-only safety boundary.
    pub(super) fn new(render: Option<&RenderState>) -> Self {
        let backend = render
            .and_then(|render| {
                if compatible(&render.adapter) {
                    return Some(&render.adapter);
                }
                if cfg!(target_os = "windows") {
                    return None;
                }
                render
                    .available_adapters
                    .iter()
                    .filter(|adapter| compatible(adapter))
                    .max_by_key(|adapter| u8::from(adapter.get_info().device_type == wgpu::DeviceType::DiscreteGpu))
            })
            .map(|adapter| Arc::new(Backend { adapter: adapter.clone(), host: OnceLock::new(), scene: Mutex::new(None), studio: OnceLock::new() }));
        Self { backend, pending: None, serial: 0 }
    }

    /// Render is available only for hardware that can open a Vulkan or Metal path device.
    pub(super) fn available(&self) -> bool {
        self.backend.as_ref().is_some_and(|backend| !matches!(backend.host.get(), Some(Err(_))))
    }

    pub(super) fn progress(&self, request: Request) -> Option<&'static str> {
        let pending = self.pending.as_ref()?;
        (pending.request == request && !pending.cancel.is_cancelled()).then(|| pending.progress.message()).flatten()
    }

    /// Return the current owner and captured board revision, while the worker holds its slot.
    pub(super) fn request(&self) -> Option<Request> {
        self.pending.as_ref().map(|pending| pending.request)
    }

    /// Cancel the current job only when the caller owns its captured request.
    pub(super) fn cancel(&self, request: Request) {
        if let Some(pending) = &self.pending
            && pending.request == request
        {
            pending.cancel.cancel();
        }
    }

    /// Start a frame from an immutable board and a copied camera. Geometry and image encoding
    /// both run off the editor thread. Cancelled results stay local to their original pane.
    pub(super) fn start(&mut self, ctx: &Context, host: HostId, request: Request, input: SceneInput, pose: Pose) -> Result<(), String> {
        if self.pending.is_some() {
            return Err("Another ray-traced frame is rendering.".into());
        }
        if !self.available() {
            return Err("GPU ray tracing requires a compatible hardware Vulkan or Metal adapter.".into());
        }
        let backend = self.backend.clone().ok_or("GPU ray tracing is unavailable.")?;
        self.serial = self.serial.checked_add(1).ok_or("Too many board images rendered in this session.")?;
        let serial = self.serial;
        let (sender, receiver) = mpsc::channel();
        let cancel = CancelToken::default();
        let background_cancel = cancel.clone();
        let message = if backend.host.get().is_some() { "Preparing ray-traced frame…" } else { "Preparing ray-tracing shaders…" };
        let progress = Progress::new(ctx, host, message);
        let background = progress.clone();
        std::thread::Builder::new()
            .name("pcbcraft-ray-trace".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let host = backend.host.get_or_init(|| solidcraft_gpu::path::host_on_adapter(&backend.adapter).map_err(|e| e.to_string()));
                    let host = host.as_ref().map_err(Clone::clone)?;
                    let project = &input.project;
                    let scene = {
                        let mut cached = backend.scene.lock().map_err(|_| "The ray-traced scene cache is unavailable.")?;
                        if cached.as_ref().is_none_or(|entry| !entry.matches(request, project)) {
                            background.report("Building ray-tracing geometry…");
                            let scene = build_scene_with_reference(
                                project,
                                request,
                                input.fill.as_deref(),
                                &input.colors,
                                input.bodies.as_deref(),
                                input.enclosure.as_deref(),
                                &background_cancel,
                            )?;
                            *cached = Some(CachedScene { request, project: Arc::downgrade(project), scene });
                        }
                        cached.as_ref().ok_or("The ray-traced scene is unavailable.")?.scene.clone()
                    };
                    let environment = backend.studio.get_or_init(studio_environment).as_ref().map_err(Clone::clone)?;
                    let frame = Frame { scene, pose, environment: Some(Arc::clone(environment)) };
                    render(host, serial, request.revision, frame, background_cancel, |message| background.report(message))
                }))
                .unwrap_or_else(|_| Err("The ray-traced render stopped unexpectedly.".into()));
                let _ = sender.send(result);
                background.repaint();
            })
            .map_err(|error| format!("Could not start ray tracing. {error}"))?;
        self.pending = Some(Pending { request, cancel, receiver, progress });
        Ok(())
    }

    /// Reserve the real worker slot with a test-controlled completion channel and no GPU dependency.
    #[cfg(test)]
    pub(super) fn test_pending_frame(&mut self, ctx: &Context, host: HostId, request: Request) -> mpsc::Sender<Outcome> {
        assert!(self.pending.is_none());
        let (sender, receiver) = mpsc::channel();
        let progress = Progress::new(ctx, host, "Building test frame…");
        self.pending = Some(Pending { request, cancel: CancelToken::default(), receiver, progress });
        sender
    }

    /// Return completed work and release the slot. Explicitly cancelled images are discarded
    /// even when cancellation races with the worker's final publication.
    pub(super) fn poll(&mut self) -> Option<(Request, Option<Outcome>)> {
        let pending = self.pending.as_ref()?;
        let result = match pending.receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => Err("The ray-traced render stopped unexpectedly.".into()),
        };
        let result = (pending.request, (!pending.cancel.is_cancelled()).then_some(result));
        self.pending = None;
        Some(result)
    }
}

impl Drop for Worker {
    /// Dropping the editor cancels work without joining a busy render thread.
    fn drop(&mut self) {
        if let Some(pending) = &self.pending {
            pending.cancel.cancel();
        }
    }
}

/// Software Vulkan devices must never enable the Render action.
fn hardware(device_type: wgpu::DeviceType) -> bool {
    matches!(device_type, wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu | wgpu::DeviceType::VirtualGpu)
}

/// Limit ray tracing to hardware adapters on a supported compute backend.
fn supports(info: &wgpu::AdapterInfo) -> bool {
    hardware(info.device_type) && matches!(info.backend, wgpu::Backend::Vulkan | wgpu::Backend::Metal)
}

/// Match the path device's storage-buffer requirement before showing Render as enabled.
fn compatible(adapter: &wgpu::Adapter) -> bool {
    supports(&adapter.get_info()) && adapter.limits().max_storage_buffers_per_shader_stage >= 6
}

const SUPERSAMPLED_OUTPUT_PIXELS: u32 = 3_000_000;

impl Pose {
    /// Request the pane's physical pixel size up to a 4K image budget.
    pub(super) fn for_viewport(camera: Camera, pixels: egui::Vec2) -> Self {
        Self { camera, size: fit_image(pixels, 3840.0, 3840 * 2160) }
    }
}

/// Scale both dimensions together, keeping portrait and panoramic panes in proportion.
fn fit_image(pixels: egui::Vec2, max_edge: f64, max_pixels: u32) -> [u32; 2] {
    let width = f64::from(pixels.x).max(1.0);
    let height = f64::from(pixels.y).max(1.0);
    let scale = 1.0_f64.min(max_edge / width.max(height)).min((f64::from(max_pixels) / (width * height)).sqrt());
    [width, height].map(|edge| (edge * scale).floor().max(1.0) as u32)
}

/// Build a scene without a STEP reference, for tests and the performance workload.
#[cfg(any(test, feature = "performance-harness"))]
pub(super) fn build_scene(
    project: &Project,
    request: Request,
    fill: Option<&pcbcraft_engine::board::fill::Fill>,
    colors: &Colors,
    bodies: Option<&super::components::Bodies>,
    cancel: &CancelToken,
) -> Result<ProductScene, String> {
    build_scene_with_reference(project, request, fill, colors, bodies, None, cancel)
}

/// Convert the board once per snapshot. Camera-only changes can share its immutable meshes.
fn build_scene_with_reference(
    project: &Project,
    request: Request,
    fill: Option<&pcbcraft_engine::board::fill::Fill>,
    colors: &Colors,
    bodies: Option<&super::components::Bodies>,
    reference: Option<&pcbcraft_board_solid::enclosure::Preview>,
    cancel: &CancelToken,
) -> Result<ProductScene, String> {
    cancel.check().map_err(|err| err.to_string())?;
    let board = project.board_view(request.target).ok_or("This board is no longer available.")?;
    let (mesh, thickness) = pcbcraft_board_solid::display_board(board, super::copper::CHORD_NM).map_err(|err| err.to_string())?;
    let mut surfaces = BTreeMap::<_, Mesh>::new();
    let mut bounds = Aabb3::EMPTY;
    let mut append = |material, rgba, points: [Vec3; 3], normals: [Vec3; 3]| {
        let output = surfaces.entry((material, rgba)).or_default();
        let vertex = output.positions.len() as u32;
        output.positions.extend(points);
        output.normals.extend(normals);
        output.triangles.push([vertex, vertex + 1, vertex + 2]);
        output.tri_face.push(0);
        for point in points {
            bounds.add(point);
        }
    };
    scene::visit(
        &mesh,
        board,
        thickness.nm(),
        super::copper::RAYTRACE_OFFSET_MM,
        scene::Selection { layers: request.visible_layers, visibility: request.visibility, fill, artwork_only: false },
        |material, layer, points, normals| append(material, colors.rgba(material, layer), points, normals),
    )?;
    if let Some(reference) = reference {
        scene::visit_enclosure(
            &mesh,
            reference,
            || cancel.check().is_err(),
            |points, normals| {
                append(Material::Enclosure, Material::Enclosure.rgba(), points, normals);
            },
        )
        .ok_or("STEP preview cancelled.")?;
    }
    if request.visibility.components
        && let Some(bodies) = bodies
    {
        bodies.visit(|points, n, color| append(Material::Component, color.unwrap_or_else(|| colors.rgba(Material::Component, None)), points, [n; 3]));
    }
    cancel.check().map_err(|err| err.to_string())?;
    let meshes = surfaces.into_iter().map(|((material, color), mesh)| material_mesh(material, color, mesh)).collect::<Result<_, _>>()?;
    Ok(ProductScene { bounds, meshes })
}

/// Bake a small, world-fixed studio with two upper softboxes and weaker lower fill.
fn studio_environment() -> Result<Arc<EnvironmentSource>, String> {
    const WIDTH: usize = 192;
    const HEIGHT: usize = 96;
    let mut pixels = Vec::with_capacity(WIDTH * HEIGHT);
    for row in 0..HEIGHT {
        let elevation = FRAC_PI_2 - PI * (row as f64 + 0.5) / HEIGHT as f64;
        for column in 0..WIDTH {
            let azimuth = TAU * (column as f64 + 0.5) / WIDTH as f64;
            let radiance = 0.30
                + 0.18 * elevation.sin().max(0.0)
                + 1.8 * softbox(azimuth, elevation, [75.0, 30.0], [37.0, 8.0])
                + 2.8 * softbox(azimuth, elevation, [132.0, 57.0], [51.0, 27.0])
                + 1.45 * softbox(azimuth, elevation, [290.0, -43.0], [48.0, 23.0]);
            pixels.push(image::Rgb([radiance as f32; 3]));
        }
    }
    let mut encoded = Vec::new();
    image::codecs::hdr::HdrEncoder::new(&mut encoded).encode(&pixels, WIDTH, HEIGHT).map_err(|error| error.to_string())?;
    // The samples above are generated directly in linear sRGB.
    EnvironmentSource::hdr(encoded, 0.0, 1.0, true).map(Arc::new).map_err(|error| error.to_string())
}

fn softbox(azimuth: f64, elevation: f64, [heading, height]: [f64; 2], [half_width, half_height]: [f64; 2]) -> f64 {
    let horizontal = ((azimuth - heading.to_radians() + PI).rem_euclid(TAU) - PI).abs() / half_width.to_radians();
    let vertical = (elevation - height.to_radians()).abs() / half_height.to_radians();
    let edge = ((1.0 - horizontal.max(vertical)) / 0.35).clamp(0.0, 1.0);
    edge * edge * (3.0 - 2.0 * edge)
}

struct Frame {
    scene: ProductScene,
    pose: Pose,
    environment: Option<Arc<EnvironmentSource>>,
}

/// Trace the settled camera once while retaining the full preview resolution.
fn render(host: &ImageHost, serial: u64, revision: u64, frame: Frame, cancel: CancelToken, mut progress: impl FnMut(&'static str)) -> Outcome {
    let Frame { scene, pose, environment } = frame;
    let camera = pose.camera;
    let grazing = camera.back().z.abs() < 15_f64.to_radians().sin();
    let [width, height] = pose.size;
    // Directional lights illuminate both sides without putting emitter geometry in the camera view.
    let directional_lights = DirectionalLights::new(&[
        DirectionalLightOptions { direction: [0.38, -0.52, 1.0], color: [1.0, 0.98, 0.94], intensity: 1.05 },
        DirectionalLightOptions { direction: [-0.38, -0.52, -1.0], color: [1.0, 0.98, 0.94], intensity: 1.05 },
    ])
    .map_err(|error| error.to_string())?;
    let supersampling = if width * height <= SUPERSAMPLED_OUTPUT_PIXELS { 2 } else { 1 };
    let samples = if grazing { 32 } else { 24 };
    let options = JobOptions {
        samples: samples / supersampling,
        supersampling,
        exposure_ev: 0.30,
        finishing: Finishing { contrast: 1.12, saturation: 1.10, ..Finishing::default() },
        max_depth: 3,
        lighting: Some(StudioLighting {
            environment: [if environment.is_some() { 0.0 } else { 0.55 }; 3],
            directional_lights,
            ..StudioLighting::default()
        }),
        denoise: true,
        denoise_settings: DenoiseSettings { passes: 3, strength: 0.92, firefly_suppression: true, ..DenoiseSettings::default() },
        ..JobOptions::default()
    };
    // The selected ImageHost supplies the compute integrator. The per-request CPU raytrace
    // override must stay empty when submitting to SolidCraft's GPU executor.
    let input = ImageRequest {
        camera,
        width,
        height,
        studio_weights: None,
        environment,
        textures: None,
        integrator: Default::default(),
        raytrace: None,
        background: [43, 46, 54],
        transparent_background: true,
    };
    cancel.check().map_err(|err| err.to_string())?;
    // PCBcraft revisions start at zero. SolidCraft reserves zero for invalid job identities.
    let generation = revision.saturating_add(1);
    let job_id = JobId { session: 1, serial, generation };
    // Carry navigation cancellation through CPU scene preparation as well as GPU execution.
    progress("Preparing ray-traced frame…");
    let prepared = match host.prepare_submission(scene.clone(), input.clone(), options, None, cancel.clone()) {
        Err(error) if error.code == ErrorCode::LimitExceeded => {
            // Preserve a usable preview if the adapter cannot admit the higher-resolution grid.
            let [width, height] = fit_image(egui::vec2(width as f32, height as f32), 2560.0, SUPERSAMPLED_OUTPUT_PIXELS);
            let fallback = ImageRequest { width, height, ..input };
            let options = JobOptions { supersampling: 1, samples, ..options };
            cancel.check().map_err(|error| error.to_string())?;
            host.prepare_submission(scene, fallback, options, None, cancel.clone())
        }
        result => result,
    }
    .map_err(|error| error.to_string())?;
    let job = host.submit_prepared(job_id, generation, prepared).map_err(|error| error.to_string())?;
    progress("Ray tracing…");
    loop {
        if cancel.is_cancelled() {
            job.cancel().map_err(|error| error.to_string())?;
        }
        let status = job.status().map_err(|error| error.to_string())?;
        if status.progress.phase.terminal() && job.work_released() {
            if status.progress.phase != Phase::Completed {
                return Err(status.error.map_or_else(|| "GPU ray tracing did not complete.".into(), |error| error.to_string()));
            }
            let frame = job.frame().map_err(|error| error.to_string())?.ok_or("The GPU completed without producing an image.")?;
            if frame.info.executor.as_str() != "gpu-path" {
                return Err("The renderer did not use the GPU path executor.".into());
            }
            let image = image::load_from_memory_with_format(frame.png(), image::ImageFormat::Png).map_err(|err| err.to_string())?.to_rgba8();
            return Ok(ColorImage::from_rgba_unmultiplied([image.width() as usize, image.height() as usize], image.as_raw()));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Keep laminate, exposed copper, solder mask and legend distinct in the material model.
fn material_mesh(material: Material, rgba: [u8; 4], mesh: Mesh) -> Result<ProductMesh, String> {
    let (name, metallic, roughness) = match material {
        Material::Substrate => ("Board substrate", 0.0, 0.72),
        Material::Copper => ("Copper", 1.0, 0.28),
        Material::Mask => ("Solder mask", 0.0, 0.57),
        Material::MaskOverCopper => ("Solder mask over copper", 0.0, 0.57),
        Material::Component => ("Components", 0.0, 0.48),
        Material::Enclosure => ("STEP reference", 0.0, 0.56),
        Material::Silkscreen => ("Silkscreen", 0.0, 0.85),
    };
    let [r, g, b, _] = rgba;
    let [x, y, z] = [r, g, b].map(srgb8_to_linear);
    let surface = OpaqueSurface::new(Vec3::new(x, y, z), metallic, roughness, 1.48).map_err(|e| e.to_string())?;
    Ok(ProductMesh {
        name: if rgba == material.rgba() { name.into() } else { format!("{name} #{r:02X}{g:02X}{b:02X}") },
        mesh: Arc::new(mesh),
        color: [r, g, b],
        opacity: 1.0,
        surface: Some(surface),
        transmission: None,
        faces: Vec::new(),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::ViewId;

    #[test]
    fn ray_tracing_keeps_native_resolution_up_to_a_4k_image() {
        let camera = Camera::default();
        for (pane, expected) in
            [([1728.0, 1152.0], [1728, 1152]), ([3840.0, 2160.0], [3840, 2160]), ([2160.0, 3840.0], [2160, 3840]), ([7680.0, 4320.0], [3840, 2160])]
        {
            assert_eq!(Pose::for_viewport(camera, pane.into()).size, expected);
        }
    }

    #[test]
    fn software_adapters_do_not_enable_ray_tracing() {
        assert!(!hardware(wgpu::DeviceType::Cpu));
        assert!(!hardware(wgpu::DeviceType::Other));
        assert!(hardware(wgpu::DeviceType::DiscreteGpu));
        assert!(!Worker::default().available());
    }

    #[test]
    fn cached_scene_requires_the_same_project_snapshot() {
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &serde_json::json!({"create_board": true})).unwrap();
        let project = session.snapshot().unwrap();
        let copy = Arc::new((*project).clone());
        let request = Request {
            view: ViewId(0),
            target: project.board_target().unwrap(),
            scene: 0,
            revision: session.revision(),
            net_inspected: false,
            fill_generation: None,
            library_generation: 0,
            color_generation: 0,
            visible_layers: u128::MAX,
            visibility: pcbcraft_chrome::render_workspace::Visibility::ALL,
        };
        let entry = CachedScene { request, project: Arc::downgrade(&project), scene: ProductScene { bounds: Aabb3::EMPTY, meshes: Vec::new() } };
        assert!(entry.matches(request, &Arc::clone(&project)));
        assert!(!entry.matches(request, &copy));
        assert!(!entry.matches(Request { scene: 1, ..request }, &project));
        assert!(!entry.matches(Request { revision: request.revision + 1, ..request }, &project));
    }

    #[test]
    fn step_enclosure_is_independent_of_component_visibility_and_cancellable() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/dual-led.pc");
        let project = pcbcraft_storage::preview(&path).unwrap();
        let board = project.boards().next().unwrap();
        let request = Request {
            view: ViewId(0),
            target: board.target,
            scene: 1,
            net_inspected: false,
            revision: 0,
            fill_generation: None,
            library_generation: 0,
            color_generation: 0,
            visible_layers: u128::MAX,
            visibility: pcbcraft_chrome::render_workspace::Visibility { components: false, ..pcbcraft_chrome::render_workspace::Visibility::ALL },
        };
        let body = pcbcraft_geometry::Body::cuboid("Reference", [0; 3], [100_000_000, 60_000_000, 20_000_000]).unwrap();
        let bytes = pcbcraft_geometry::write_step("Reference", &[body]).unwrap();
        let reference = pcbcraft_board_solid::enclosure::preview(&bytes, Default::default()).unwrap();
        let cancel = CancelToken::default();
        let traced = build_scene_with_reference(&project, request, None, &Colors::default(), None, Some(&reference), &cancel).unwrap();
        let rendered = traced.meshes.iter().find(|mesh| mesh.name == "STEP reference").unwrap();
        assert_eq!(rendered.mesh.triangles.len(), reference.meshes[0].triangles.len());
        let (stock, _) = pcbcraft_board_solid::display_board(board, super::super::copper::CHORD_NM).unwrap();
        let mut emitted = 0;
        let result = scene::visit_enclosure(
            &stock,
            &reference,
            || cancel.check().is_err(),
            |_, _| {
                emitted += 1;
                cancel.cancel();
            },
        );
        assert!(result.is_none());
        assert!((1..=1024).contains(&emitted));
    }

    #[test]
    fn preview_and_trace_use_independent_layout_colors_on_both_faces() {
        use pcbcraft_engine::board::setup::{LayerPurpose, Side};
        use solidcraft_viewport_gpu::view::PaletteIndex;

        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/dual-led.pc");
        let project = Arc::new(pcbcraft_storage::preview(&path).unwrap());
        let board = project.boards().next().unwrap();
        let catalog = scene::layers(board);
        let swatches: Vec<_> = catalog
            .iter()
            .map(|layer| {
                let rgb = match (layer.purpose, layer.side) {
                    (LayerPurpose::Mask, Some(Side::Front)) => [0, 0, 0],
                    (LayerPurpose::Mask, Some(Side::Back)) => [40, 70, 90],
                    (LayerPurpose::Copper, Some(Side::Front)) => [255, 40, 50],
                    (LayerPurpose::Copper, Some(Side::Back)) => [45, 50, 255],
                    _ => [210, 210, 200],
                };
                (layer.id, layer.name.as_str(), egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]))
            })
            .collect();
        let request = Request {
            view: ViewId(0),
            target: board.target,
            revision: 0,
            net_inspected: false,
            fill_generation: None,
            library_generation: 0,
            color_generation: 0,
            visible_layers: u128::MAX,
            visibility: pcbcraft_chrome::render_workspace::Visibility::ALL,
            scene: 0,
        };
        let copper = Colors::from_layout(&catalog, &swatches, false);
        let layout = Colors::from_layout(&catalog, &swatches, true);
        let mut preview = super::super::gpu::PreviewCache::new(&project, board, 0).unwrap();
        let (_, metallic) = preview.scene(board, request, None, &copper).unwrap();
        let (_, by_layer) = preview.scene(board, request, None, &layout).unwrap();
        assert_eq!(metallic.tris, by_layer.tris);
        for (index, (&id, &rgba)) in layout.0.iter().enumerate() {
            let slot = PaletteIndex((Material::ALL.len() + index) as u32);
            assert_eq!(by_layer.palette.get(slot), Some(rgba));
            assert_eq!(metallic.palette.get(slot), copper.0.get(&id).copied());
        }
        let traced = build_scene(&project, request, None, &layout, None, &CancelToken::default()).unwrap();
        for (rgb, outward) in [([0, 0, 0], 1.), ([40, 70, 90], -1.), ([255, 40, 50], 1.), ([45, 50, 255], -1.)] {
            let mesh = traced.meshes.iter().find(|mesh| mesh.color == rgb).unwrap();
            assert!(mesh.mesh.normals.iter().all(|normal| normal.z * outward > 0.9), "wrong face for {rgb:?}");
        }
        let tracks = Request { visibility: pcbcraft_chrome::render_workspace::Visibility { vias: false, ..request.visibility }, ..request };
        let tracks = build_scene(&project, tracks, None, &layout, None, &CancelToken::default()).unwrap();
        let tint = tracks.meshes.iter().filter(|mesh| mesh.name.starts_with("Solder mask over copper"));
        assert!(tint.clone().any(|mesh| mesh.mesh.normals.iter().any(|normal| normal.z > 0.9)));
        assert!(tint.clone().any(|mesh| mesh.mesh.normals.iter().any(|normal| normal.z < -0.9)));
        let default_trace = build_scene(&project, request, None, &copper, None, &CancelToken::default()).unwrap();
        assert_eq!(default_trace.meshes.iter().filter(|mesh| mesh.name.starts_with("Copper")).count(), 1);
    }

    /// The cached preview and ray scene take the tint from the current outer fill only.
    #[test]
    fn solder_mask_tint_follows_completed_pours_and_outer_layer_visibility() {
        use pcbcraft_engine::board::setup::{LayerPurpose, Side};

        let mut harness = crate::tests::fill_harness();
        harness.run();
        let project = harness.state().session.snapshot().unwrap();
        let board = project.boards().next().unwrap();
        let (generation, fill) = board.completed_zone_fill().unwrap();
        let mut request = Request {
            view: ViewId(0),
            target: board.target,
            revision: 0,
            net_inspected: false,
            fill_generation: Some(generation),
            scene: 0,
            library_generation: 0,
            color_generation: 0,
            visible_layers: u128::MAX,
            visibility: pcbcraft_chrome::render_workspace::Visibility {
                tracks: false,
                vias: false,
                ..pcbcraft_chrome::render_workspace::Visibility::ALL
            },
        };
        let outer = scene::layers(board).iter().position(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Front)).unwrap();
        let colors = Colors::default();
        let mut preview = super::super::gpu::PreviewCache::new(&project, board, request.revision).unwrap();
        let tint_name = "Solder mask over copper";
        let check = |request, fill, expected| {
            let traced = build_scene(&project, request, fill, &colors, None, &CancelToken::default()).unwrap();
            let tint = traced.meshes.iter().find(|mesh| mesh.name == tint_name);
            assert_eq!(tint.is_some(), expected);
            if let Some(tint) = tint {
                assert!(tint.mesh.normals.iter().all(|normal| normal.z > 0.9));
            }
        };
        check(request, Some(&fill), true);
        let (_, with_fill) = preview.scene(board, request, Some(&fill), &colors).unwrap();

        request.visible_layers &= !scene::layer_bit(outer);
        check(request, Some(&fill), false);
        request.visible_layers |= scene::layer_bit(outer);
        request.fill_generation = None;
        check(request, None, false);
        let (_, without_fill) = preview.scene(board, request, None, &colors).unwrap();
        assert!(with_fill.tris.len() > without_fill.tris.len());
        request.fill_generation = Some(generation + 1);
        let (_, repoured) = preview.scene(board, request, Some(&fill), &colors).unwrap();
        assert_eq!(with_fill.tris, repoured.tris);
    }

    /// Measure finished-mask geometry on a real dense board when supplied by the operator.
    #[test]
    #[ignore = "requires PCBCRAFT_MASK_FIXTURE pointing to a dense PCBcraft board archive"]
    fn dense_board_mask_coverage() {
        let path = std::path::PathBuf::from(std::env::var_os("PCBCRAFT_MASK_FIXTURE").unwrap());
        let project = pcbcraft_storage::preview(&path).unwrap();
        let board = project.boards().next().unwrap();
        let fill = pcbcraft_engine::board::fill::compute(board).unwrap();
        assert!(!fill.zones.is_empty());
        let request = Request {
            view: ViewId(0),
            target: board.target,
            revision: 0,
            net_inspected: false,
            fill_generation: Some(1),
            scene: 0,
            library_generation: 0,
            color_generation: 0,
            visible_layers: u128::MAX,
            visibility: pcbcraft_chrome::render_workspace::Visibility::ALL,
        };
        let start = std::time::Instant::now();
        let colors = Colors::default();
        let mut preview = super::super::gpu::PreviewCache::new(&project, board, request.revision).unwrap();
        let (_, scene) = preview.scene(board, request, Some(&fill), &colors).unwrap();
        println!(
            "Finished raster geometry with {} zones: {:.3}s ({} vertex bytes)",
            fill.zones.len(),
            start.elapsed().as_secs_f64(),
            scene.tris.len()
        );
    }

    /// Exercise the real SolidCraft path tracer on a routed board, including an eight-degree view.
    #[test]
    #[ignore = "requires hardware Vulkan or Metal"]
    fn ray_traces_board_copper_and_substrate() {
        use solidcraft_viewport_gpu::select::{Policy, pick_path};
        let (adapter, report) = pick_path(Policy::Hardware, supports).unwrap();
        println!("Hardware ray tracing: {report:?}");
        let host = solidcraft_gpu::path::host_on_adapter(&adapter).unwrap();
        let path = std::env::var_os("PCBCRAFT_RAYTRACE_FIXTURE")
            .map_or_else(|| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/dual-led.pc"), std::path::PathBuf::from);
        println!("Board fixture: {}", path.display());
        let project = pcbcraft_storage::preview(&path).unwrap();
        let board = project.boards().next().unwrap();
        let copper_layers = (1_u128 << super::super::copper::layers(board).len()) - 1;
        let request = Request {
            view: ViewId(0),
            target: board.target,
            revision: 0,
            net_inspected: false,
            fill_generation: None,
            library_generation: 0,
            color_generation: 0,
            visible_layers: copper_layers,
            scene: 0,
            visibility: pcbcraft_chrome::render_workspace::Visibility::ALL,
        };
        let started = std::time::Instant::now();
        let scene = build_scene(&project, request, None, &Colors::default(), None, &CancelToken::default()).unwrap();
        println!("Board scene build: {:?}", started.elapsed());
        let mut camera = Camera::default();
        camera.fit_aspect(&solidcraft_viewport::vec::Bounds { min: scene.bounds.min, max: scene.bounds.max }, 1.5);
        let pose = Pose::for_viewport(camera, egui::vec2(1728.0, 1152.0));
        let overview = pose;
        camera.yaw = 4_f64.to_radians();
        camera.pitch = 8_f64.to_radians();
        camera.zoom_at(0.75, None);
        let grazing = Pose { camera, ..overview };
        let camera = Camera { distance: scene.bounds.diagonal() * 0.035, ..Camera::default() };
        let close_up = Pose { camera, ..overview };
        let studio = studio_environment().unwrap();
        let capture = std::env::var_os("PCBCRAFT_RAYTRACE_CAPTURE_DIR").is_some();
        let mut serial = 0;
        for (view, pose) in [("overview", overview), ("grazing", grazing), ("close-up", close_up)] {
            if view == "close-up" && !capture {
                continue;
            }
            let started = std::time::Instant::now();
            serial += 1;
            let frame = Frame { scene: scene.clone(), pose, environment: Some(studio.clone()) };
            let image = render(&host, serial, 0, frame, CancelToken::default(), |_| {}).unwrap();
            println!("{view}: {:?}", started.elapsed());
            assert_eq!(image.size, [1728, 1152]);
            if view != "close-up" {
                assert!(image.pixels.iter().any(|pixel| pixel.a() == 0));
                assert_has_copper_and_substrate(&image);
            }
            save_capture(&format!("{view}-studio.png"), &image);
        }

        let finished =
            build_scene(&project, Request { visible_layers: u128::MAX, ..request }, None, &Colors::default(), None, &CancelToken::default()).unwrap();
        for name in ["Solder mask", "Silkscreen"] {
            let mesh = &finished.meshes.iter().find(|mesh| mesh.name == name).unwrap().mesh;
            assert!(mesh.normals.iter().any(|normal| normal.z > 0.9));
            if name == "Solder mask" {
                assert!(mesh.normals.iter().any(|normal| normal.z < -0.9));
            }
        }
        let started = std::time::Instant::now();
        let frame = Frame { scene: finished.clone(), pose: overview, environment: Some(studio.clone()) };
        let image = render(&host, serial + 1, 0, frame, CancelToken::default(), |_| {}).unwrap();
        println!("finished board: {:?}", started.elapsed());
        assert!(image.pixels.iter().filter(|pixel| (1..=254).contains(&pixel.a())).count() > 200);
        save_capture("finished-board.png", &image);
        if capture {
            let started = std::time::Instant::now();
            let camera =
                Camera { yaw: -8_f64.to_radians(), pitch: 70_f64.to_radians(), distance: overview.camera.distance * 0.68, ..overview.camera };
            let pose = Pose::for_viewport(camera, egui::vec2(3840.0, 2160.0));
            let frame = Frame { scene: finished, pose, environment: Some(studio.clone()) };
            let image = render(&host, serial + 2, 0, frame, CancelToken::default(), |_| {}).unwrap();
            println!("4K finished board: {:?}", started.elapsed());
            assert_eq!(image.size, [3840, 2160]);
            save_capture("finished-board-4k.png", &image);
        }
        if capture {
            let visibility = pcbcraft_chrome::render_workspace::Visibility { substrate: false, ..request.visibility };
            let scene = build_scene(&project, Request { visibility, ..request }, None, &Colors::default(), None, &CancelToken::default()).unwrap();
            let copper = &scene.meshes[0].mesh;
            let rim = copper.normals.iter().enumerate().find(|(_, normal)| normal.z.abs() < 0.01).unwrap().0;
            let target = Vec3::new(copper.positions[rim].x, copper.positions[rim].y, 0.0);
            let camera = Camera { target, distance: 4.0, ..Camera::default() };
            let pose = Pose { camera, ..overview };
            let frame = Frame { scene, pose, environment: Some(studio) };
            let image = render(&host, serial + 3, 0, frame, CancelToken::default(), |_| {}).unwrap();
            save_capture("plated-hole.png", &image);
        }

        let copper_z = |index: usize| {
            scene.meshes[index]
                .mesh
                .positions
                .iter()
                .map(|point| point.z)
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(bottom, top), z| (bottom.min(z), top.max(z)))
        };
        let (base_bottom, base_top) = copper_z(0_usize);
        let (copper_bottom, copper_top) = copper_z(1_usize);
        assert!(((copper_top - base_top) - super::super::copper::RAYTRACE_OFFSET_MM).abs() < 1e-9);
        assert!(((base_bottom - copper_bottom) - super::super::copper::RAYTRACE_OFFSET_MM).abs() < 1e-9);
    }

    fn save_capture(name: &str, image: &ColorImage) {
        if let Some(directory) = std::env::var_os("PCBCRAFT_RAYTRACE_CAPTURE_DIR") {
            let path = std::path::PathBuf::from(directory).join(name);
            let bytes: Vec<_> = image.pixels.iter().flat_map(|pixel| pixel.to_srgba_unmultiplied()).collect();
            image::save_buffer(path, &bytes, image.size[0] as u32, image.size[1] as u32, image::ColorType::Rgba8).unwrap();
        }
    }

    fn assert_has_copper_and_substrate(image: &ColorImage) {
        assert!(image.pixels.iter().filter(|pixel| pixel.r() > pixel.g().saturating_add(8) && pixel.g() > pixel.b().saturating_add(12)).count() > 40);
        assert!(image.pixels.iter().any(|pixel| pixel.r() > pixel.g().saturating_add(6)));
        let dark = image.pixels.iter().filter(|pixel| pixel.a() > 0 && pixel.r() < 4 && pixel.g() < 4 && pixel.b() < 4).count();
        assert!(dark < image.pixels.len() / 100, "unexpected black emitter covering the view: {dark} pixels");
    }
}
