//! Bridge the disposable board mesh to SolidCraft's GPU renderer.
use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::{Arc, Mutex, Weak},
};

use super::scene::{self, Colors, Material, Selection};
use eframe::egui_wgpu::{self, RenderState, wgpu};
use egui::{Rect, Ui};
use pcbcraft_board_solid::{Thickness, display_board};
use pcbcraft_chrome::render_workspace::Visibility;
use pcbcraft_engine::{
    Project,
    board::{
        setup::{LayerPurpose, Side},
        view::{BoardTarget, BoardView},
    },
};
use pcbcraft_geometry::substrate::BoardMesh;
use solidcore_record::Vec3;
use solidcraft_viewport::{Camera, vec::Bounds};
use solidcraft_viewport_gpu::view::{Frame, GpuScene, GpuTarget, Palette, PaletteIndex, Renderer, SceneSlot};

pub(super) type Pipeline = Arc<Mutex<Renderer>>;

/// Build a renderer with its own offscreen depth buffer. Each pane has a separate picture and
/// camera, because the shared callback resource supports only one prepared frame per render pass.
pub(super) fn pipeline(rs: &RenderState) -> Pipeline {
    let window = GpuTarget { format: rs.target_format, depth: None, samples: 1, tess: false, oit: false, edges: false };
    let scene = GpuTarget { depth: Some(wgpu::TextureFormat::Depth24Plus), ..window };
    Arc::new(Mutex::new(Renderer::with_window_target(&rs.device, scene, window, None)))
}

/// Pack the shared board surface triangles into SolidCraft's shaded viewport buffers.
fn scene(
    mesh: &BoardMesh,
    board: BoardView<'_>,
    thickness_nm: i64,
    selection: Selection<'_>,
    slots: &BTreeMap<uuid::Uuid, PaletteIndex>,
) -> Result<(Bounds, GpuScene), String> {
    let mut gpu = GpuScene::default();
    let bounds = scene::visit(mesh, board, thickness_nm, super::copper::RASTER_OFFSET_MM, selection, |material, layer, points, normals| {
        let color = layer.and_then(|id| slots.get(&id)).map_or(PaletteIndex(material as u32), |index| {
            PaletteIndex(index.0 + if material == Material::MaskOverCopper { slots.len() as u32 } else { 0 })
        });
        for (p, normal) in points.into_iter().zip(normals) {
            gpu.tri(vector(p), vector(normal), color);
        }
    })?;
    Ok((bounds, gpu))
}

/// Retain one immutable board snapshot. Copper and substrate share a pass, and each exterior
/// face and artwork purpose has its own slot so toggling it can reuse the other surfaces.
pub(super) struct PreviewCache {
    project: Weak<Project>,
    target: BoardTarget,
    revision: u64,
    pub(super) thickness: Thickness,
    stock: BoardMesh,
    base: Option<(u128, Visibility, Bounds, GpuScene)>,
    artwork: [Option<(ArtworkKey, Vec<u8>)>; 4],
    pours: Option<PackedPours>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ArtworkKey {
    layers: u128,
    tracks: bool,
    vias: bool,
    fill_generation: Option<u64>,
}

struct PackedPours {
    generation: u64,
    layers: BTreeMap<u128, Vec<u8>>,
}

impl PreviewCache {
    /// Resolve the substrate once for this snapshot, including its drill openings.
    pub(super) fn new(project: &Arc<Project>, board: BoardView<'_>, revision: u64) -> Result<Self, String> {
        let (stock, thickness) = display_board(board, super::copper::CHORD_NM).map_err(|error| error.to_string())?;
        Ok(Self {
            project: Arc::downgrade(project),
            target: board.target,
            revision,
            thickness,
            stock,
            base: None,
            artwork: Default::default(),
            pours: None,
        })
    }

    /// Reject cache entries after edits, project replacement, or a different board target.
    pub(super) fn matches(&self, project: &Arc<Project>, request: super::native::Request) -> bool {
        self.project.as_ptr() == Arc::as_ptr(project) && self.target == request.target && self.revision == request.revision
    }

    /// Reuse packed triangles for unchanged passes. Every pass writes the same palette in the
    /// same order, which lets the renderer upload a single scene with shared depth.
    pub(super) fn scene(
        &mut self,
        board: BoardView<'_>,
        request: super::native::Request,
        fill: Option<&pcbcraft_engine::board::fill::Fill>,
        colors: &Colors,
    ) -> Result<(Bounds, GpuScene), String> {
        let visible = request.visible_layers;
        let visibility = Visibility { pours: false, ..request.visibility };
        let mut copper = 0;
        let mut artwork = [0; 4];
        let mut exterior = [(0, None); 2];
        for (index, layer) in super::scene::layers(board).iter().enumerate() {
            let bit = visible & super::scene::layer_bit(index);
            match (layer.purpose, layer.side) {
                (LayerPurpose::Copper, side) => {
                    copper |= bit;
                    match side {
                        Some(Side::Front) if bit != 0 => exterior[0] = (bit, Some(layer.id)),
                        Some(Side::Back) if bit != 0 => exterior[1] = (bit, Some(layer.id)),
                        _ => {}
                    }
                }
                (LayerPurpose::Mask, Some(Side::Front)) => artwork[0] |= bit,
                (LayerPurpose::Mask, Some(Side::Back)) => artwork[1] |= bit,
                (LayerPurpose::Silkscreen, Some(Side::Front)) => artwork[2] |= bit,
                (LayerPurpose::Silkscreen, Some(Side::Back)) => artwork[3] |= bit,
                _ => {}
            }
        }
        let slots = colors.0.keys().enumerate().map(|(index, &id)| (id, PaletteIndex((Material::ALL.len() + index) as u32))).collect();
        let thickness = self.thickness.nm();
        if self.base.as_ref().is_none_or(|(layers, filters, _, _)| (*layers, *filters) != (copper, visibility)) {
            let (bounds, gpu) =
                scene(&self.stock, board, thickness, Selection { layers: copper, visibility, fill: None, artwork_only: false }, &slots)?;
            self.base = Some((copper, visibility, bounds, gpu));
        }
        let (_, _, bounds, base) = self.base.as_ref().ok_or("Board geometry is unavailable.")?;
        let mut merged = base.clone();
        let no_copper = Visibility { substrate: false, tracks: false, pours: false, smd: false, through_hole: false, vias: false, plating: false };
        for (index, (slot, bits)) in self.artwork.iter_mut().zip(artwork).enumerate() {
            if bits == 0 {
                continue;
            }
            let (face_copper, layer) = exterior.get(index).copied().unwrap_or_default();
            let face_fill = fill.filter(|fill| fill.zones.iter().any(|zone| Some(zone.layer) == layer));
            let key = ArtworkKey {
                layers: bits | face_copper,
                tracks: face_copper != 0 && visibility.tracks,
                vias: face_copper != 0 && visibility.vias,
                fill_generation: face_fill.and(request.fill_generation),
            };
            if slot.as_ref().is_none_or(|(cached, _)| *cached != key) {
                let selection = Selection {
                    layers: key.layers,
                    visibility: Visibility { tracks: key.tracks, vias: key.vias, ..no_copper },
                    fill: face_fill,
                    artwork_only: true,
                };
                let (_, gpu) = scene(&self.stock, board, thickness, selection, &slots)?;
                *slot = Some((key, gpu.tris));
            }
            if let Some((_, tris)) = slot {
                merged.tris.extend_from_slice(tris);
            }
        }
        if let (Some(generation), Some(fill)) = (request.fill_generation, fill) {
            if self.pours.as_ref().is_none_or(|cached| cached.generation != generation) {
                self.pours = Some(PackedPours { generation, layers: BTreeMap::new() });
            }
            if let Some(cached) = &mut self.pours {
                for (index, layer) in super::copper::layers(board).iter().enumerate() {
                    let bit = super::scene::layer_bit(index);
                    if copper & bit == 0 || !fill.zones.iter().any(|zone| zone.layer == layer.id) {
                        continue;
                    }
                    let tris = match cached.layers.entry(bit) {
                        Entry::Occupied(entry) => entry.into_mut(),
                        Entry::Vacant(entry) => {
                            let selection = Selection { layers: bit, visibility: no_copper, fill: Some(fill), artwork_only: false };
                            let (_, gpu) = scene(&self.stock, board, thickness, selection, &slots)?;
                            entry.insert(gpu.tris)
                        }
                    };
                    merged.tris.extend_from_slice(tris);
                }
            }
        }
        merged.palette = Arc::new(Palette::with_stable(
            Material::ALL
                .map(Material::rgba)
                .into_iter()
                .chain(colors.0.values().copied())
                .chain(colors.0.values().copied().map(scene::mask_copper_tint))
                .collect(),
        ));
        Ok((*bounds, merged))
    }
}

/// Convert the shared camera/geometry vector to the GPU's vertex layout.
fn vector(v: Vec3) -> [f32; 3] {
    [v.x as f32, v.y as f32, v.z as f32]
}

/// Pass a pane's camera and the current mesh to the shared offscreen renderer.
pub(super) fn paint(ui: &Ui, rect: Rect, camera: &Camera, bounds: &Bounds, key: u64, slot: &SceneSlot, pipeline: &Pipeline) {
    let projection = camera.view_proj_bounds(f64::from(rect.width() / rect.height()), bounds);
    let eye = vector(camera.eye());
    let empty = Arc::new(Mutex::new(None));
    let frame = Frame {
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
        size_px: (rect.size() * ui.ctx().pixels_per_point()).into(),
        // No section planes: the board preview never cuts the substrate.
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
        ssaa: 2.0,
        hover_tint: [0.0; 3],
        selection_tint: [0.0; 3],
        hatch: Default::default(),
        sky: [0.0; 4],
        moving: None,
        motions: Default::default(),
        ground: None,
    };
    ui.painter().add(egui_wgpu::Callback::new_paint_callback(rect, Callback { pipeline: pipeline.clone(), frame }));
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
