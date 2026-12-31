//! The board surfaces shared by raster and ray-traced rendering.

use super::inspection::{Inspection, Tag};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

use pcbcraft_board_solid::board1_xy;
#[cfg(not(target_arch = "wasm32"))]
use pcbcraft_board_solid::enclosure::Preview;
use pcbcraft_chrome::render_workspace::Visibility;
use pcbcraft_engine::board::{
    fill::Fill,
    setup::{Layer, LayerPurpose, Side},
    view::BoardView,
};
use pcbcraft_geometry::substrate::BoardMesh;
use solidcore_record::Vec3;
use solidcraft_viewport::vec::{Bounds, Vec3Ops};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Material {
    Substrate,
    Copper,
    Mask,
    MaskOverCopper,
    Silkscreen,
    Component,
    Enclosure,
}

/// Copper is listed in stack order, followed by the board's authored exterior artwork layers.
pub(super) fn layers(board: BoardView<'_>) -> Vec<Layer> {
    super::copper::layers(board)
        .into_iter()
        .cloned()
        .chain(board.layers().into_iter().filter(|layer| matches!(layer.purpose, LayerPurpose::Mask | LayerPurpose::Silkscreen)))
        .collect()
}

/// Board setup supports at most 128 layer records, including non-renderable layers.
pub(super) fn layer_bit(index: usize) -> u128 {
    1_u128.checked_shl(index as u32).unwrap_or_default()
}

impl Material {
    pub(super) const ALL: [Self; 7] =
        [Self::Substrate, Self::Copper, Self::Mask, Self::MaskOverCopper, Self::Silkscreen, Self::Component, Self::Enclosure];
    /// Preview colors in sRGB, shared with the material's base color in the ray tracer.
    pub(super) fn rgba(self) -> [u8; 4] {
        match self {
            Self::Substrate => [152, 117, 75, 255],
            Self::Mask => pcbcraft_chrome::board::SOLDER_MASK_GREEN.to_array(),
            Self::MaskOverCopper => mask_copper_tint(Self::Mask.rgba()),
            Self::Component => [93, 101, 115, 255],
            Self::Enclosure => [110, 146, 187, 255],
            Self::Silkscreen => [234, 235, 224, 255],
            Self::Copper => [226, 159, 78, 255],
        }
    }
}

/// Every renderable layer retains a palette slot across changes to swatches or visibility.
#[derive(Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Colors(pub(super) BTreeMap<Uuid, [u8; 4]>, pub(super) Inspection);

impl Colors {
    /// Build the preview palette from the layer catalog and optional layout copper swatches.
    pub(super) fn from_layout(layers: &[Layer], swatches: &[(Uuid, &str, egui::Color32)], use_layout_copper: bool) -> Self {
        Self(
            layers
                .iter()
                .zip(swatches)
                .map(|(layer, &(id, _, color))| {
                    let rgba = if layer.purpose == LayerPurpose::Copper && !use_layout_copper {
                        Material::Copper.rgba()
                    } else {
                        [color.r(), color.g(), color.b(), 255]
                    };
                    (id, rgba)
                })
                .collect(),
            Inspection::default(),
        )
    }

    pub(super) fn rgba(&self, material: Material, layer: Option<Uuid>) -> [u8; 4] {
        layer
            .and_then(|layer| self.0.get(&layer).copied())
            .map_or_else(|| material.rgba(), |rgba| if material == Material::MaskOverCopper { mask_copper_tint(rgba) } else { rgba })
    }
}

/// Approximate the color shift from copper beneath a pigmented mask, retaining the chosen hue.
pub(super) fn mask_copper_tint([r, g, b, a]: [u8; 4]) -> [u8; 4] {
    let mix = |mask, copper| ((u16::from(mask) * 84 + copper * 16 + 50) / 100) as u8;
    [mix(r, 172_u16), mix(g, 143), mix(b, 63), a]
}

#[derive(Clone, Copy)]
pub(super) struct Selection<'a> {
    pub(super) layers: u128,
    pub(super) visibility: Visibility,
    pub(super) fill: Option<&'a Fill>,
    pub(super) artwork_only: bool,
}

/// Display detail shared by the substrate and authored surface tessellation.
#[derive(Clone, Copy)]
pub(super) struct Detail {
    pub(super) chord_nm: i64,
    pub(super) footprint_references: bool,
    pub(super) board_silkscreen: bool,
}

impl Detail {
    pub(super) const STANDARD: Self = Self { chord_nm: super::copper::CHORD_NM, footprint_references: true, board_silkscreen: true };
}

/// Visit the full board or selected copper layers in millimeters relative to the board center.
/// Downstream renderers see the same clipping, outward normals and board camera frame.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn visit(
    mesh: &BoardMesh,
    board: BoardView<'_>,
    thickness_nm: i64,
    copper_offset_mm: f64,
    selection: Selection<'_>,
    emit: impl FnMut(Material, Option<Uuid>, [Vec3; 3], [Vec3; 3]),
) -> Result<Bounds, String> {
    visit_with_detail(mesh, board, thickness_nm, copper_offset_mm, Detail::STANDARD, selection, emit)
}

/// Visit board surfaces at a caller's display tolerance. The substrate mesh must have been
/// generated with the same chord tolerance so that plated walls are identified correctly.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn visit_with_detail(
    mesh: &BoardMesh,
    board: BoardView<'_>,
    thickness_nm: i64,
    copper_offset_mm: f64,
    detail: Detail,
    selection: Selection<'_>,
    mut emit: impl FnMut(Material, Option<Uuid>, [Vec3; 3], [Vec3; 3]),
) -> Result<Bounds, String> {
    visit_tagged(mesh, board, thickness_nm, copper_offset_mm, detail, selection, |material, layer, points, normals, _| {
        emit(material, layer, points, normals)
    })
}

/// Visit visible geometry with layer and object identity so cached faces can be recolored.
pub(super) fn visit_tagged(
    mesh: &BoardMesh,
    board: BoardView<'_>,
    thickness_nm: i64,
    copper_offset_mm: f64,
    detail: Detail,
    selection: Selection<'_>,
    mut emit: impl FnMut(Material, Option<Uuid>, [Vec3; 3], [Vec3; 3], Tag),
) -> Result<Bounds, String> {
    let Selection { layers: visible_layers, visibility, fill, artwork_only } = selection;
    let positions: Vec<_> = mesh.positions_nm.iter().map(|&[x, y, z]| Vec3::new(x as f64, y as f64, z as f64) * 1e-6).collect();
    let mut bounds = Bounds::EMPTY;
    for &p in &positions {
        bounds.add(p);
    }
    let center = bounds.center();
    let mut append = |material, layer, points: [Vec3; 3], drill: Option<[i64; 2]>, tag| {
        let [a, b, c] = points.map(|p| p - center);
        if let Some(normal) = (b - a).cross(c - a).normalized() {
            let normals = if let Some([x, y]) = drill {
                let drill = Vec3::new(x as f64 * 1e-6, y as f64 * 1e-6, 0.);
                points.map(|p| Vec3::new(drill.x - p.x, drill.y - p.y, 0.).normalized().unwrap_or(normal))
            } else {
                [normal; 3]
            };
            emit(material, layer, [a, b, c], normals, tag);
        }
    };
    if mesh.triangles.is_empty() {
        return Err("The Board Outline produced no renderable faces.".into());
    }
    if !artwork_only && (visibility.substrate || visibility.plating) {
        let plated = visibility.plating.then(|| PlatedDrills::collect(board, visibility));
        let layers = super::copper::layers(board);
        let face_visible = |side| {
            layers.is_empty() || layers.iter().enumerate().any(|(index, layer)| layer.side == Some(side) && visible_layers & layer_bit(index) != 0)
        };
        let front = face_visible(Side::Front);
        let back = face_visible(Side::Back);
        for &triangle in &mesh.triangles {
            let drill = plated.as_ref().and_then(|plated| plated.barrel_center(triangle.map(|i| mesh.positions_nm[i as usize]), detail.chord_nm));
            if drill.is_some() || visibility.substrate {
                let mut points = triangle.map(|i| positions[i as usize]);
                let material = if drill.is_some() {
                    // The exterior copper is raised for depth separation. Bring the barrel
                    // rim to the same plane so the offset does not open a slit under the land.
                    for (point, index) in points.iter_mut().zip(triangle) {
                        let z = mesh.positions_nm[index as usize][2];
                        if front && z == 0 {
                            point.z += copper_offset_mm;
                        } else if back && z == -thickness_nm {
                            point.z -= copper_offset_mm;
                        }
                    }
                    Material::Copper
                } else {
                    Material::Substrate
                };
                append(material, None, points, drill, drill.map_or(Tag::Substrate, Tag::Plating));
            }
        }
    }
    if !artwork_only && (visibility.tracks || visibility.smd || visibility.through_hole || visibility.vias) {
        super::copper::visit(board, thickness_nm, copper_offset_mm, detail.chord_nm, visible_layers, visibility, |layer, points, tag| {
            append(Material::Copper, layer, points, None, tag)
        })
        .map_err(|err| err.to_string())?;
    }
    if !artwork_only && let Some(fill) = fill {
        super::pours::visit(board, fill, thickness_nm, copper_offset_mm, visible_layers, |layer, net, points| {
            append(Material::Copper, Some(layer), points, None, Tag::Pour(net))
        })?;
    }
    super::surfaces::visit(board, thickness_nm, copper_offset_mm, detail, selection, |material, layer, points| {
        append(material, Some(layer), points, None, Tag::Art)
    })
    .map_err(|err| err.to_string())?;
    Ok(Bounds { min: bounds.min - center, max: bounds.max - center })
}

/// Emit temporary STEP reference triangles relative to the board mesh's center and return the
/// combined board + enclosure bounds in that same board-centered frame.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn visit_enclosure(
    board_mesh: &BoardMesh,
    enclosure: &Preview,
    cancelled: impl Fn() -> bool,
    mut emit: impl FnMut([Vec3; 3], [Vec3; 3]),
) -> Option<Bounds> {
    let mut bounds = Bounds::EMPTY;
    for &point in &board_mesh.positions_nm {
        bounds.add(mm(point));
    }
    let center = bounds.center();
    if !visit_enclosure_centered(enclosure, center, &cancelled, &mut emit) {
        return None;
    }
    bounds.add(mm(enclosure.bounds.min_nm));
    bounds.add(mm(enclosure.bounds.max_nm));
    Some(Bounds { min: bounds.min - center, max: bounds.max - center })
}

/// Emit enclosure triangles shifted by `center`, polling `cancelled` every 1,024 triangles.
#[cfg(not(target_arch = "wasm32"))]
fn visit_enclosure_centered(enclosure: &Preview, center: Vec3, cancelled: &impl Fn() -> bool, mut emit: impl FnMut([Vec3; 3], [Vec3; 3])) -> bool {
    const CANCEL_BATCH: usize = 1024;
    let mut emitted = 0usize;
    for mesh in &enclosure.meshes {
        for indices in &mesh.triangles {
            if emitted.is_multiple_of(CANCEL_BATCH) && cancelled() {
                return false;
            }
            emitted += 1;
            let [a, b, c] = indices.map(|i| mm(mesh.positions_nm[i as usize]) - center);
            if let Some(normal) = (b - a).cross(c - a).normalized() {
                emit([a, b, c], [normal; 3]);
            }
        }
    }
    !cancelled()
}

/// How far a ray in the scene frame travels to the nearest displayed triangle of the reference,
/// from either side. `center` is the substrate's centre, as for the drawn triangles.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn enclosure_distance(enclosure: &Preview, center: Vec3, origin: Vec3, direction: Vec3) -> Option<f64> {
    let mut nearest: Option<f64> = None;
    visit_enclosure_centered(enclosure, center, &|| false, |points, _| {
        if let Some(distance) = super::pick::ray_triangle(origin, direction, points) {
            nearest = Some(nearest.map_or(distance, |nearest| nearest.min(distance)));
        }
    });
    nearest
}

#[cfg(not(target_arch = "wasm32"))]
fn mm([x, y, z]: [i64; 3]) -> Vec3 {
    Vec3::new(x as f64, y as f64, z as f64) * 1e-6
}

struct PlatedDrills {
    holes: BTreeSet<([i64; 2], i64)>,
    max_radius: i64,
}

impl PlatedDrills {
    /// Collect only authored round plated openings, excluding unplated mounting holes.
    fn collect(board: BoardView<'_>, visibility: Visibility) -> Self {
        let vias = board.vias().iter().filter(|_| visibility.vias).map(|via| (board1_xy(via.at), via.drill_nm));
        let pads = board
            .footprints()
            .filter(|_| visibility.through_hole)
            .flat_map(|footprint| footprint.pads.into_iter().filter_map(|pad| Some((board1_xy(pad.center), pad.drill_nm?))));
        let holes: BTreeSet<_> = vias.chain(pads).collect();
        let max_radius = holes.iter().map(|(_, diameter)| (diameter + 1) / 2).max().unwrap_or_default();
        Self { holes, max_radius }
    }

    /// Identify a round plated wall on the existing mesh so its copper finish shares the
    /// substrate's exact render edge. A radial midpoint check rejects unrelated outline chords.
    fn barrel_center(&self, points: [[i64; 3]; 3], chord_nm: i64) -> Option<[i64; 2]> {
        const ROUNDING_NM: i64 = 4;
        let [[x, y, z], b, c] = points;
        if b[2] == z && c[2] == z {
            return None;
        }
        let extent = self.max_radius + ROUNDING_NM;
        self.holes.range(([x - extent, i64::MIN], i64::MIN)..=([x + extent, i64::MAX], i64::MAX)).find_map(|&([cx, cy], diameter)| {
            let radius = diameter as f64 * 0.5;
            let distance = |px: f64, py: f64| (px - cx as f64).hypot(py - cy as f64);
            let on_rim = |[px, py, _]: [i64; 3]| (distance(px as f64, py as f64) - radius).abs() <= ROUNDING_NM as f64;
            let within_chord =
                |[px, py, _]: [i64; 3]| (distance((x + px) as f64 * 0.5, (y + py) as f64 * 0.5) - radius).abs() <= (chord_nm + ROUNDING_NM) as f64;
            (points.into_iter().all(on_rim) && within_chord(b) && within_chord(c)).then_some([cx, cy])
        })
    }
}
