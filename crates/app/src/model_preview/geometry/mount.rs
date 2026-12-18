//! Illustrative board for package alignment. Keep the component's mounting plane at Z=0.
use super::*;
use pcbcraft_board_solid::board1_xy;
use pcbcraft_geometry::{
    planar::{Operation, Regions},
    substrate::{self, BoardPoint, OutlinePath, RoundDrill, SlotDrill},
};

const PAD_TOP: f64 = -0.01;
const MASK_TOP: f64 = PAD_TOP - 0.035;
const CHORD: i64 = 10_000;
const GOLD: PaletteIndex = PaletteIndex(1);
const GREEN: PaletteIndex = PaletteIndex(2);
const EDGE: PaletteIndex = PaletteIndex(3);

pub(super) struct Mount<'a> {
    pub scene: &'a mut GpuScene,
    pub bounds: &'a mut Bounds,
    pub triangles: &'a mut usize,
}

impl Mount<'_> {
    fn face(&mut self, points: [Vec3; 3], color: PaletteIndex) -> Result<(), String> {
        let [a, b, c] = points;
        let Some(normal) = (b - a).cross(c - a).normalized() else { return Ok(()) };
        *self.triangles += 1;
        if *self.triangles > MAX_TRIANGLES {
            return Err("Package exceeds the preview triangle limit.".into());
        }
        for p in points {
            self.bounds.add(p);
            self.scene.tri(array(p), array(normal), color);
        }
        Ok(())
    }

    fn pad(&mut self, region: &Regions, extent: &mut Bounds) -> Result<(), String> {
        let mesh = region.display_mesh(CHORD).map_err(|e| e.to_string())?;
        let point = |i: u32, z| {
            let [x, y] = mesh.vertices_nm[i as usize];
            Vec3::new(x * 1e-6, y * 1e-6, z)
        };
        // Internal triangle edges cancel, leaving only the copper perimeter and hole walls.
        let mut edges = std::collections::BTreeSet::new();
        for face in mesh.triangles {
            let [a, b, c] = face;
            let points = face.map(|i| point(i, PAD_TOP));
            for p in points {
                extent.add(p);
            }
            self.face(points, GOLD)?;
            for (i, j) in [(a, b), (b, c), (c, a)] {
                if !edges.remove(&(j, i)) {
                    edges.insert((i, j));
                }
            }
        }
        for (i, j) in edges {
            let [a, b, c, d] = [point(i, PAD_TOP), point(i, MASK_TOP), point(j, MASK_TOP), point(j, PAD_TOP)];
            self.face([a, b, c], GOLD)?;
            self.face([a, c, d], GOLD)?;
        }
        Ok(())
    }

    pub fn draw(&mut self, fp: &pcbcraft_engine::board::definition::FootprintDefinition) -> Result<(), String> {
        let xy = |p| BoardPoint(board1_xy(p));
        let slot = |s: pcbcraft_engine::board::slot::ResolvedPlatedSlot| SlotDrill { ends: s.cap_centres().map(xy), width_nm: s.width_nm() };
        let mut drills: Vec<_> = fp.non_plated_holes.iter().map(|h| RoundDrill { center: xy(h.center), diameter_nm: h.diameter_nm }).collect();
        let mut slots: Vec<_> = fp.mechanical_slots.iter().filter_map(|s| s.resolve(s.center, 0, false)).map(slot).collect();
        let mut extent = Bounds::EMPTY;
        for pad in &fp.pads {
            let hole = if let Some(diameter_nm) = pad.drill_nm {
                let center = xy(pad.center);
                drills.push(RoundDrill { center, diameter_nm });
                Some(Regions::circle(center.0, diameter_nm))
            } else if let Some(s) = pad.plated_slot.and_then(|s| s.resolve(pad.center, 0, false)) {
                let drill = slot(s);
                slots.push(drill);
                Some(drill.profile())
            } else {
                None
            };
            let Some(land) = pad.mounting_land().and_then(|land| land.place(pad.center, &|p| p)) else { continue };
            let mut region =
                land.analytic_material().map_or_else(|| land.contour().planar_region(board1_xy, 0), Regions::reflect_y).map_err(|e| e.to_string())?;
            if let Some(hole) = hole {
                region = region.boolean(&hole.map_err(|e| e.to_string())?, Operation::Difference).map_err(|e| e.to_string())?;
            }
            self.pad(&region, &mut extent)?;
        }
        for (BoardPoint([x, y]), d) in
            drills.iter().map(|d| (d.center, d.diameter_nm)).chain(slots.iter().flat_map(|s| s.ends.map(|end| (end, s.width_nm))))
        {
            let radius = d as f64 * 0.5e-6;
            for delta in [-radius, radius] {
                extent.add(Vec3::new(x as f64 * 1e-6 + delta, y as f64 * 1e-6 + delta, 0.));
            }
        }
        if !extent.min.x.is_finite() || extent.min.x > extent.max.x {
            return Ok(());
        }
        let size = extent.max - extent.min;
        let margin = (size.x.max(size.y) * 0.15).clamp(0.5, 2.0);
        let [x0, y0, x1, y1] =
            [extent.min.x - margin, extent.min.y - margin, extent.max.x + margin, extent.max.y + margin].map(|v| (v * 1e6).round() as i64);
        let path = OutlinePath { points: vec![BoardPoint([x0, y0]), BoardPoint([x1, y0]), BoardPoint([x1, y1]), BoardPoint([x0, y1])], closed: true };
        let board = substrate::display_board_with_slots(&[path], &drills, &slots, 400_000, CHORD).map_err(|e| e.to_string())?;
        for face in board.triangles {
            let points = face.map(|i| {
                let [x, y, z] = board.positions_nm[i as usize];
                Vec3::new(x as f64 * 1e-6, y as f64 * 1e-6, z as f64 * 1e-6 + MASK_TOP)
            });
            let color = if points.iter().all(|p| p.z == points[0].z) { GREEN } else { EDGE };
            self.face(points, color)?;
        }
        Ok(())
    }
}
