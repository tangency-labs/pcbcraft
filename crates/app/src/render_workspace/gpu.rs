//! Bridge the disposable board mesh to SolidCraft's GPU renderer.
use std::{
    collections::{BTreeMap, btree_map::Entry},
    path::PathBuf,
    sync::{Arc, Weak},
};

use super::{
    components::{self, ModelSource},
    scene::{self, Colors, Material, Selection},
};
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
use solidcraft_viewport::vec::Bounds;
use solidcraft_viewport_gpu::view::{GpuScene, Palette, PaletteIndex};

pub(super) use crate::native_viewport::{Pipeline, paint, pipeline};

/// Pack the shared board surface triangles into SolidCraft's shaded viewport buffers.
fn scene(
    mesh: &BoardMesh,
    board: BoardView<'_>,
    thickness_nm: i64,
    selection: Selection<'_>,
    slots: &BTreeMap<uuid::Uuid, PaletteIndex>,
) -> Result<(Bounds, GpuScene), String> {
    let mut gpu = GpuScene::default();
    let mut vertices: u32 = 0;
    let mut emit_error: Option<String> = None;
    let bounds = scene::visit(mesh, board, thickness_nm, super::copper::RASTER_OFFSET_MM, selection, |material, layer, points, normals| {
        if emit_error.is_some() {
            return;
        }
        let Some(next) = vertices.checked_add(3) else {
            emit_error = Some("The 3D scene exceeds the 32-bit raster vertex limit.".into());
            return;
        };
        vertices = next;
        let color = layer.and_then(|id| slots.get(&id)).map_or(PaletteIndex(material as u32), |index| {
            PaletteIndex(index.0 + if material == Material::MaskOverCopper { slots.len() as u32 } else { 0 })
        });
        for (p, normal) in points.into_iter().zip(normals) {
            gpu.tri(vector(p), vector(normal), color);
        }
    })?;
    if let Some(error) = emit_error {
        return Err(error);
    }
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
    components: Option<PackedComponents>,
}

struct PackedComponents {
    library_generation: u64,
    roots: Vec<PathBuf>,
    max_scene_triangles: usize,
    bounds: Bounds,
    tris: Vec<u8>,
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
            components: None,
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
        project: &Project,
        board: BoardView<'_>,
        request: super::native::Request,
        fill: Option<&pcbcraft_engine::board::fill::Fill>,
        colors: &Colors,
        models: ModelSource<'_>,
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
            let (bounds, gpu) = scene(
                &self.stock,
                board,
                thickness,
                Selection { layers: copper, visibility, fill: None, components: None, artwork_only: false },
                &slots,
            )?;
            self.base = Some((copper, visibility, bounds, gpu));
        }
        let (_, _, bounds, base) = self.base.as_ref().ok_or("Board geometry is unavailable.")?;
        let mut merged = base.clone();
        let mut merged_bounds = *bounds;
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
                    components: None,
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
                            let selection = Selection { layers: bit, visibility: no_copper, fill: Some(fill), components: None, artwork_only: false };
                            let (_, gpu) = scene(&self.stock, board, thickness, selection, &slots)?;
                            entry.insert(gpu.tris)
                        }
                    };
                    merged.tris.extend_from_slice(tris);
                }
            }
        }
        if self.components.as_ref().is_none_or(|cached| {
            cached.library_generation != request.library_generation
                || cached.roots.as_slice() != models.roots
                || cached.max_scene_triangles != models.max_scene_triangles
        }) {
            self.components = None;
            let resolved = components::resolve(project, board, thickness, models, || Ok(()))?;
            let (comp_bounds, tris) = if resolved.is_empty() {
                (Bounds::EMPTY, Vec::new())
            } else {
                let selection = Selection {
                    layers: 0,
                    visibility: no_copper,
                    fill: None,
                    components: Some(components::ComponentPass { instances: &resolved, max_triangles: models.max_scene_triangles }),
                    artwork_only: false,
                };
                let (comp_bounds, gpu) = scene(&self.stock, board, thickness, selection, &slots)?;
                (comp_bounds, gpu.tris)
            };
            self.components = Some(PackedComponents {
                library_generation: request.library_generation,
                roots: models.roots.to_vec(),
                max_scene_triangles: models.max_scene_triangles,
                bounds: comp_bounds,
                tris,
            });
        }
        if let Some(cached) = &self.components
            && !cached.tris.is_empty()
        {
            merged.tris.len().checked_add(cached.tris.len()).ok_or("The 3D scene exceeds the raster buffer size limit.")?;
            merged.tris.extend_from_slice(&cached.tris);
            merged_bounds.add(cached.bounds.min);
            merged_bounds.add(cached.bounds.max);
        }
        merged.palette = Arc::new(Palette::with_stable(
            Material::ALL
                .map(Material::rgba)
                .into_iter()
                .chain(colors.0.values().copied())
                .chain(colors.0.values().copied().map(scene::mask_copper_tint))
                .collect(),
        ));
        Ok((merged_bounds, merged))
    }
}

/// Convert the shared camera/geometry vector to the GPU's vertex layout.
fn vector(v: Vec3) -> [f32; 3] {
    [v.x as f32, v.y as f32, v.z as f32]
}
