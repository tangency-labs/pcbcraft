//! Opt-in desktop hooks for the `render3d` performance workload. Each hook runs the desktop 3D
//! view's own substrate, scene, component, cache and ray-trace paths on an immutable project,
//! without a window. Only the explicit viewport probe requests a GPU device.

mod viewport;

use super::{Mesh, Request, SceneInput, build_progressive};
use crate::{
    ViewId,
    render_workspace::{
        components::{Bodies, MeshCache},
        copper, gpu, raytrace,
    },
};
use pcbcraft_chrome::render_workspace::Visibility;
use pcbcraft_engine::{
    Project,
    board::view::{BoardTarget, BoardView},
    library::sources::Catalog,
};
use pcbcraft_geometry::substrate::BoardMesh;
use sha2::{Digest, Sha256};
use solidcraft_render::{ProductScene, job::CancelToken};
use std::{path::PathBuf, sync::Arc};

/// Where a new preview cache finds tessellated STEP models.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tessellation {
    /// An empty directory: every model is imported from its STEP bytes again.
    Cold,
    /// The directory earlier `Cached` builds filled, as when a project is reopened.
    Cached,
}

/// The display substrate the desktop view and the ray tracer start from.
pub(crate) struct Stock {
    mesh: BoardMesh,
    thickness_nm: i64,
}

impl Stock {
    /// The finished thickness the substrate was built with.
    pub(crate) fn thickness_nm(&self) -> i64 {
        self.thickness_nm
    }

    /// Substrate triangles before the scene adds copper, artwork and bodies.
    pub(crate) fn triangles(&self) -> usize {
        self.mesh.triangles.len()
    }
}

/// One complete desktop scene, as the worker hands it to the GPU upload.
pub(crate) struct Frame {
    mesh: Mesh,
}

impl Frame {
    /// Packed opaque vertex bytes: the size of the scene's GPU upload.
    pub(crate) fn upload_bytes(&self) -> usize {
        self.mesh.scene.tris.len()
    }

    /// SHA-256 of the packed vertex bytes, to compare scenes built through different caches.
    pub(crate) fn scene_sha256(&self) -> String {
        format!("{:x}", Sha256::digest(&self.mesh.scene.tris))
    }

    /// The component pass of this scene, or `None` when components were not built.
    pub(crate) fn bodies(&self) -> Option<BodySummary> {
        self.mesh.bodies.as_deref().map(BodySummary::of)
    }
}

/// Component triangles by side of the board, and placements left out at the triangle cap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BodySummary {
    pub(crate) triangles: usize,
    /// Triangles whose centroid lies above the board's mid-plane.
    pub(crate) above: usize,
    /// Triangles whose centroid lies below the board's mid-plane.
    pub(crate) below: usize,
    pub(crate) skipped: usize,
}

impl BodySummary {
    /// Count in the scene frame, which is centered on the substrate, so Z = 0 is mid-thickness.
    fn of(bodies: &Bodies) -> Self {
        let mut summary = Self { triangles: 0, above: 0, below: 0, skipped: bodies.skipped };
        bodies.visit(|[a, b, c], _, _| {
            summary.triangles += 1;
            let z = a.z + b.z + c.z;
            if z > 0.0 {
                summary.above += 1;
            } else if z < 0.0 {
                summary.below += 1;
            }
        });
        summary
    }
}

/// Component bodies rebuilt outside a preview cache.
pub(crate) struct Components(Bodies);

impl Components {
    pub(crate) fn summary(&self) -> BodySummary {
        BodySummary::of(&self.0)
    }
}

/// A pane's warm preview cache, reused for a rebuild after a change that keeps the revision.
pub(crate) struct Cache(Option<gpu::PreviewCache>);

/// The ray tracer's product scene for one board.
pub(crate) struct TraceScene(ProductScene);

impl TraceScene {
    pub(crate) fn triangles(&self) -> usize {
        self.0.meshes.iter().map(|mesh| mesh.mesh.triangles.len()).sum()
    }

    /// Whether any component mesh reached the ray tracer.
    pub(crate) fn has_components(&self) -> bool {
        self.0.meshes.iter().any(|mesh| mesh.name.starts_with("Components"))
    }
}

/// The request and inputs of one desktop 3D pane on a saved board, with every layer and
/// category shown. Tessellated models go to a private directory, never the user's cache.
pub(crate) struct Workload {
    input: SceneInput,
    request: Request,
    meshes: tempfile::TempDir,
    cold_builds: usize,
}

impl Workload {
    /// Use an empty library catalog, so only models embedded in the project are drawn.
    pub(crate) fn new(project: Arc<Project>, target: BoardTarget) -> Result<Self, String> {
        project.board_view(target).ok_or("fixture board target does not exist")?;
        let request = Request {
            view: ViewId(0),
            target,
            revision: 0,
            net_inspected: false,
            fill_generation: None,
            library_generation: 0,
            scene: 0,
            color_generation: 0,
            visible_layers: u128::MAX,
            visibility: Visibility::ALL,
        };
        let input = SceneInput { project, catalog: Arc::new(Catalog::default()), bodies: None, enclosure: None, fill: None, colors: Arc::default() };
        let meshes = tempfile::tempdir().map_err(|error| format!("mesh cache directory: {error}"))?;
        Ok(Self { input, request, meshes, cold_builds: 0 })
    }

    fn board(&self) -> Result<BoardView<'_>, String> {
        self.input.project.board_view(self.request.target).ok_or_else(|| "fixture board target does not exist".to_owned())
    }

    /// Build the display substrate with the desktop scene's chord tolerance.
    pub(crate) fn substrate(&self) -> Result<Stock, String> {
        let (mesh, thickness) = pcbcraft_board_solid::display_board(self.board()?, copper::CHORD_NM).map_err(|error| error.to_string())?;
        Ok(Stock { mesh, thickness_nm: thickness.nm() })
    }

    /// Open the view on a new preview cache, as a new pane or a reopened project does: build
    /// the substrate, the board passes and the component bodies, and pack the complete scene.
    pub(crate) fn first_frame(&mut self, tessellation: Tessellation) -> Result<(Frame, Cache), String> {
        let directory = self.directory(tessellation);
        let mut cache = gpu::PreviewCache::without_mesh_cache(&self.input.project, self.board()?, self.request.revision)?;
        cache.meshes = Some(MeshCache(directory));
        let mut cache = Some(cache);
        let mesh = build_progressive(&self.input, self.request, &mut cache, None)?;
        Ok((Frame { mesh }, Cache(cache)))
    }

    /// Rebuild on a warm cache after a color-only change: the board passes and the component
    /// bodies are reused, and the scene is packed again.
    pub(crate) fn rebuild(&self, cache: &mut Cache) -> Result<Frame, String> {
        let request = Request { color_generation: self.request.color_generation.wrapping_add(1), ..self.request };
        build_progressive(&self.input, request, &mut cache.0, None).map(|mesh| Frame { mesh })
    }

    /// Rebuild the bodies from an earlier build, as after a move and undo: each model's
    /// triangles are reused and only the placements are applied again.
    pub(crate) fn reuse_bodies(&self, stock: &Stock, previous: &Frame) -> Components {
        Components(Bodies::build(
            &self.input.project,
            Some(self.input.catalog.as_ref()),
            &stock.mesh,
            stock.thickness_nm,
            previous.mesh.bodies.as_deref(),
            None,
            |_| {},
        ))
    }

    /// Build the ray tracer's scene with the bodies of `frame`.
    pub(crate) fn trace_scene(&self, frame: &Frame) -> Result<TraceScene, String> {
        raytrace::build_scene(&self.input.project, self.request, None, &self.input.colors, frame.mesh.bodies.as_deref(), &CancelToken::default())
            .map(TraceScene)
    }

    /// Tessellated models stored for `Cached` builds.
    pub(crate) fn cached_tessellations(&self) -> usize {
        std::fs::read_dir(self.directory_path(Tessellation::Cached)).map_or(0, |entries| {
            entries.filter_map(Result::ok).filter(|entry| entry.path().extension().is_some_and(|extension| extension == "mesh")).count()
        })
    }

    /// Give each cold build a directory of its own, so no earlier build can warm it.
    fn directory(&mut self, tessellation: Tessellation) -> PathBuf {
        if tessellation == Tessellation::Cold {
            self.cold_builds += 1;
        }
        self.directory_path(tessellation)
    }

    fn directory_path(&self, tessellation: Tessellation) -> PathBuf {
        match tessellation {
            Tessellation::Cold => self.meshes.path().join(format!("cold-{}", self.cold_builds)),
            Tessellation::Cached => self.meshes.path().join("cached"),
        }
    }
}
