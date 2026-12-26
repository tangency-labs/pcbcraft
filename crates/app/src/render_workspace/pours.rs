//! Add completed copper fill to a disposable 3D scene.

use pcbcraft_engine::{
    board::{
        fill::{Fill, Island, subtract_display_openings},
        setup::Side,
        view::BoardView,
    },
    schematic::Point,
};
use pcbcraft_geometry::planar::Regions;
use solidcore_record::Vec3;

use super::copper::{self, MM_PER_NM};

/// Place completed islands on their selected copper faces. The 2D mesh can cover same-net
/// drill openings, so clip those holes only where they can reach the island.
pub(super) fn visit(
    board: BoardView<'_>,
    fill: &Fill,
    thickness_nm: i64,
    offset_mm: f64,
    visible_layers: u128,
    mut emit: impl FnMut(uuid::Uuid, uuid::Uuid, [Vec3; 3]),
) -> Result<(), String> {
    let faces = copper::visible_faces(board, &copper::layers(board), thickness_nm, offset_mm, visible_layers);
    let mut zones = fill.zones.iter().filter_map(|zone| faces.get(&zone.layer).map(|face| (zone, *face))).peekable();
    if zones.peek().is_none() {
        return Ok(());
    }
    let footprints: Vec<_> = board.footprints().collect();
    let mut openings = Vec::new();
    for ([x, y], diameter) in copper::round_drills(board, &footprints) {
        openings.push(Regions::circle([x, -y], diameter).map_err(|error| error.to_string())?);
    }
    let slots = footprints
        .iter()
        .flat_map(|footprint| footprint.pads.iter().filter_map(|pad| pad.plated_slot).chain(footprint.mechanical_slots.iter().copied()));
    for slot in slots {
        let ends = slot.cap_centres().map(|Point { x_nm, y_nm }| [x_nm, y_nm]);
        openings.push(Regions::rounded_core(&ends, slot.width_nm() as f64 * 0.5).map_err(|error| error.to_string())?);
    }
    let openings: Vec<_> = openings.into_iter().filter_map(|hole| hole.bounds_nm().map(|bounds| (bounds, hole))).collect();
    let recesses: Vec<_> = board.machined_recesses().collect();
    for (zone, face) in zones {
        let depth = copper::face_depth(face, thickness_nm);
        let cutouts;
        let openings = if recesses.is_empty() {
            openings.as_slice()
        } else {
            let mut combined = openings.clone();
            for recess in &recesses {
                if let Some(diameter) = recess.diameter_at_depth(depth, thickness_nm) {
                    let hole = Regions::circle([recess.center.x_nm, recess.center.y_nm], diameter).map_err(|error| error.to_string())?;
                    if let Some(bounds) = hole.bounds_nm() {
                        combined.push((bounds, hole));
                    }
                }
            }
            cutouts = combined;
            cutouts.as_slice()
        };
        for island in &zone.islands {
            let mesh = clip_drills(island, openings)?;
            let mesh = mesh.as_ref().unwrap_or(&island.mesh);
            for &[a, b, c] in &mesh.triangles {
                let indices = if face.side == Side::Back { [a, b, c] } else { [a, c, b] };
                emit(
                    zone.layer,
                    zone.net,
                    indices.map(|i| {
                        let [x, y] = mesh.vertices_nm[i as usize];
                        Vec3::new(x * MM_PER_NM, -y * MM_PER_NM, face.z)
                    }),
                );
            }
        }
    }
    Ok(())
}

/// Return a replacement display mesh only when the exact island needs physical drill cuts.
fn clip_drills(island: &Island, openings: &[([f64; 4], Regions)]) -> Result<Option<pcbcraft_geometry::planar::DisplayMesh>, String> {
    let mut cuts = Vec::new();
    for (bounds, hole) in openings {
        if island.region.may_intersect_box(*bounds).map_err(|error| error.to_string())? {
            cuts.push(hole.clone());
        }
    }
    if cuts.is_empty() {
        return Ok(None);
    }
    let clipped = subtract_display_openings(&island.region, cuts)?;
    // Use the same tessellation tolerance as the existing zone display meshes.
    clipped.display_mesh(5_000).map(Some).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A completed zone that crosses a drill must leave its opening empty in 3D.
    #[test]
    fn drill_openings_are_removed_from_filled_islands() {
        let region = Regions::polygon(&[[-1_000_000, -1_000_000], [1_000_000, -1_000_000], [1_000_000, 1_000_000], [-1_000_000, 1_000_000]]).unwrap();
        let island = Island { mesh: region.display_mesh(5_000).unwrap(), region, contacts: Vec::new() };
        let hole = Regions::circle([0, 0], 400_000).unwrap();
        let mesh = clip_drills(&island, &[(hole.bounds_nm().unwrap(), hole)]).unwrap().unwrap();
        let covers = |[x, y]: [f64; 2]| {
            mesh.triangles.iter().any(|face| {
                let [a, b, c] = face.map(|index| mesh.vertices_nm[index as usize]);
                let cross = |[px, py]: [f64; 2], [qx, qy]: [f64; 2]| (qx - px) * (y - py) - (qy - py) * (x - px);
                [cross(a, b), cross(b, c), cross(c, a)].into_iter().all(|cross| cross >= 0.0)
            })
        };
        assert!(!covers([0.0, 0.0]));
        assert!(covers([500_000.0, 0.0]));
    }
}
