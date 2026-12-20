//! Bridge the disposable board mesh to SolidCraft's GPU renderer.
use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::{Arc, Weak},
};

use super::scene::{self, Colors, Material, Selection};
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
    pub(super) stock: BoardMesh,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) openings: Arc<super::pick::Openings>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) meshes: Option<super::components::MeshCache>,
    #[cfg(not(target_arch = "wasm32"))]
    bodies: Option<(u64, Arc<super::components::Bodies>)>,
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
            #[cfg(not(target_arch = "wasm32"))]
            openings: Arc::new(super::pick::Openings::new(board)),
            #[cfg(not(target_arch = "wasm32"))]
            meshes: super::components::MeshCache::open(),
            #[cfg(not(target_arch = "wasm32"))]
            bodies: None,
            base: None,
            artwork: Default::default(),
            pours: None,
        })
    }

    /// The substrate's box in board/1 millimetres before centring. Its centre is the origin of
    /// the scene frame, and its top and bottom are the board's front and back faces.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn stock_bounds(&self) -> Bounds {
        let mut bounds = Bounds::EMPTY;
        for &[x, y, z] in &self.stock.positions_nm {
            bounds.add(Vec3::new(x as f64, y as f64, z as f64) * 1e-6);
        }
        bounds
    }

    /// Reject cache entries after edits, project replacement, or a different board target.
    pub(super) fn matches(&self, project: &Arc<Project>, request: super::native::Request) -> bool {
        self.project.as_ptr() == Arc::as_ptr(project) && self.target == request.target && self.revision == request.revision
    }

    /// Reuse STEP geometry when only board colors, fills or visibility change.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn components(
        &mut self,
        project: &Project,
        catalog: &pcbcraft_engine::library::sources::Catalog,
        previous: Option<&super::components::Bodies>,
        progress: impl FnMut(&super::components::Bodies),
    ) -> Arc<super::components::Bodies> {
        if let Some((generation, bodies)) = &self.bodies
            && *generation == catalog.generation()
        {
            return Arc::clone(bodies);
        }
        let bodies = Arc::new(super::components::Bodies::build(
            project,
            Some(catalog),
            &self.stock,
            self.thickness.nm(),
            previous,
            self.meshes.as_ref(),
            progress,
        ));
        if bodies.skipped > 0 {
            crate::diagnostics::skipped_models(self.revision, bodies.skipped);
        }
        self.bodies = Some((catalog.generation(), Arc::clone(&bodies)));
        bodies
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
        let visibility = Visibility { pours: false, components: false, ..request.visibility };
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
        let no_copper = Visibility {
            substrate: false,
            tracks: false,
            pours: false,
            smd: false,
            through_hole: false,
            vias: false,
            plating: false,
            components: false,
        };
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
        merged.palette = palette(colors);
        Ok((*bounds, merged))
    }
}

/// Convert the shared camera/geometry vector to the GPU's vertex layout.
pub(super) fn vector(v: Vec3) -> [f32; 3] {
    [v.x as f32, v.y as f32, v.z as f32]
}

pub(super) fn palette(colors: &Colors) -> Arc<Palette> {
    Arc::new(Palette::with_stable(
        Material::ALL
            .map(Material::rgba)
            .into_iter()
            .chain(colors.0.values().copied())
            .chain(colors.0.values().copied().map(scene::mask_copper_tint))
            .collect(),
    ))
}
