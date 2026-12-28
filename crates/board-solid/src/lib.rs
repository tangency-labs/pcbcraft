//! Compose the PCB document's read-only board view with the solid geometry provider.
//! No editor or saved representation is involved. [`assembly`] writes the board with
//! caller-supplied component models as a STEP assembly; it reads no model record.
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod assembly;
pub mod measure;
pub mod section;

use pcbcraft_engine::board::{
    arc::Direction,
    drawing::Drawing,
    post_machining::Operation,
    view::{BoardTarget, BoardView},
};
use pcbcraft_engine::schematic::Point;
use pcbcraft_geometry::{
    Body, ErrorCode, GeometryError, Result, Transform,
    substrate::{self, BoardPoint, DepthDrill, OutlinePath, Recess, RecessProfile, RoundDrill, SlotDrill},
};

/// The nominal fallback used when the stackup has no finished thickness declaration.
/// This is PCBcraft's two-layer setup convention, not a fabrication guarantee.
/// See `docs/pcb/board-materials.md`.
pub const NOMINAL_THICKNESS_NM: i64 = 1_600_000;

/// The source of the Z dimension, which downstream consumers should report with the solid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Thickness {
    /// The stackup's declared nominal finished thickness, in nanometres.
    SpecifiedFinishedNm(i64),
    /// No finished thickness declared; use [`NOMINAL_THICKNESS_NM`] and label it nominal.
    NominalFallback,
}

impl Thickness {
    /// Return the Z dimension of the substrate in nanometres.
    pub const fn nm(self) -> i64 {
        match self {
            Self::SpecifiedFinishedNm(nm) => nm,
            Self::NominalFallback => NOMINAL_THICKNESS_NM,
        }
    }
}

/// A disposable board-only solid; never store it in the project or history.
#[derive(Debug)]
pub struct BoardSolid {
    pub target: BoardTarget,
    pub thickness: Thickness,
    pub body: Body,
}

impl BoardSolid {
    /// Make the substrate of the explicitly addressed immutable board. Use the resolved Board
    /// Outline layer (including legacy rectangles), through via drills, resolved circular pad
    /// drills, circular non-plated holes and the finished profiles of through slots.
    /// Use the stackup's finished thickness declaration, not the minimum or sum of stock plies.
    /// The solid is in the shared board/1 frame: the origin at board zero, +X along board X, +Y
    /// along board −Y, and Z = 0 at the finished top surface, so the body spans −thickness..0.
    /// A circular arc of a closed Board Outline drawing, cut-outs included, stays a true arc: its
    /// wall is a cylinder, never a row of chords. When any outline drawing has an arc, every
    /// Board Outline path must be closed: an open one, straight or curved, is refused. An
    /// entirely straight outline may still use open paths. An invalid outline or unavailable kernel is
    /// returned to the caller without changing board state or undo.
    pub fn build(board: BoardView<'_>) -> Result<Self> {
        let invalid = |message: String| GeometryError::new(ErrorCode::InvalidParams, message);
        let thickness = finished_thickness(board);
        let curved = board.profile_drawings().map_err(invalid)?.iter().any(|drawing| !drawing.arcs.is_empty());
        let (drills, slots, recesses) = (round_drills(board), slot_drills(board), recesses(board));
        let body = if curved {
            // The engine resolves the material with its true arcs in editor coordinates; board/1 negates Y.
            let material = board.exact_outline_material().map_err(invalid)?.reflect_y()?;
            substrate::build_from_material(&material, &drills, &slots, &recesses, &depth_drills(board, thickness.nm()), thickness.nm())?
        } else {
            let outline = outline_paths(board, Profile::Exact)?;
            substrate::build_with_depth_drills(&outline, &drills, &slots, &recesses, &depth_drills(board, thickness.nm()), thickness.nm())?
        };
        // The substrate is built from Z = 0 up; lower it so the finished top lies at Z = 0.
        let body = body.transformed(&Transform::translation([0, 0, -thickness.nm()]))?;
        Ok(Self { target: board.target, thickness, body })
    }
}

/// Build a disposable 3D display mesh and report the same thickness source as the solid. Blind and
/// buried via holes are triangulated with the through drills when they are apart from other
/// openings and the outline; recesses and touching openings use the solid kernel.
pub fn display_board(board: BoardView<'_>, chord_nm: i64) -> Result<(substrate::BoardMesh, Thickness)> {
    let (thickness, outline, drills) = board_profile(board, Profile::Display)?;
    let recesses = recesses(board);
    let slots = slot_drills(board);
    let depths = depth_drills(board, thickness.nm());
    let mesh = if recesses.is_empty() {
        substrate::display_board_with_depth_drills(&outline, &drills, &slots, &depths, thickness.nm(), chord_nm)?
    } else {
        let body = substrate::build_with_depth_drills(&outline, &drills, &slots, &recesses, &depths, thickness.nm())?;
        let mut mesh = substrate::tessellate(&body, chord_nm)?;
        for point in &mut mesh.positions_nm {
            point[2] -= thickness.nm();
        }
        mesh
    };
    Ok((mesh, thickness))
}

/// Return planar board stock for surface artwork in the same frame as the display mesh.
pub fn display_outline(board: BoardView<'_>) -> Result<pcbcraft_geometry::planar::Regions> {
    use pcbcraft_geometry::planar::{Operation, Regions};
    let stock = substrate::planar_outline(&outline_paths(board, Profile::Display)?)?;
    let slots = slot_drills(board);
    if slots.is_empty() {
        return Ok(stock);
    }
    let cutters = slots.into_iter().map(SlotDrill::profile).collect::<Result<Vec<_>>>()?;
    stock.boolean(&Regions::union_all(&cutters)?, Operation::Difference)
}

fn recesses(board: BoardView<'_>) -> Vec<Recess> {
    board
        .machined_recesses()
        .map(|hole| {
            let (diameter_nm, profile) = match hole.operation {
                Operation::Counterbore { diameter_nm, depth_nm, .. } => (diameter_nm, RecessProfile::Counterbore { depth_nm }),
                Operation::Countersink { diameter_nm, angle_mdeg, .. } => {
                    (diameter_nm, RecessProfile::Countersink { included_angle_mdeg: angle_mdeg })
                }
            };
            Recess {
                pilot: RoundDrill { center: board1_point(hole.center), diameter_nm: hole.pilot_nm },
                diameter_nm,
                from_bottom: hole.from_bottom,
                profile,
            }
        })
        .collect()
}

/// Resolve plated and non-plated slot profiles in the substrate coordinate frame.
fn slot_drills(board: BoardView<'_>) -> Vec<SlotDrill> {
    board
        .footprints()
        .flat_map(|footprint| footprint.pads.into_iter().filter_map(|pad| pad.plated_slot).chain(footprint.mechanical_slots))
        .map(|slot| SlotDrill { ends: slot.cap_centres().map(board1_point), width_nm: slot.width_nm() })
        .collect()
}

#[derive(Clone, Copy)]
enum Profile {
    Exact,
    Display,
}

/// Reserve all authored endpoints first. Give short arcs their full sample count and
/// share the remaining space among longer arcs without exceeding the substrate limit.
fn sample_cap(mut requests: Vec<usize>, mut available: usize) -> Result<usize> {
    requests.sort_unstable();
    for (i, &count) in requests.iter().enumerate() {
        let share = available / (requests.len() - i);
        if count > share {
            if share == 0 {
                return Err(GeometryError::new(ErrorCode::InvalidParams, "Insufficient display vertices for curved board edges."));
            }
            return Ok(share);
        }
        available -= count;
    }
    Ok(usize::MAX)
}

/// Substrate and artwork use the same 500 nm chord tolerance when the profile fits.
/// Only the display may relax it. Exact solids take curved profiles as true arcs in
/// [`BoardSolid::build`] and never sample them here.
fn outline_paths(board: BoardView<'_>, profile: Profile) -> Result<Vec<OutlinePath>> {
    let invalid = |message: String| GeometryError::new(ErrorCode::InvalidParams, message);
    let drawings = board.profile_drawings().map_err(invalid)?;
    let (paths, displaced) = sample_paths(&drawings, profile, 500.)?;
    // A chord can cross another contour or pass it entirely. Retry once at higher
    // precision without letting either display consumer change the nesting.
    if displaced || (drawings.len() > 1 && drawings.iter().any(|d| !d.arcs.is_empty()) && substrate::validate_outline_cutouts(&paths, &[]).is_err()) {
        let (refined, displaced) = sample_paths(&drawings, profile, 10.)?;
        if displaced {
            return Err(invalid("The display mesh cannot preserve the separation between outline contours.".into()));
        }
        substrate::validate_outline_cutouts(&refined, &[])?;
        return Ok(refined);
    }
    Ok(paths)
}

/// A contour can jump across an arc without intersecting the replacement chords.
/// Within each chord's angular sector, compare an authored point's side of the
/// chord with its side of the circle. Only a change of side requires refinement.
fn displaced_by_chords(center: Point, direction: Direction, samples: &[Point], probe: Point) -> bool {
    let relative = |p: Point| (i128::from(p.x_nm - center.x_nm), i128::from(p.y_nm - center.y_nm));
    let squared = |(x, y): (i128, i128)| x * x + y * y;
    let cross = |(x, y): (i128, i128), (u, v): (i128, i128)| x * v - y * u;
    let q = relative(probe);
    let radius2 = squared(relative(samples[0]));
    let inside = squared(q) < radius2;
    samples.windows(2).any(|pair| {
        let (a, b) = if direction == Direction::Clockwise { (relative(pair[0]), relative(pair[1])) } else { (relative(pair[1]), relative(pair[0])) };
        let span = cross(a, b);
        if span <= 0 || cross(a, q) < 0 || cross(q, b) < 0 {
            return false;
        }
        let side = span - cross(a, q) - cross(q, b);
        side == 0 || (side > 0) != inside
    })
}

/// Preserve each authored endpoint and distribute the spare vertices at this tolerance.
fn sample_paths(drawings: &[Drawing], profile: Profile, tolerance_nm: f64) -> Result<(Vec<OutlinePath>, bool)> {
    let invalid = |message: String| GeometryError::new(ErrorCode::InvalidParams, message);
    let authored = drawings.iter().map(|d| d.points.len()).sum::<usize>();
    let available =
        substrate::MAX_OUTLINE_POINTS.checked_sub(authored).ok_or_else(|| invalid("Board outline exceeds the substrate vertex limit.".into()))?;
    let mut requests = Vec::new();
    for d in drawings {
        if !d.arcs.is_empty() && matches!(profile, Profile::Exact) {
            return Err(invalid("Exact board solids never sample curved Board Outline drawings".into()));
        }
        for edge in &d.arcs {
            requests.push(d.arc_geometry(edge).map_err(invalid)?.display_segments(tolerance_nm) - 1);
        }
    }
    let cap = sample_cap(requests, available)?;
    let mut displaced = false;
    let paths = drawings
        .iter()
        .map(|drawing| {
            let mut points = Vec::new();
            for (i, &point) in drawing.points.iter().enumerate() {
                points.push(board1_point(point));
                if let Ok(index) = drawing.arcs.binary_search_by_key(&i, |arc| arc.edge) {
                    let arc = drawing.arc_geometry(&drawing.arcs[index]).map_err(invalid)?;
                    let mut samples = arc.sample_segments(arc.display_segments(tolerance_nm).min(cap.saturating_add(1)));
                    // Deduplicate with both endpoints present so a rounded sample cannot
                    // repeat the following join, including the last edge back to the start.
                    samples.dedup();
                    // A disjoint closed contour has a single nesting relationship, so one
                    // witness per path suffices once the substrate checks for intersections.
                    let edge = &drawing.arcs[index];
                    displaced |= drawings.iter().filter(|d| d.id != drawing.id).filter_map(|d| d.points.first()).any(|&probe| {
                        probe != arc.start_point() && probe != arc.end_point() && displaced_by_chords(edge.center, edge.direction, &samples, probe)
                    });
                    points.extend(samples[1..samples.len() - 1].iter().copied().map(board1_point));
                }
            }
            Ok(OutlinePath { points, closed: drawing.closed })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok((paths, displaced))
}

/// Collect precisely the same outline and round openings for both substrate geometry paths.
fn board_profile(board: BoardView<'_>, profile: Profile) -> Result<(Thickness, Vec<OutlinePath>, Vec<RoundDrill>)> {
    let outline = outline_paths(board, profile)?;
    Ok((finished_thickness(board), outline, round_drills(board)))
}

/// The stackup's declared finished thickness, or the labelled nominal fallback without one.
fn finished_thickness(board: BoardView<'_>) -> Thickness {
    board.setup().and_then(|setup| setup.stackup().finished_thickness_nm).map_or(Thickness::NominalFallback, Thickness::SpecifiedFinishedNm)
}

/// Round openings shared by exact solids and display meshes, before tessellation.
/// Centres are in board/1 XY nanometres; the top surface is at Z = 0. Slots are not round drills.
/// Holes of blind and buried vias are left out, since they don't go through the board.
pub fn round_drills(board: BoardView<'_>) -> Vec<RoundDrill> {
    let vias = board.vias().iter().filter(|via| via.span.is_none()).map(|via| RoundDrill { center: board1_point(via.at), diameter_nm: via.drill_nm });
    let footprints = board.footprints().flat_map(|footprint| {
        let pads = footprint.pads.into_iter().filter_map(|pad| Some(RoundDrill { center: board1_point(pad.center), diameter_nm: pad.drill_nm? }));
        let holes =
            footprint.non_plated_holes.into_iter().map(|hole| RoundDrill { center: board1_point(hole.center), diameter_nm: hole.diameter_nm });
        pads.chain(holes)
    });
    vias.chain(footprints).collect()
}

/// The depth of each copper layer below the top face, in stack order, for a board `thickness_nm`
/// thick. The outer layers lie on the faces. Inner layers lie at the middle of their copper by the
/// stackup's thicknesses, scaled to `thickness_nm`; while any thickness is unknown, the layers are
/// spaced evenly. Empty without a board setup.
pub fn copper_depths_nm(board: BoardView<'_>, thickness_nm: i64) -> Vec<(uuid::Uuid, i64)> {
    use pcbcraft_engine::board::setup::Stratum;
    let Some(setup) = board.setup() else { return Vec::new() };
    let strata = &setup.stackup().strata;
    let mut middles = Vec::new();
    let mut below_top = Some(0_i64);
    for stratum in strata {
        let thickness = stratum.thickness_nm().filter(|nm| *nm >= 0);
        if let Stratum::Copper { layer, .. } = stratum {
            middles.push((*layer, below_top.zip(thickness).map(|(above, own)| above + own / 2)));
        }
        below_top = below_top.zip(thickness).map(|(above, own)| above.saturating_add(own));
    }
    let last = middles.len().saturating_sub(1);
    let known: Option<Vec<i64>> = middles.iter().map(|(_, middle)| *middle).collect();
    let scaled = known.filter(|known| last > 0 && known[last] > known[0]).map(|known| {
        let span = (known[last] - known[0]) as f64;
        known.iter().map(|at| ((at - known[0]) as f64 / span * thickness_nm as f64).round() as i64).collect::<Vec<_>>()
    });
    middles
        .iter()
        .enumerate()
        .map(|(index, (layer, _))| {
            let even = if last == 0 { 0 } else { (thickness_nm as f64 * index as f64 / last as f64).round() as i64 };
            (*layer, scaled.as_ref().map_or(even, |depths| depths[index]))
        })
        .collect()
}

/// The holes of blind and buried vias, from their first to their last copper layer. A via whose
/// layers are not both in the stack is left out.
pub fn depth_drills(board: BoardView<'_>, thickness_nm: i64) -> Vec<DepthDrill> {
    let depths = copper_depths_nm(board, thickness_nm);
    let depth = |layer: uuid::Uuid| depths.iter().find(|(id, _)| *id == layer).map(|(_, nm)| *nm);
    board
        .vias()
        .iter()
        .filter_map(|via| {
            let span = via.span.as_ref()?;
            let (a, b) = (depth(span.start())?, depth(span.end())?);
            Some(DepthDrill { drill: RoundDrill { center: board1_point(via.at), diameter_nm: via.drill_nm }, top_nm: a.min(b), bottom_nm: a.max(b) })
        })
        .collect()
}

/// Convert an editor point to board/1 XY in nanometres. Exchange and display share the
/// same board origin, with X unchanged and Y negated.
pub fn board1_xy(point: Point) -> [i64; 2] {
    [point.x_nm, point.y_nm.saturating_neg()]
}

/// Wrap board/1 XY in the substrate coordinate type without changing its units.
fn board1_point(point: Point) -> BoardPoint {
    BoardPoint(board1_xy(point))
}

#[cfg(test)]
mod tests;
