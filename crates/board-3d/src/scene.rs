//! The derived content of a 3D board view: tessellated bodies in the board/1 frame.

use pcbcraft_board_solid::{BoardSolid, Thickness};
use pcbcraft_engine::board::view::{BoardTarget, BoardView};
use pcbcraft_geometry::{BoundingBox, substrate::BoardMesh};

use crate::Error;

/// The base colour of the bare substrate before shading.
pub const SUBSTRATE_COLOR: [u8; 3] = [196, 176, 110];
/// The finest display chord, in nanometres. Coarser than an editing tolerance on purpose so
/// round openings render smoothly without generating machining-grade triangle counts.
pub const DISPLAY_CHORD_NM: i64 = 10_000;

/// One tessellated body and the colour it is drawn in.
#[derive(Debug)]
pub struct SceneBody {
    /// The body's name, as the kernel reports it.
    pub name: String,
    /// The base colour before shading.
    pub color: [u8; 3],
    /// Triangles in the board/1 frame, in nanometres.
    pub mesh: BoardMesh,
}

/// A disposable scene for one addressed board revision. Rebuild it after an edit; it is never
/// stored in the project, its history or a saved file.
#[derive(Debug)]
pub struct Scene {
    target: BoardTarget,
    thickness: Thickness,
    bodies: Vec<SceneBody>,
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
        let body = SceneBody { name: solid.body.name().to_owned(), color: SUBSTRATE_COLOR, mesh };
        Ok(Self { target: solid.target, thickness: solid.thickness, bodies: vec![body], bounds })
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

    /// The exact box of every body before tessellation, which named views frame.
    pub fn bounds(&self) -> BoundingBox {
        self.bounds
    }

    /// The number of triangles drawn for one frame.
    pub fn triangle_count(&self) -> usize {
        self.bodies.iter().map(|body| body.mesh.triangles.len()).sum()
    }
}
