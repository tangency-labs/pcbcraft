//! The 3D and STEP boundary on wasm32 when the optional kernel feature is disabled.
//! Operations that reach it return [`ErrorCode::KernelUnavailable`].

use std::collections::BTreeSet;

use crate::substrate::{BoardMesh, DepthDrill, Recess, Region, RoundDrill, SlotDrill};
use crate::{ErrorCode, GeometryError, RefusedItem, Result};

/// No body can be made without a kernel.
pub(crate) enum KernelBody {}

/// The `kernel_unavailable` error for the operation `what`.
fn unavailable(what: &str) -> GeometryError {
    GeometryError::new(ErrorCode::KernelUnavailable, format!("{what}: this build has no 3D/STEP kernel"))
}

/// No block can be made: always `kernel_unavailable`.
pub(crate) fn cuboid(_origin: [f64; 3], _size: [f64; 3]) -> Result<KernelBody> {
    Err(unavailable("cuboid"))
}

/// Valid geometry still cannot produce a substrate without a kernel.
pub(crate) fn substrate(_regions: &[Region], _drills: BTreeSet<RoundDrill>, _slots: &[SlotDrill], _thickness_nm: i64) -> Result<KernelBody> {
    Err(unavailable("build board substrate"))
}

/// Planar material cannot be extruded without a kernel.
pub(crate) fn extrude(_regions: &crate::planar::Regions, _bottom: f64, _top: f64) -> Result<KernelBody> {
    Err(unavailable("extrude planar material"))
}

pub(crate) fn cut_recesses(body: KernelBody, _recesses: &[Recess], _thickness_nm: i64) -> Result<KernelBody> {
    match body {}
}

/// Never called, since no [`KernelBody`] exists.
pub(crate) fn cut_depth_drills(body: KernelBody, _holes: &[DepthDrill], _thickness_nm: i64) -> Result<KernelBody> {
    match body {}
}

/// Never called, since no [`KernelBody`] exists.
pub(crate) fn substrate_mesh(body: &KernelBody, _chord_nm: i64) -> Result<BoardMesh> {
    match *body {}
}

/// Never called, since no [`KernelBody`] exists.
pub(crate) fn body_mesh_bounded(
    body: &KernelBody,
    _chord_nm: i64,
    _max_triangles: usize,
    _cancelled: &dyn Fn() -> bool,
) -> Result<Option<BoardMesh>> {
    match *body {}
}

/// Never called, since no [`KernelBody`] exists.
pub(crate) fn bounds(body: &KernelBody) -> Result<([f64; 3], [f64; 3])> {
    match *body {}
}

/// Never called, since no [`KernelBody`] exists.
pub(crate) fn transformed(body: &KernelBody, _matrix: &[[f64; 4]; 4]) -> Result<KernelBody> {
    match *body {}
}

/// Never reached with a body, since none exists: always `kernel_unavailable`.
pub(crate) fn write(_part_name: &str, _bodies: &[(&str, &KernelBody)]) -> Result<String> {
    Err(unavailable("STEP write"))
}

/// Never reached with a body, since none exists: always `kernel_unavailable`.
pub(crate) fn write_assembly(
    _name: &str,
    _parts: &[(&str, Vec<(&str, &KernelBody)>)],
    _occurrences: &[(usize, [[f64; 4]; 4], &str)],
) -> Result<String> {
    Err(unavailable("STEP write"))
}

/// What a file holds: its named bodies, their placements and the solid items refused. Never
/// built without a kernel.
#[allow(dead_code)]
pub(crate) struct Read {
    pub(crate) bodies: Vec<(String, KernelBody)>,
    pub(crate) length_units: Vec<f64>,
    pub(crate) placements: Vec<(usize, [[f64; 4]; 4])>,
    pub(crate) refused: Vec<RefusedItem>,
}

/// No STEP text can be read: always `kernel_unavailable`.
pub(crate) fn read(_text: &str, _preview: bool) -> Result<Read> {
    Err(unavailable("STEP read"))
}

/// No STEP text can be read: always `kernel_unavailable`.
pub(crate) fn read_bounded(_text: &str, _limits: crate::StepReadLimits, _cancelled: &dyn Fn() -> bool) -> Result<Option<Read>> {
    Err(unavailable("STEP read"))
}

/// No kernel to crash: always `kernel_unavailable`.
pub(crate) fn crash_test() -> Result<()> {
    Err(unavailable("crash test"))
}

/// A kernel-free build cannot construct a body to tessellate.
pub(crate) fn colored_mesh(body: &KernelBody, _chord_nm: i64) -> Result<crate::substrate::ColoredMesh> {
    match *body {}
}
