//! Compose the PCB document's read-only board view with the solid geometry provider.
//! No editor or saved representation is involved. [`assembly`] writes the board with
//! caller-supplied component models as a STEP assembly; it reads no model record.
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod assembly;

use pcbcraft_engine::board::{
    post_machining::Operation,
    view::{BoardTarget, BoardView},
};
use pcbcraft_engine::schematic::Point;
use pcbcraft_geometry::{
    Body, ErrorCode, GeometryError, Result, Transform,
    substrate::{self, BoardPoint, OutlinePath, Recess, RecessProfile, RoundDrill, SlotDrill},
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
    /// An invalid outline, curved Board Outline drawing, or unavailable kernel is returned to
    /// the caller without changing board state or undo.
    pub fn build(board: BoardView<'_>) -> Result<Self> {
        let (thickness, outline, drills) = board_profile(board, Profile::Exact)?;
        // The substrate is built from Z = 0 up; lower it so the finished top lies at Z = 0.
        let body = substrate::build_with_recesses(&outline, &drills, &slot_drills(board), &recesses(board), thickness.nm())?
            .transformed(&Transform::translation([0, 0, -thickness.nm()]))?;
        Ok(Self { target: board.target, thickness, body })
    }
}

/// Build a disposable 3D display mesh and report the same thickness source as the solid.
pub fn display_board(board: BoardView<'_>, chord_nm: i64) -> Result<(substrate::BoardMesh, Thickness)> {
    let (thickness, outline, drills) = board_profile(board, Profile::Display)?;
    let recesses = recesses(board);
    let slots = slot_drills(board);
    let mesh = if recesses.is_empty() {
        substrate::display_board_with_slots(&outline, &drills, &slots, thickness.nm(), chord_nm)?
    } else {
        let body = substrate::build_with_recesses(&outline, &drills, &slots, &recesses, thickness.nm())?;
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
/// Only the display may relax it. Exact solids still refuse curved profiles.
fn outline_paths(board: BoardView<'_>, profile: Profile) -> Result<Vec<OutlinePath>> {
    let invalid = |message: String| GeometryError::new(ErrorCode::InvalidParams, message);
    let drawings = board.profile_drawings().map_err(invalid)?;
    let paths = sample_paths(&drawings, profile, 500.)?;
    // A chord can cut across a nearby opening even when the authored arc clears it.
    // Retry once for both display consumers, keeping the same global vertex ceiling.
    if drawings.len() > 1 && drawings.iter().any(|d| !d.arcs.is_empty()) && substrate::validate_outline_cutouts(&paths, &[]).is_err() {
        let refined = sample_paths(&drawings, profile, 10.)?;
        substrate::validate_outline_cutouts(&refined, &[])?;
        return Ok(refined);
    }
    Ok(paths)
}

/// Preserve each authored endpoint and distribute the spare vertices at this tolerance.
fn sample_paths(drawings: &[pcbcraft_engine::board::drawing::Drawing], profile: Profile, tolerance_nm: f64) -> Result<Vec<OutlinePath>> {
    let invalid = |message: String| GeometryError::new(ErrorCode::InvalidParams, message);
    let authored = drawings.iter().map(|d| d.points.len()).sum::<usize>();
    let available =
        substrate::MAX_OUTLINE_POINTS.checked_sub(authored).ok_or_else(|| invalid("Board outline exceeds the substrate vertex limit.".into()))?;
    let mut requests = Vec::new();
    for d in drawings {
        if !d.arcs.is_empty() && matches!(profile, Profile::Exact) {
            return Err(invalid("Exact board solids do not yet support curved Board Outline drawings".into()));
        }
        for edge in &d.arcs {
            requests.push(d.arc_geometry(edge).map_err(invalid)?.display_segments(tolerance_nm) - 1);
        }
    }
    let cap = sample_cap(requests, available)?;
    drawings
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
                    points.extend(samples[1..samples.len() - 1].iter().copied().map(board1_point));
                }
            }
            Ok(OutlinePath { points, closed: drawing.closed })
        })
        .collect()
}

/// Collect precisely the same outline and round openings for both substrate geometry paths.
fn board_profile(board: BoardView<'_>, profile: Profile) -> Result<(Thickness, Vec<OutlinePath>, Vec<RoundDrill>)> {
    let thickness =
        board.setup().and_then(|setup| setup.stackup().finished_thickness_nm).map_or(Thickness::NominalFallback, Thickness::SpecifiedFinishedNm);
    let outline = outline_paths(board, profile)?;
    let vias = board.vias().iter().map(|via| RoundDrill { center: board1_point(via.at), diameter_nm: via.drill_nm });
    let footprints = board.footprints().flat_map(|footprint| {
        let pads = footprint.pads.into_iter().filter_map(|pad| Some(RoundDrill { center: board1_point(pad.center), diameter_nm: pad.drill_nm? }));
        let holes =
            footprint.non_plated_holes.into_iter().map(|hole| RoundDrill { center: board1_point(hole.center), diameter_nm: hole.diameter_nm });
        pads.chain(holes)
    });
    let drills: Vec<_> = vias.chain(footprints).collect();
    Ok((thickness, outline, drills))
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
