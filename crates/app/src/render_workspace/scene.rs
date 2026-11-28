//! The board surfaces shared by raster and ray-traced rendering.

use std::collections::BTreeSet;

use pcbcraft_board_solid::board1_xy;
use pcbcraft_chrome::render_workspace::Visibility;
use pcbcraft_engine::board::{setup::Side, view::BoardView};
use pcbcraft_geometry::substrate::BoardMesh;
use solidcore_record::Vec3;
use solidcraft_viewport::vec::{Bounds, Vec3Ops};

#[derive(Clone, Copy)]
pub(super) enum Material {
    Substrate,
    Copper,
}

impl Material {
    /// Preview colors in sRGB, shared with the material's base color in the ray tracer.
    pub(super) fn rgba(self) -> [u8; 4] {
        match self {
            Self::Substrate => [48, 147, 105, 255],
            Self::Copper => [231, 178, 103, 255],
        }
    }
}

/// Visit the full board or selected copper layers in millimeters relative to the board center.
/// Downstream renderers see the same clipping, outward normals and board camera frame.
pub(super) fn visit(
    mesh: BoardMesh,
    board: BoardView<'_>,
    thickness_nm: i64,
    copper_offset_mm: f64,
    visible_layers: u64,
    visibility: Visibility,
    mut emit: impl FnMut(Material, [Vec3; 3], [Vec3; 3]),
) -> Result<Bounds, String> {
    let positions: Vec<_> = mesh.positions_nm.iter().map(|&[x, y, z]| Vec3::new(x as f64, y as f64, z as f64) * 1e-6).collect();
    let mut bounds = Bounds::EMPTY;
    for &p in &positions {
        bounds.add(p);
    }
    let center = bounds.center();
    let mut append = |material, points: [Vec3; 3], drill: Option<[i64; 2]>| {
        let [a, b, c] = points.map(|p| p - center);
        if let Some(normal) = (b - a).cross(c - a).normalized() {
            let normals = if let Some([x, y]) = drill {
                let drill = Vec3::new(x as f64 * 1e-6, y as f64 * 1e-6, 0.);
                points.map(|p| Vec3::new(drill.x - p.x, drill.y - p.y, 0.).normalized().unwrap_or(normal))
            } else {
                [normal; 3]
            };
            emit(material, [a, b, c], normals);
        }
    };
    if mesh.triangles.is_empty() {
        return Err("The Board Outline produced no renderable faces.".into());
    }
    if visibility.substrate || visibility.plating {
        let plated = visibility.plating.then(|| PlatedDrills::collect(board, visibility));
        let layers = super::copper::layers(board);
        let face_visible = |side| {
            layers.is_empty()
                || layers.iter().enumerate().any(|(index, layer)| layer.side == Some(side) && visible_layers & super::copper::layer_bit(index) != 0)
        };
        let front = face_visible(Side::Front);
        let back = face_visible(Side::Back);
        for triangle in mesh.triangles {
            let drill = plated.as_ref().and_then(|plated| plated.barrel_center(triangle.map(|i| mesh.positions_nm[i as usize])));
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
                append(material, points, drill);
            }
        }
    }
    super::copper::visit(board, thickness_nm, copper_offset_mm, visible_layers, visibility, |points| append(Material::Copper, points, None))
        .map_err(|err| err.to_string())?;
    Ok(Bounds { min: bounds.min - center, max: bounds.max - center })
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
    fn barrel_center(&self, points: [[i64; 3]; 3]) -> Option<[i64; 2]> {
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
            let within_chord = |[px, py, _]: [i64; 3]| {
                (distance((x + px) as f64 * 0.5, (y + py) as f64 * 0.5) - radius).abs() <= (super::copper::CHORD_NM + ROUNDING_NM) as f64
            };
            (points.into_iter().all(on_rim) && within_chord(b) && within_chord(c)).then_some([cx, cy])
        })
    }
}
