//! The derived content of a 3D board view: tessellated bodies in the board/1 frame.

use pcbcraft_board_solid::{BoardSolid, Thickness, round_drills};
use pcbcraft_engine::board::view::{BoardTarget, BoardView};
use pcbcraft_geometry::{BoundingBox, substrate::BoardMesh};

use crate::Error;

/// The base colour of the bare substrate before shading.
pub const SUBSTRATE_COLOR: [u8; 3] = [196, 176, 110];
/// The finest display chord, in nanometres. Coarser than an editing tolerance on purpose: a
/// 3 mm hole still shows as a smooth circle, and large boards stay quick to draw.
pub const DISPLAY_CHORD_NM: i64 = 10_000;

/// What a body in the scene stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyKind {
    /// The bare board substrate.
    Substrate,
    /// A part body on one side of the board.
    Part,
}

/// One tessellated body and the colour it is drawn in.
#[derive(Debug)]
pub struct SceneBody {
    /// The body's name, as the kernel reports it.
    pub name: String,
    /// What the body stands for.
    pub kind: BodyKind,
    /// The base colour before shading.
    pub color: [u8; 3],
    /// Triangles in the board/1 frame, in nanometres.
    pub mesh: BoardMesh,
}

/// A round through hole of the board, at its exact centre before tessellation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hole {
    /// The centre on the finished top surface, in the board/1 frame: Z is 0.
    pub center_nm: [i64; 3],
    /// The finished drill diameter.
    pub diameter_nm: i64,
}

/// A disposable scene for one addressed board revision. Rebuild it after an edit; it is never
/// stored in the project, its history or a saved file.
#[derive(Debug)]
pub struct Scene {
    target: BoardTarget,
    thickness: Thickness,
    bodies: Vec<SceneBody>,
    holes: Vec<Hole>,
    bounds: BoundingBox,
}

impl Scene {
    /// Build the scene of an explicitly addressed board: today the substrate solid from
    /// [`BoardSolid::build`]. An invalid outline or a build without the solid kernel is
    /// returned as an error, and nothing in the project changes.
    pub fn board(board: BoardView<'_>) -> Result<Self, Error> {
        let solid = BoardSolid::build(board)?;
        let bounds = solid.body.bounding_box()?;
        let extent = (0..3).map(|i| bounds.max_nm[i].saturating_sub(bounds.min_nm[i])).max().unwrap_or(0);
        // The kernel refuses a chord finer than a millionth of the body's largest extent.
        let chord = DISPLAY_CHORD_NM.max(extent / 1_000_000 + 1);
        let mesh = pcbcraft_geometry::substrate::tessellate(&solid.body, chord)?;
        let body = SceneBody { name: solid.body.name().to_owned(), kind: BodyKind::Substrate, color: SUBSTRATE_COLOR, mesh };
        let holes = round_drills(board)
            .into_iter()
            .map(|drill| Hole { center_nm: [drill.center.0[0], drill.center.0[1], 0], diameter_nm: drill.diameter_nm })
            .collect();
        Ok(Self { target: solid.target, thickness: solid.thickness, bodies: vec![body], holes, bounds })
    }

    /// Add a body drawn after the others, such as a part body, and grow the bounds that named
    /// views frame to include its vertices.
    pub fn with_body(mut self, body: SceneBody) -> Self {
        for point in &body.mesh.positions_nm {
            for (axis, value) in point.iter().enumerate() {
                self.bounds.min_nm[axis] = self.bounds.min_nm[axis].min(*value);
                self.bounds.max_nm[axis] = self.bounds.max_nm[axis].max(*value);
            }
        }
        self.bodies.push(body);
        self
    }

    /// The board this scene shows.
    pub fn target(&self) -> BoardTarget {
        self.target
    }

    /// The substrate thickness and whether it is the declared value or the nominal fallback,
    /// which every view and report must label as nominal.
    pub fn thickness(&self) -> Thickness {
        self.thickness
    }

    /// Every body, in drawing order.
    pub fn bodies(&self) -> &[SceneBody] {
        &self.bodies
    }

    /// The board's round through holes at their exact centres, which measurements snap to.
    pub fn holes(&self) -> &[Hole] {
        &self.holes
    }

    /// The exact box of every body before tessellation, which named views frame.
    pub fn bounds(&self) -> BoundingBox {
        self.bounds
    }

    /// The number of triangles drawn for one frame.
    pub fn triangle_count(&self) -> usize {
        self.bodies.iter().map(|body| body.mesh.triangles.len()).sum()
    }
}
