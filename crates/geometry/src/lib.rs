//! Planar regions, solid bodies and STEP (ISO 10303-21) exchange behind a kernel-neutral API.
//!
//! This crate is the boundary to the B-rep kernel. It is implemented with SolidCraft's
//! `solidcore` kernel and its `solidcore-ops`, `solidcore-record` and `solidcore-step` crates, at the
//! SolidCraft revision the workspace already pins, but no kernel type appears in its public API:
//! callers use kernel-neutral types such as [`Body`], [`BoundingBox`], [`Transform`], [`planar::Regions`] and
//! [`GeometryError`], so the kernel can be replaced without touching them. Lengths are whole nanometres; the kernel's millimetre floats stay inside.
//!
//! A guard runs every kernel operation. When a panic unwinds, the guard returns
//! [`ErrorCode::KernelInternal`] and leaves the caller's data unchanged. Dropping a [`Body`]
//! frees its kernel data outside the guard. Errors carry a stable snake_case code
//! ([`ErrorCode::as_str`]) for MCP and CLI replies.
//!
//! [`planar`] works on native and WebAssembly targets. Solid bodies and STEP are available
//! on native builds and on WebAssembly with the optional `wasm-kernel` feature. A browser
//! panic aborts by default, so the host isolates fallible planar calculations.
//!
//! `docs/design/geometry-kernel.md` records the kernel choice, its qualification and its known limits.
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

/// Whether this build includes the solid-body and STEP kernel.
pub const HAS_STEP_KERNEL: bool = cfg!(any(not(target_arch = "wasm32"), feature = "wasm-kernel"));

pub mod distance;
mod guard;
#[cfg(any(not(target_arch = "wasm32"), feature = "wasm-kernel"))]
mod kernel;
#[cfg(all(target_arch = "wasm32", not(feature = "wasm-kernel")))]
#[path = "kernel_unavailable.rs"]
mod kernel;
pub mod planar;
pub mod substrate;

use std::fmt;

use pcbcraft_units::{MAX_LENGTH_NM, NM_PER_MM};

/// Why a geometry operation failed, as a stable code.
///
/// The text of [`ErrorCode::as_str`] is part of the command contract: codes are never renamed or
/// reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    /// An argument is invalid or is refused by the kernel (`invalid_params`).
    InvalidParams,
    /// The model bytes are not a readable STEP exchange structure, or a solid in it is malformed
    /// (`model_unreadable`).
    ModelUnreadable,
    /// The model uses an entity or construct the reader does not support yet
    /// (`model_unsupported_entity`).
    ModelUnsupportedEntity,
    /// The kernel could not complete an operation, or the crash test was refused because panics
    /// abort (`operation_failed`).
    OperationFailed,
    /// The requested 3D/STEP operation is unavailable on this build (`kernel_unavailable`).
    KernelUnavailable,
    /// The kernel panicked; the panic was caught and nothing the caller owns changed
    /// (`kernel_internal`).
    KernelInternal,
}

impl ErrorCode {
    /// The code's stable snake_case name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidParams => "invalid_params",
            Self::ModelUnreadable => "model_unreadable",
            Self::ModelUnsupportedEntity => "model_unsupported_entity",
            Self::OperationFailed => "operation_failed",
            Self::KernelUnavailable => "kernel_unavailable",
            Self::KernelInternal => "kernel_internal",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A failed geometry operation: its stable code and a message for people and logs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeometryError {
    code: ErrorCode,
    message: String,
    size_limit: bool,
    openings: Vec<substrate::BoardPoint>,
}

impl GeometryError {
    /// An error with its code and a message that names the reason.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), size_limit: false, openings: Vec::new() }
    }

    /// An error caused by exceeding an internal planar segment or comparison limit.
    pub(crate) fn size_limit(code: ErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), size_limit: true, openings: Vec::new() }
    }

    /// The same error, naming the overlapping openings that caused it.
    #[cfg(any(not(target_arch = "wasm32"), feature = "wasm-kernel"))]
    pub(crate) fn with_openings(self, openings: Vec<substrate::BoardPoint>) -> Self {
        Self { openings, ..self }
    }

    /// The stable code clients branch on.
    pub fn code(&self) -> ErrorCode {
        self.code
    }

    /// The human-readable explanation. Its wording may change between releases.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Whether the operation stopped because an internal size or work limit was reached.
    pub fn is_size_limit(&self) -> bool {
        self.size_limit
    }

    /// The centres of overlapping drills and slots that the kernel cannot cut from a board, in
    /// the frame of the substrate's inputs. Empty when the refusal has another cause.
    pub fn openings(&self) -> &[substrate::BoardPoint] {
        &self.openings
    }
}

impl fmt::Display for GeometryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for GeometryError {}

/// The result of a geometry operation.
pub type Result<T> = std::result::Result<T, GeometryError>;

/// An axis-aligned box in nanometres: the least corner, then the greatest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BoundingBox {
    /// The least x, y and z.
    pub min_nm: [i64; 3],
    /// The greatest x, y and z.
    pub max_nm: [i64; 3],
}

impl BoundingBox {
    /// The largest difference between corresponding corner coordinates of `self` and `other`, in
    /// nanometres. Round-trip checks compare this with their tolerance.
    pub fn max_deviation_nm(&self, other: &BoundingBox) -> u64 {
        let corners = self.min_nm.iter().zip(&other.min_nm).chain(self.max_nm.iter().zip(&other.max_nm));
        corners.map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0)
    }

    /// The smallest box holding both `self` and `other`.
    pub fn union(&self, other: &BoundingBox) -> BoundingBox {
        let mut out = *self;
        for ((lo, hi), (other_lo, other_hi)) in out.min_nm.iter_mut().zip(out.max_nm.iter_mut()).zip(other.min_nm.iter().zip(&other.max_nm)) {
            *lo = (*lo).min(*other_lo);
            *hi = (*hi).max(*other_hi);
        }
        out
    }
}

/// An affine placement: a point `p` goes to `p.x·axes[0] + p.y·axes[1] + p.z·axes[2] +
/// translation`.
///
/// The axes are the images of the x, y and z unit vectors, as unitless ratios; the translation is
/// in nanometres. Placements read from a file may include rotations, reflections and non-uniform
/// scaling. A non-uniform scale or a shear accepted by [`Body::transformed`] turns the body's
/// surfaces into B-splines.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    /// The images of the x, y and z unit vectors.
    pub axes: [[f64; 3]; 3],
    /// Where the origin goes, in nanometres.
    pub translation_nm: [i64; 3],
}

impl Transform {
    /// The placement that leaves every point where it is.
    pub const IDENTITY: Transform = Transform { axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], translation_nm: [0; 3] };

    /// A move by `offset_nm` without turning.
    pub const fn translation(offset_nm: [i64; 3]) -> Transform {
        Transform { axes: Transform::IDENTITY.axes, translation_nm: offset_nm }
    }

    /// The kernel's affine matrix in millimetres: rows 0 to 2 the axes, row 3 the translation,
    /// the fourth column `(0, 0, 0, 1)`.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidParams`] for an axis that is not finite or a translation more than
    /// [`MAX_LENGTH_NM`] from zero.
    fn matrix_mm(&self) -> Result<[[f64; 4]; 4]> {
        if self.axes.iter().flatten().any(|v| !v.is_finite()) {
            return Err(GeometryError::new(ErrorCode::InvalidParams, "a transform axis is not finite"));
        }
        let t = point_mm(self.translation_nm)?;
        let [x, y, z] = self.axes;
        Ok([[x[0], x[1], x[2], 0.0], [y[0], y[1], y[2], 0.0], [z[0], z[1], z[2], 0.0], [t[0], t[1], t[2], 1.0]])
    }

    /// The placement of a kernel matrix in millimetres, laid out as [`Transform::matrix_mm`]
    /// gives it, or `None` when an entry is not finite or the translation lies more than
    /// [`MAX_LENGTH_NM`] from zero.
    fn from_matrix_mm(m: &[[f64; 4]; 4]) -> Option<Transform> {
        let [x, y, z, t] = m;
        let axes = [[x[0], x[1], x[2]], [y[0], y[1], y[2]], [z[0], z[1], z[2]]];
        if axes.iter().flatten().any(|v| !v.is_finite()) {
            return None;
        }
        Some(Transform { axes, translation_nm: point_nm([t[0], t[1], t[2]]).ok()? })
    }
}

/// A named solid (or sheet) held by the kernel.
///
/// A body is derived data: projects store the STEP bytes or the dimensions it was built from,
/// never the kernel's own representation, so a kernel change cannot break a saved file.
pub struct Body {
    name: String,
    solid: kernel::KernelBody,
    // Construction provenance, not a bound inferred from a display mesh.
    block: Option<BoundingBox>,
}

impl fmt::Debug for Body {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Body").field("name", &self.name).finish_non_exhaustive()
    }
}

impl Body {
    /// An axis-aligned rectangular block from its least corner and its edge lengths.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidParams`] when the name has an ASCII control character, a size is not
    /// positive or a coordinate lies more than [`MAX_LENGTH_NM`] from zero;
    /// [`ErrorCode::KernelUnavailable`] without a kernel; otherwise the kernel's failure.
    pub fn cuboid(name: impl Into<String>, origin_nm: [i64; 3], size_nm: [i64; 3]) -> Result<Body> {
        let name = name.into();
        check_name("body name", &name)?;
        if size_nm.iter().any(|&s| s <= 0) {
            return Err(GeometryError::new(ErrorCode::InvalidParams, "every cuboid size must be positive"));
        }
        let mut far = [0; 3];
        for ((f, o), s) in far.iter_mut().zip(origin_nm).zip(size_nm) {
            *f = o.checked_add(s).ok_or_else(|| GeometryError::new(ErrorCode::InvalidParams, "cuboid corner overflows"))?;
        }
        let origin = point_mm(origin_nm)?;
        point_mm(far)?;
        let size = point_mm(size_nm)?;
        let solid = kernel::cuboid(origin, size)?;
        Ok(Body { name, solid, block: Some(BoundingBox { min_nm: origin_nm, max_nm: far }) })
    }

    /// Planar material in the XY plane extruded straight up from `bottom_nm` to `top_nm`, with
    /// its line and arc boundaries kept exact. Overlapping regions are united first.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidParams`] when the name has an ASCII control character, there is no
    /// material, the heights are not increasing or one lies more than [`MAX_LENGTH_NM`] from
    /// zero; [`ErrorCode::KernelUnavailable`] without a kernel; otherwise the kernel's failure,
    /// for example for material pieces that touch at a single point.
    pub fn extruded(name: impl Into<String>, regions: &planar::Regions, bottom_nm: i64, top_nm: i64) -> Result<Body> {
        let name = name.into();
        check_name("body name", &name)?;
        if regions.is_empty() {
            return Err(GeometryError::new(ErrorCode::InvalidParams, "there is no material to extrude"));
        }
        if bottom_nm >= top_nm {
            return Err(GeometryError::new(ErrorCode::InvalidParams, "the extrusion top must lie above its bottom"));
        }
        let [_, _, bottom] = point_mm([0, 0, bottom_nm])?;
        let [_, _, top] = point_mm([0, 0, top_nm])?;
        let solid = kernel::extrude(regions, bottom, top)?;
        Ok(Body { name, solid, block: None })
    }

    /// The body's name: the STEP solid's own name, else its product's; empty when it has none.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The body's exact axis-aligned box, each coordinate rounded once to the nearest nanometre.
    /// The box bounds the exact curves and surfaces, not only the vertices.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::OperationFailed`] when the kernel has no finite box or it lies outside
    /// [`MAX_LENGTH_NM`]; [`ErrorCode::KernelInternal`] if a kernel panic unwinds.
    pub fn bounding_box(&self) -> Result<BoundingBox> {
        let (lo, hi) = kernel::bounds(&self.solid)?;
        Ok(BoundingBox { min_nm: point_nm(lo)?, max_nm: point_nm(hi)? })
    }

    /// Tessellate the body like [`substrate::tessellate`], refusing meshes above `max_triangles`
    /// before welding and polling `cancelled` between stages and vertex conversion batches
    /// (the single kernel `plan` and `welded` calls for this body complete before cancellation
    /// is observed). Returns `Ok(None)` when `cancelled` reports `true`.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidParams`] for an unsupported chord error in nanometres;
    /// [`ErrorCode::OperationFailed`] when the mesh exceeds `max_triangles` or cannot be
    /// tessellated completely; otherwise the kernel's failure.
    pub fn tessellate_bounded(&self, chord_nm: i64, max_triangles: usize, cancelled: &dyn Fn() -> bool) -> Result<Option<substrate::BoardMesh>> {
        if !(1..=MAX_LENGTH_NM).contains(&chord_nm) {
            return Err(GeometryError::new(ErrorCode::InvalidParams, "mesh chord tolerance must be positive and within the geometry range"));
        }
        if cancelled() {
            return Ok(None);
        }
        kernel::body_mesh_bounded(&self.solid, chord_nm, max_triangles, cancelled)
    }

    /// A copy of the body, with the same name, moved by `transform`. The body itself is
    /// unchanged.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidParams`] for an axis that is not finite, a translation more than
    /// [`MAX_LENGTH_NM`] from zero, or axes the kernel does not accept as a regular map (a
    /// flattening, or a scale too uneven to prove regular); otherwise the kernel's failure.
    pub fn transformed(&self, transform: &Transform) -> Result<Body> {
        let matrix = transform.matrix_mm()?;
        let solid = kernel::transformed(&self.solid, &matrix)?;
        let block = self.block.as_ref().and_then(|b| distance::placed_block(b, transform));
        Ok(Body { name: self.name.clone(), solid, block })
    }
}

/// A STEP solid item the reader did not turn into a [`Body`]; the rest of the file is still read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefusedItem {
    /// The item's entity instance number in the file (`#N`).
    pub entity: u64,
    /// Why, as a stable code.
    pub code: ErrorCode,
    /// Why, in words.
    pub message: String,
}

/// One use of a body in the file's world frame: an assembly that places a part twice gives two
/// placements of the same body.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    /// The body placed (index into [`StepRead::bodies`]).
    pub body: usize,
    /// Where it goes, from the body's own representation frame to the file's world frame.
    pub transform: Transform,
}

/// What [`read_step`] found: every body it read, in ascending entity-number order, where the
/// file places each, and every solid item it refused. For a file written by [`write_step`] the
/// body order is the order written.
#[derive(Debug, Default)]
pub struct StepRead {
    /// The bodies read, in ascending entity-number order, each in its own representation's frame.
    pub bodies: Vec<Body>,
    /// Millimetres per length unit of the file, as the reader applied it to each body: one entry
    /// for each of [`StepRead::bodies`], in the same order (1.0 for millimetres, 25.4 for inches).
    /// The unit is the one the body's representation context states. A body with no context, or
    /// a context with no usable length unit, is read as millimetres and gives 1.0, so 1.0 does
    /// not prove the file named a unit. Bodies, placements and boxes are already converted.
    pub length_units_mm: Vec<f64>,
    /// Every use of a body: those its product structure places, in the order the assembly tree
    /// lists them, then each body no product places, once and where it is.
    pub placements: Vec<Placement>,
    /// The solid items refused, with their reasons.
    pub refused: Vec<RefusedItem>,
}

impl StepRead {
    /// One body for each placement, moved into the file's world frame, in placement order.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidParams`] when a placement names no body of this read; otherwise the
    /// failures of [`Body::transformed`].
    pub fn placed_bodies(&self) -> Result<Vec<Body>> {
        self.placements.iter().map(|p| self.placed(p)).collect()
    }

    /// The box of every placed body in the file's world frame; `None` when nothing was read.
    /// Each body is moved before it is measured, so a turned body gives the box of its turned
    /// surfaces, not the turned box of the body.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidParams`] when a placement names no body of this read; otherwise the
    /// failures of [`Body::transformed`] and [`Body::bounding_box`].
    pub fn bounding_box(&self) -> Result<Option<BoundingBox>> {
        let mut out: Option<BoundingBox> = None;
        for placement in &self.placements {
            let b = self.placed(placement)?.bounding_box()?;
            out = Some(out.map_or(b, |o| o.union(&b)));
        }
        Ok(out)
    }

    /// The body `placement` names, moved by it.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::InvalidParams`] when the placement names no body of this read; otherwise the
    /// failures of [`Body::transformed`].
    fn placed(&self, placement: &Placement) -> Result<Body> {
        let body = self
            .bodies
            .get(placement.body)
            .ok_or_else(|| GeometryError::new(ErrorCode::InvalidParams, format!("placement of body {} out of range", placement.body)))?;
        body.transformed(&placement.transform)
    }
}

/// Optional per-read bounds enforced before B-rep decoding and placement expansion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StepReadLimits {
    /// Maximum number of solid items decoded from the file (`None` keeps the reader default).
    pub max_bodies: Option<usize>,
    /// Maximum number of placements expanded from the product structure (`None` keeps the reader
    /// default).
    pub max_placements: Option<usize>,
}

/// Reads the solids and surface models of a STEP file (AP203, AP214 or AP242) in the units its
/// representation context states. Each body stays in its own representation's frame;
/// [`StepRead::placements`] lists where the file's product structure (parts, assemblies and
/// their placements, mapped items) puts it, and [`StepRead::placed_bodies`] applies them.
///
/// A solid that cannot be read is listed in [`StepRead::refused`] and the others are still read.
/// Reading has no side effects.
///
/// # Errors
///
/// [`ErrorCode::ModelUnreadable`] when the bytes are not UTF-8 text or not an ISO 10303-21
/// exchange structure, its product structure is malformed (a cycle, a broken reference, nesting
/// deeper than 32 combined occurrence/mapping levels, an expansion past 100,000 placed bodies
/// or its work budget of 1,000,000 + 1,000 × parsed entity count steps, counted before it runs), or a placement is not finite or
/// moves a body more than [`MAX_LENGTH_NM`] from the origin;
/// [`ErrorCode::KernelUnavailable`] without a kernel;
/// [`ErrorCode::KernelInternal`] if a reader panic unwinds.
pub fn read_step(bytes: &[u8]) -> Result<StepRead> {
    read_step_impl(bytes, false)
}

/// Read display geometry, allowing fitted edge trims within the STEP reader's tolerance.
///
/// # Errors
/// As for [`read_step`]. Use that exact reader for further modelling and export.
pub fn read_step_preview(bytes: &[u8]) -> Result<StepRead> {
    read_step_impl(bytes, true)
}

/// Keep assembly placement and error handling identical for both readers.
fn read_step_impl(bytes: &[u8], preview: bool) -> Result<StepRead> {
    let text = std::str::from_utf8(bytes).map_err(|e| GeometryError::new(ErrorCode::ModelUnreadable, format!("STEP text is not UTF-8: {e}")))?;
    let read = kernel::read(text, preview)?;
    step_read_from_kernel(read)
}

/// Reads display geometry like [`read_step_preview`], enforcing `limits` before decoding B-reps
/// or expanding placements and polling `cancelled` between stages, entity batches, and bodies
/// (the single Part 21 parse and each body's B-rep decode complete before cancellation is
/// observed).
/// Returns `Ok(None)` when `cancelled` reports `true`.
///
/// Unlike the other readers, [`StepRead::refused`] also lists body and surface geometry of types
/// the reader recognises but cannot decode, such as a tessellated or extruded solid. Bare
/// surfaces and triangle sets are checked only as direct items or geometric set members in
/// non-construction representations in the product structure. Unknown types and products with
/// no local geometry are not listed. An empty refusal list does not certify completeness.
///
/// # Errors
///
/// Same as [`read_step`], plus [`ErrorCode::ModelUnreadable`] when the file exceeds
/// [`StepReadLimits::max_bodies`] or [`StepReadLimits::max_placements`].
pub fn read_step_bounded(bytes: &[u8], limits: StepReadLimits, cancelled: &dyn Fn() -> bool) -> Result<Option<StepRead>> {
    if cancelled() {
        return Ok(None);
    }
    let text = std::str::from_utf8(bytes).map_err(|e| GeometryError::new(ErrorCode::ModelUnreadable, format!("STEP text is not UTF-8: {e}")))?;
    let Some(read) = kernel::read_bounded(text, limits, cancelled)? else {
        return Ok(None);
    };
    if cancelled() {
        return Ok(None);
    }
    step_read_from_kernel(read).map(Some)
}

/// Convert the kernel's millimetre read output into nanometre [`StepRead`] values.
fn step_read_from_kernel(read: kernel::Read) -> Result<StepRead> {
    let bodies = read.bodies.into_iter().map(|(name, solid)| Body { name, solid, block: None }).collect();
    let placements = read
        .placements
        .iter()
        .map(|(body, matrix)| {
            let transform = Transform::from_matrix_mm(matrix)
                .ok_or_else(|| GeometryError::new(ErrorCode::ModelUnreadable, format!("the file places body {body} outside the supported range")))?;
            Ok(Placement { body: *body, transform })
        })
        .collect::<Result<_>>()?;
    Ok(StepRead { bodies, length_units_mm: read.length_units, placements, refused: read.refused })
}

/// Writes `bodies` as one part named `part_name` in an AP242 STEP file, exactly as the kernel
/// holds them, without colours. The output depends only on the input: the header carries no time
/// stamp, so writing the same bodies twice gives the same bytes. Body names are written
/// unchanged, including spaces, quotes, backslashes and non-ASCII characters. The part name is
/// written as given except that trailing `.step` suffixes and then trailing `.stp` suffixes
/// (in any case) are dropped, and a part name that is then empty or only spaces is written as
/// `Part`. A body with an empty name
/// reads back with its part's name.
///
/// # Errors
///
/// [`ErrorCode::InvalidParams`] when `bodies` is empty or the part name or a body name has an
/// ASCII control character, which STEP strings cannot carry; [`ErrorCode::OperationFailed`] when the
/// writer refuses a body; [`ErrorCode::KernelUnavailable`] without a kernel;
/// [`ErrorCode::KernelInternal`] if a kernel panic unwinds.
pub fn write_step(part_name: &str, bodies: &[Body]) -> Result<Vec<u8>> {
    if bodies.is_empty() {
        return Err(GeometryError::new(ErrorCode::InvalidParams, "there are no bodies to write"));
    }
    check_name("part name", part_name)?;
    for body in bodies {
        check_name("body name", &body.name)?;
    }
    let named: Vec<(&str, &kernel::KernelBody)> = bodies.iter().map(|b| (b.name.as_str(), &b.solid)).collect();
    kernel::write(part_name, &named).map(String::into_bytes)
}

/// One part of a STEP assembly: its product name and its bodies, in the part's own frame.
#[derive(Clone, Copy, Debug)]
pub struct AssemblyPart<'a> {
    /// The part's product name.
    pub name: &'a str,
    /// The part's bodies, written once however often the part is placed.
    pub bodies: &'a [&'a Body],
}

/// One placement of a part in a STEP assembly.
#[derive(Clone, Copy, Debug)]
pub struct Occurrence<'a> {
    /// The part placed (index into the parts given to [`write_step_assembly`]).
    pub part: usize,
    /// The occurrence's name.
    pub name: &'a str,
    /// Where the part goes in the assembly: a rotation and a translation only.
    pub transform: Transform,
}

/// Writes an AP242 STEP assembly named `name`: one product per part, holding its bodies, and one
/// next-assembly-usage occurrence per entry of `occurrences`, in the order given. A part placed
/// twice is written once. Parts no occurrence places are not written. As with [`write_step`],
/// the header carries no time stamp, so the same input always gives the same bytes, and
/// [`read_step`] returns one placement per body per occurrence.
///
/// # Errors
///
/// [`ErrorCode::InvalidParams`] when there is no occurrence, an occurrence names no part, a part
/// has no body, a name has an ASCII control character, or a placement is not a rotation and a
/// translation; [`ErrorCode::OperationFailed`] when the writer refuses a body;
/// [`ErrorCode::KernelUnavailable`] without a kernel; [`ErrorCode::KernelInternal`] if a kernel
/// panic unwinds.
pub fn write_step_assembly(name: &str, parts: &[AssemblyPart<'_>], occurrences: &[Occurrence<'_>]) -> Result<Vec<u8>> {
    if occurrences.is_empty() {
        return Err(GeometryError::new(ErrorCode::InvalidParams, "there are no occurrences to write"));
    }
    check_name("assembly name", name)?;
    for part in parts {
        if part.bodies.is_empty() {
            return Err(GeometryError::new(ErrorCode::InvalidParams, format!("part {:?} has no bodies", part.name)));
        }
        check_name("part name", part.name)?;
        for body in part.bodies {
            check_name("body name", &body.name)?;
        }
    }
    let mut placed = Vec::with_capacity(occurrences.len());
    for occurrence in occurrences {
        if occurrence.part >= parts.len() {
            return Err(GeometryError::new(ErrorCode::InvalidParams, format!("occurrence {:?} names no part", occurrence.name)));
        }
        check_name("occurrence name", occurrence.name)?;
        placed.push((occurrence.part, occurrence.transform.matrix_mm()?, occurrence.name));
    }
    let named: Vec<(&str, Vec<(&str, &kernel::KernelBody)>)> =
        parts.iter().map(|part| (part.name, part.bodies.iter().map(|b| (b.name.as_str(), &b.solid)).collect())).collect();
    kernel::write_assembly(name, &named, &placed).map(String::into_bytes)
}

/// Exercises the kernel panic guard when panics unwind. This diagnostic changes no body.
///
/// # Errors
///
/// Always returns an error: [`ErrorCode::KernelInternal`] for a caught unwinding panic,
/// [`ErrorCode::OperationFailed`] without invoking the kernel when panics abort (the default on
/// `wasm32`), or [`ErrorCode::KernelUnavailable`] if this build has no kernel.
pub fn kernel_crash_test() -> Result<()> {
    kernel::crash_test()
}

/// Refuses a name that STEP cannot carry unchanged: its strings have no ASCII control characters
/// (ISO 10303-21 allows only printable characters in a string), and the writer would drop them.
fn check_name(what: &str, name: &str) -> Result<()> {
    if name.chars().any(|c| c.is_ascii_control()) {
        return Err(GeometryError::new(ErrorCode::InvalidParams, format!("the {what} has a control character")));
    }
    Ok(())
}

/// A point in nanometres as the kernel's millimetres.
///
/// # Errors
///
/// [`ErrorCode::InvalidParams`] for a coordinate more than [`MAX_LENGTH_NM`] from zero.
fn point_mm(nm: [i64; 3]) -> Result<[f64; 3]> {
    if nm.iter().any(|v| v.unsigned_abs() > MAX_LENGTH_NM.unsigned_abs()) {
        return Err(GeometryError::new(ErrorCode::InvalidParams, "a coordinate lies outside the supported range"));
    }
    // Every value within MAX_LENGTH_NM is exact in f64, so the division rounds once.
    Ok(nm.map(|v| v as f64 / NM_PER_MM as f64))
}

/// A point in the kernel's millimetres as nanometres, each coordinate rounded once.
///
/// # Errors
///
/// [`ErrorCode::OperationFailed`] for a coordinate that is not finite or lies more than
/// [`MAX_LENGTH_NM`] from zero.
fn point_nm(mm: [f64; 3]) -> Result<[i64; 3]> {
    let mut out = [0; 3];
    for (o, v) in out.iter_mut().zip(mm) {
        let nm = (v * NM_PER_MM as f64).round();
        if !nm.is_finite() || nm.abs() > MAX_LENGTH_NM as f64 {
            return Err(GeometryError::new(ErrorCode::OperationFailed, "the kernel gave a coordinate outside the supported range"));
        }
        *o = nm as i64;
    }
    Ok(out)
}

// Two attributes, not cfg(all(..)): Clippy treats a module as test code only under a plain
// #[cfg(test)], and the test-only lint allowances depend on it.
#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests;
#[cfg(test)]
#[cfg(all(target_arch = "wasm32", not(feature = "wasm-kernel")))]
mod wasm_tests;
