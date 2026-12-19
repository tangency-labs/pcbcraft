//! Resolve display-only stock from the authored board outline and drilled openings.
use pcbcraft_board_solid::{Thickness, board1_xy};
use pcbcraft_engine::board::{
    arc::{Direction, geometry::ArcGeometry},
    drawing::Drawing,
    post_machining::Operation,
    track::MIN_WIDTH_NM,
    view::BoardView,
};
use pcbcraft_geometry::substrate::{self, BoardMesh, BoardPoint, OutlinePath, Recess, RecessProfile, RoundDrill, SlotDrill};
use std::{error::Error, f64::consts::FRAC_PI_2};

/// Use the shared board mesh directly for straight outlines. Existing exact substrate files
/// reject curved outlines, so the early visual preview may flatten those curves to the same
/// display chord and pass the resulting closed contours to the shared board triangulator.
pub fn mesh(board: BoardView<'_>, chord_nm: i64) -> Result<(BoardMesh, Thickness), Box<dyn Error>> {
    let profile = board.profile_drawings()?;
    if profile.iter().all(|drawing| drawing.arcs.is_empty()) {
        return Ok(pcbcraft_board_solid::display_board(board, chord_nm)?);
    }
    let mut budget = 4_096;
    let outline = profile.iter().map(|drawing| outline_path(drawing, chord_nm, &mut budget)).collect::<Result<Vec<_>, _>>()?;
    let thickness =
        board.setup().and_then(|setup| setup.stackup().finished_thickness_nm).map_or(Thickness::NominalFallback, Thickness::SpecifiedFinishedNm);
    let vias = board.vias().iter().map(|via| RoundDrill { center: BoardPoint(board1_xy(via.at)), diameter_nm: via.drill_nm });
    let pads = board.footprints().flat_map(|footprint| {
        let pads =
            footprint.pads.into_iter().filter_map(|pad| Some(RoundDrill { center: BoardPoint(board1_xy(pad.center)), diameter_nm: pad.drill_nm? }));
        let holes = footprint
            .non_plated_holes
            .into_iter()
            .map(|hole| RoundDrill { center: BoardPoint(board1_xy(hole.center)), diameter_nm: hole.diameter_nm });
        pads.chain(holes)
    });
    let drills: Vec<_> = vias.chain(pads).collect();
    let slots: Vec<_> = board
        .footprints()
        .flat_map(|footprint| footprint.pads.into_iter().filter_map(|pad| pad.plated_slot).chain(footprint.mechanical_slots))
        .map(|slot| SlotDrill { ends: slot.cap_centres().map(|point| BoardPoint(board1_xy(point))), width_nm: slot.width_nm() })
        .collect();
    let recesses: Vec<_> = board
        .machined_recesses()
        .map(|hole| {
            let (diameter_nm, profile) = match hole.operation {
                Operation::Counterbore { diameter_nm, depth_nm, .. } => (diameter_nm, RecessProfile::Counterbore { depth_nm }),
                Operation::Countersink { diameter_nm, angle_mdeg, .. } => {
                    (diameter_nm, RecessProfile::Countersink { included_angle_mdeg: angle_mdeg })
                }
            };
            Recess {
                pilot: RoundDrill { center: BoardPoint(board1_xy(hole.center)), diameter_nm: hole.pilot_nm },
                diameter_nm,
                from_bottom: hole.from_bottom,
                profile,
            }
        })
        .collect();
    let mesh = if recesses.is_empty() {
        substrate::display_board_with_slots(&outline, &drills, &slots, thickness.nm(), chord_nm)?
    } else {
        let stock = substrate::build_with_recesses(&outline, &drills, &slots, &recesses, thickness.nm())?;
        let mut mesh = substrate::tessellate(&stock, chord_nm)?;
        for point in &mut mesh.positions_nm {
            point[2] -= thickness.nm();
        }
        mesh
    };
    Ok((mesh, thickness))
}

/// Convert one authored circular-arc contour to display chords, preserving endpoints and
/// reserving two nanometres for integer rounding and the authored circular endpoint tolerance.
fn outline_path(drawing: &Drawing, chord_nm: i64, budget: &mut usize) -> Result<OutlinePath, Box<dyn Error>> {
    *budget = budget.checked_sub(drawing.points.len()).ok_or("The stock display outline exceeds 4096 vertices")?;
    let mut points = Vec::new();
    for (edge, &point) in drawing.points.iter().enumerate() {
        points.push(BoardPoint(board1_xy(point)));
        let Some(arc) = drawing.arcs.iter().find(|arc| arc.edge == edge) else {
            continue;
        };
        let next = drawing.points[(edge + 1) % drawing.points.len()];
        let geometry = ArcGeometry::from_stroke(arc.center, point, next, arc.direction, MIN_WIDTH_NM)?;
        let cosine = (1.0 - (chord_nm - 2) as f64 / geometry.radius()).clamp(-1.0, 1.0);
        let step = (2.0 * cosine.acos()).min(FRAC_PI_2);
        let segments = (geometry.sweep() / step).ceil().max(1.0) as usize;
        *budget = budget.checked_sub(segments - 1).ok_or("The stock display outline exceeds 4096 vertices")?;
        let sweep = match arc.direction {
            Direction::Clockwise => geometry.sweep(),
            Direction::Counterclockwise => -geometry.sweep(),
        };
        for i in 1..segments {
            let (x, y) = geometry.point_at_angle(geometry.start_angle() + sweep * i as f64 / segments as f64);
            points.push(BoardPoint([x.round() as i64, -(y.round() as i64)]));
        }
    }
    points.dedup();
    if drawing.closed && points.first() == points.last() {
        points.pop();
    }
    Ok(OutlinePath { points, closed: drawing.closed })
}
