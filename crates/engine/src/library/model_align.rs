//! 3D model alignment helpers (`model.align_face`, `model.align_two_points`, `model.align_auto`).
//!
//! Each helper computes a canonical [`Alignment`] (`offset` in whole nanometres within
//! `±MAX_ORIGIN_OFFSET_NM`, `rotation_mdeg` in whole millidegrees `0..360_000` with intrinsic
//! `Rx · Ry · Rz` order) and either returns it without editing (`dry_run: true`) or writes it
//! to a detached editor draft returned to the caller (`dry_run: false`). Project pins never change.
//! Read-only sessions refuse all three commands with `ErrorCode::OutOfScope`.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use pcbcraft_geometry::Transform;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    Command, CommandError, Param, ParamKind, Project, Session,
    board::{
        Footprint,
        definition::{CopperBinding, FootprintDefinition, RectPad},
        footprint_assets::default_step,
        model_pose::{model_to_footprint_transform, source_frame_transform, transform_to_json},
    },
    library::{
        parts::{Alignment, FULL_TURN_MDEG, MAX_ORIGIN_OFFSET_NM, ModelBinding, PointNm, Redistribution, Reference, RotationMdeg, SourceFrame},
        sources::{Catalog, ModelAssetError},
    },
    part_instances::model_storage::ModelMode,
    persistence::assets,
};

/// Seat a chosen planar face of a 3D model onto the board seating plane (`Z = 0` by default).
pub const ALIGN_FACE: &str = "model.align_face";
/// Register two points on a 3D model onto two target points or pads in the footprint's model frame.
pub const ALIGN_TWO_POINTS: &str = "model.align_two_points";
/// Automatically seat, center and orient a 3D model onto a footprint from bounds or STEP geometry.
pub const ALIGN_AUTO: &str = "model.align_auto";

/// Default length-mismatch tolerance for `model.align_two_points` (0.05 mm = 50,000 nm).
pub const DEFAULT_TWO_POINT_TOLERANCE_NM: i64 = 50_000;

/// Shared command descriptors for the three 3D model alignment helpers.
pub(crate) const COMMANDS: [Command; 3] = [
    Command {
        id: ALIGN_FACE,
        title: "Align Model Face",
        summary: "Align a 3D model face onto the board seating plane. Supports model_min_z, model_max_z, or pick(normal), dry_run preview, and application to a returned editor draft.",
        params: &[
            Param { required: false, ..crate::BOARD },
            Param {
                name: "footprint",
                required: false,
                summary: "Placed footprint ID to align (required unless dry_run is true)",
                kind: ParamKind::FootprintId,
            },
            Param {
                name: "face",
                required: false,
                summary: "Face selector: model_min_z, model_max_z, or {pick: [nx, ny, nz]}",
                kind: ParamKind::ModelAlignFace,
            },
            Param {
                name: "point_nm",
                required: false,
                summary: "A 3D point on the chosen face in nanometres ({x_nm, y_nm, z_nm})",
                kind: ParamKind::ModelPoint3d,
            },
            Param {
                name: "normal",
                required: false,
                summary: "Non-zero outward normal vector [nx, ny, nz] of the chosen face",
                kind: ParamKind::ModelVector3,
            },
            Param {
                name: "model_bounds",
                required: false,
                summary: "Optional explicit model 3D bounding box {min_nm, max_nm} in nanometres",
                kind: ParamKind::ModelBounds3d,
            },
            Param {
                name: "source_frame",
                required: false,
                summary: "Optional model record source_frame applied before alignment",
                kind: ParamKind::ModelSourceFrame,
            },
            Param {
                name: "target_normal",
                required: false,
                summary: "Target outward normal [nx, ny, nz] in the footprint model frame (default [0, 0, -1])",
                kind: ParamKind::ModelVector3,
            },
            Param {
                name: "target_z_nm",
                required: false,
                summary: "Target seating plane Z in nanometres (default 0)",
                kind: ParamKind::ModelOffsetAxisNm,
            },
            Param {
                name: "target_point_nm",
                required: false,
                summary: "Optional full 3D target point in nanometres (aligns X, Y and Z instead of Z only)",
                kind: ParamKind::ModelPoint3d,
            },
            Param {
                name: "in_plane_rotation_mdeg",
                required: false,
                summary: "Spin about the inward target axis (+Z by default) in whole millidegrees (0..359999)",
                kind: ParamKind::ModelAngleMdeg,
            },
            Param { name: "dry_run", required: false, summary: "When true, compute and return the alignment without editing", kind: ParamKind::Flag },
            Param { required: false, ..crate::EXPECTED_REVISION },
        ],
    },
    Command {
        id: ALIGN_TWO_POINTS,
        title: "Align Model Two Points",
        summary: "Align a 3D model by matching two points to two targets. Maps model_points onto pads or target_points, refuses span mismatch beyond tolerance_nm (default 0.05 mm), and returns an edited draft unless dry_run is true.",
        params: &[
            Param { required: false, ..crate::BOARD },
            Param {
                name: "footprint",
                required: false,
                summary: "Placed footprint ID to align (required unless dry_run is true)",
                kind: ParamKind::FootprintId,
            },
            Param {
                name: "model_points",
                required: true,
                summary: "Two distinct 3D points on the model in nanometres",
                kind: ParamKind::ModelPoint3dPair,
            },
            Param {
                name: "target_points",
                required: false,
                summary: "Two distinct corresponding target points in the footprint model frame in nanometres",
                kind: ParamKind::ModelPoint3dPair,
            },
            Param {
                name: "pads",
                required: false,
                summary: "Two distinct pad numbers on the addressed footprint to align against",
                kind: ParamKind::ModelPadPair,
            },
            Param {
                name: "tolerance_nm",
                required: false,
                summary: "Maximum allowed span difference in nanometres (default 50000 = 0.05 mm)",
                kind: ParamKind::ModelToleranceNm,
            },
            Param {
                name: "source_frame",
                required: false,
                summary: "Optional model record source_frame applied to model_points before alignment",
                kind: ParamKind::ModelSourceFrame,
            },
            Param {
                name: "anchor",
                required: false,
                summary: "How residual mismatch within tolerance is distributed: midpoint (default) or first",
                kind: ParamKind::ModelAlignAnchor,
            },
            Param { name: "dry_run", required: false, summary: "When true, compute and return the alignment without editing", kind: ParamKind::Flag },
            Param { required: false, ..crate::EXPECTED_REVISION },
        ],
    },
    Command {
        id: ALIGN_AUTO,
        title: "Auto-Align Model",
        summary: "Auto-align a 3D model onto a footprint's pad bounds. Seats the lowest face on Z = 0, centers XY on the pad box, and returns an edited draft unless dry_run is true.",
        params: &[
            Param { required: false, ..crate::BOARD },
            Param {
                name: "footprint",
                required: false,
                summary: "Placed footprint ID on the open board (required unless dry_run is true)",
                kind: ParamKind::FootprintId,
            },
            Param {
                name: "model",
                required: false,
                summary: "Optional exact model record reference ({library, id, revision}) to read STEP bounds from",
                kind: ParamKind::ModelReference,
            },
            Param {
                name: "model_bounds",
                required: false,
                summary: "Optional explicit model 3D bounding box {min_nm, max_nm} in nanometres",
                kind: ParamKind::ModelBounds3d,
            },
            Param {
                name: "footprint_bounds",
                required: false,
                summary: "Optional explicit footprint XY bounds {min_x_nm, max_x_nm, min_y_nm, max_y_nm} in the footprint model frame",
                kind: ParamKind::ModelFootprintBounds,
            },
            Param {
                name: "source_frame",
                required: false,
                summary: "Optional model record source_frame applied before alignment",
                kind: ParamKind::ModelSourceFrame,
            },
            Param {
                name: "model_pin1_nm",
                required: false,
                summary: "Optional pin-1 landmark point on the model in nanometres for polarity selection",
                kind: ParamKind::ModelPoint3d,
            },
            Param {
                name: "footprint_pin1_nm",
                required: false,
                summary: "Optional pin-1 target XY point {x_nm, y_nm} in the footprint model frame",
                kind: ParamKind::ModelPoint2d,
            },
            Param {
                name: "target_z_nm",
                required: false,
                summary: "Target seating plane Z in nanometres (default 0)",
                kind: ParamKind::ModelOffsetAxisNm,
            },
            Param { name: "dry_run", required: false, summary: "When true, compute and return the alignment without editing", kind: ParamKind::Flag },
            Param { required: false, ..crate::EXPECTED_REVISION },
        ],
    },
];

/// JSON schema for `face`: `"model_min_z"`, `"model_max_z"`, or `{"pick": [nx, ny, nz]}`.
pub(crate) fn face_schema() -> Value {
    json!({
        "oneOf": [
            {"type": "string", "enum": ["model_min_z", "model_max_z"]},
            {
                "type": "object",
                "additionalProperties": false,
                "required": ["pick"],
                "properties": {"pick": vector3_schema()}
            }
        ]
    })
}

/// JSON schema for a pair of pad numbers `[pad_a, pad_b]`.
pub(crate) fn pad_pair_schema() -> Value {
    json!({"type": "array", "minItems": 2, "maxItems": 2, "items": {"type": "string", "minLength": 1, "maxLength": 64}})
}

/// JSON schema for a non-negative length tolerance in nanometres (`0..=100 mm`).
pub(crate) fn tolerance_nm_schema() -> Value {
    json!({"type": "integer", "minimum": 0, "maximum": MAX_ORIGIN_OFFSET_NM})
}

/// JSON schema for a 3D nanometre point within `±MAX_ORIGIN_OFFSET_NM`.
pub(crate) fn point3d_schema() -> Value {
    let axis = axis_nm_schema();
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["x_nm", "y_nm", "z_nm"],
        "properties": {"x_nm": axis, "y_nm": axis, "z_nm": axis}
    })
}

/// JSON schema for a 2D nanometre point within `±MAX_ORIGIN_OFFSET_NM`.
pub(crate) fn point2d_schema() -> Value {
    let axis = axis_nm_schema();
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["x_nm", "y_nm"],
        "properties": {"x_nm": axis, "y_nm": axis}
    })
}

/// JSON schema for one bounded nanometre axis (`±100 mm`).
pub(crate) fn axis_nm_schema() -> Value {
    json!({"type": "integer", "minimum": -MAX_ORIGIN_OFFSET_NM, "maximum": MAX_ORIGIN_OFFSET_NM})
}

/// JSON schema for a 3D numeric vector `[nx, ny, nz]`.
pub(crate) fn vector3_schema() -> Value {
    json!({"type": "array", "minItems": 3, "maxItems": 3, "items": {"type": "number"}})
}

/// JSON schema for a pair of 3D nanometre points.
pub(crate) fn point3d_pair_schema() -> Value {
    json!({"type": "array", "minItems": 2, "maxItems": 2, "items": point3d_schema()})
}

/// JSON schema for an optional canonical `SourceFrame`.
pub(crate) fn source_frame_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "up_axis": {"type": "string", "enum": ["y"]},
            "origin_offset": point3d_schema()
        }
    })
}

/// JSON schema for a 3D bounding box `{min_nm, max_nm}`.
pub(crate) fn bounds3d_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["min_nm", "max_nm"],
        "properties": {"min_nm": point3d_schema(), "max_nm": point3d_schema()}
    })
}

/// JSON schema for 2D footprint bounds `{min_x_nm, max_x_nm, min_y_nm, max_y_nm}`.
pub(crate) fn footprint_bounds_schema() -> Value {
    let axis = axis_nm_schema();
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["min_x_nm", "max_x_nm", "min_y_nm", "max_y_nm"],
        "properties": {"min_x_nm": axis, "max_x_nm": axis, "min_y_nm": axis, "max_y_nm": axis}
    })
}

/// JSON schema for an exact model record reference `{library, id, revision}`.
pub(crate) fn model_reference_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["library", "id", "revision"],
        "properties": {
            "library": {"type": "string", "minLength": 1, "maxLength": 64},
            "id": {"type": "string", "minLength": 1, "maxLength": 64},
            "revision": {"type": "integer", "minimum": 1}
        }
    })
}

pub(crate) fn valid_face(value: &Value) -> bool {
    if matches!(value.as_str(), Some("model_min_z" | "model_max_z")) {
        return true;
    }
    value.as_object().is_some_and(|obj| obj.len() == 1 && obj.get("pick").is_some_and(valid_vector3))
}

pub(crate) fn valid_pad_pair(value: &Value) -> bool {
    value.as_array().is_some_and(|items| items.len() == 2 && items.iter().all(|v| v.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 64)))
}

pub(crate) fn valid_point3d(value: &Value) -> bool {
    serde_json::from_value::<PointNm>(value.clone())
        .is_ok_and(|p| [p.x_nm, p.y_nm, p.z_nm].iter().all(|v| (-MAX_ORIGIN_OFFSET_NM..=MAX_ORIGIN_OFFSET_NM).contains(v)))
}

pub(crate) fn valid_point2d(value: &Value) -> bool {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Point2d {
        x_nm: i64,
        y_nm: i64,
    }
    serde_json::from_value::<Point2d>(value.clone())
        .is_ok_and(|p| [p.x_nm, p.y_nm].iter().all(|v| (-MAX_ORIGIN_OFFSET_NM..=MAX_ORIGIN_OFFSET_NM).contains(v)))
}

pub(crate) fn valid_vector3(value: &Value) -> bool {
    serde_json::from_value::<[f64; 3]>(value.clone()).is_ok_and(|v| v.iter().all(|x| x.is_finite()))
}

pub(crate) fn valid_point3d_pair(value: &Value) -> bool {
    value.as_array().is_some_and(|items| items.len() == 2 && items.iter().all(valid_point3d))
}

pub(crate) fn valid_source_frame(value: &Value) -> bool {
    serde_json::from_value::<SourceFrame>(value.clone()).is_ok_and(|sf| {
        if sf.up_axis.is_none() && sf.origin_offset.is_none() {
            return false;
        }
        sf.origin_offset.is_none_or(|o| {
            let axes = [o.x_nm, o.y_nm, o.z_nm];
            axes != [0, 0, 0] && axes.iter().all(|v| (-MAX_ORIGIN_OFFSET_NM..=MAX_ORIGIN_OFFSET_NM).contains(v))
        })
    })
}

pub(crate) fn valid_bounds3d(value: &Value) -> bool {
    serde_json::from_value::<Bounds3d>(value.clone()).is_ok_and(|b| {
        let valid_axis = |v: i64| (-MAX_ORIGIN_OFFSET_NM..=MAX_ORIGIN_OFFSET_NM).contains(&v);
        valid_axis(b.min_nm.x_nm)
            && valid_axis(b.min_nm.y_nm)
            && valid_axis(b.min_nm.z_nm)
            && valid_axis(b.max_nm.x_nm)
            && valid_axis(b.max_nm.y_nm)
            && valid_axis(b.max_nm.z_nm)
            && b.min_nm.x_nm <= b.max_nm.x_nm
            && b.min_nm.y_nm <= b.max_nm.y_nm
            && b.min_nm.z_nm <= b.max_nm.z_nm
    })
}

pub(crate) fn valid_footprint_bounds(value: &Value) -> bool {
    serde_json::from_value::<FootprintBounds>(value.clone()).is_ok_and(|b| {
        let valid_axis = |v: i64| (-MAX_ORIGIN_OFFSET_NM..=MAX_ORIGIN_OFFSET_NM).contains(&v);
        valid_axis(b.min_x_nm)
            && valid_axis(b.max_x_nm)
            && valid_axis(b.min_y_nm)
            && valid_axis(b.max_y_nm)
            && b.min_x_nm <= b.max_x_nm
            && b.min_y_nm <= b.max_y_nm
    })
}

pub(crate) fn valid_model_reference(value: &Value) -> bool {
    serde_json::from_value::<Reference>(value.clone()).is_ok_and(|r| r.validate().is_ok())
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Bounds3d {
    min_nm: PointNm,
    max_nm: PointNm,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct FootprintBounds {
    min_x_nm: i64,
    max_x_nm: i64,
    min_y_nm: i64,
    max_y_nm: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Point2dNm {
    x_nm: i64,
    y_nm: i64,
}

enum FaceSelector {
    MinZ,
    MaxZ,
    Pick([f64; 3]),
}

fn parse_face_selector(value: &Value) -> Result<FaceSelector, CommandError> {
    if let Some(s) = value.as_str() {
        return match s {
            "model_min_z" => Ok(FaceSelector::MinZ),
            "model_max_z" => Ok(FaceSelector::MaxZ),
            _ => Err(CommandError::InvalidParams("`face` must be `model_min_z`, `model_max_z`, or `{pick: [nx, ny, nz]}`.".into())),
        };
    }
    if let Some(obj) = value.as_object()
        && obj.len() == 1
        && let Some(pick) = obj.get("pick")
    {
        let normal: [f64; 3] = serde_json::from_value(pick.clone()).map_err(|e| CommandError::InvalidParams(format!("invalid `face.pick`: {e}")))?;
        return Ok(FaceSelector::Pick(normal));
    }
    Err(CommandError::InvalidParams("`face` must be `model_min_z`, `model_max_z`, or `{pick: [nx, ny, nz]}`.".into()))
}

/// Immutable session, project and library authority captured for a deferred alignment job.
#[derive(Clone, Debug)]
pub struct Source {
    session: Arc<()>,
    project: Option<Arc<Project>>,
    libraries: Arc<Catalog>,
    catalog_identity: Arc<()>,
    opening: u64,
    revision: u64,
}

impl Source {
    /// Reject a different session, project open/close/edit, revision change or library catalog
    /// mutation so a deferred alignment never answers against stale project or library state.
    pub fn is_current(&self, session: &Session) -> bool {
        let same_project = match (&self.project, session.snapshot()) {
            (Some(captured), Some(current)) => Arc::ptr_eq(captured, &current),
            (None, None) => true,
            _ => false,
        };
        Arc::ptr_eq(&self.session, &session.clearance_identity)
            && self.opening == session.history_root_revision()
            && self.revision == session.revision()
            && Arc::ptr_eq(&self.catalog_identity, &session.libraries().cache_identity())
            && same_project
    }
}

/// Deferred 3D model alignment job that runs STEP byte reading, hashing and geometry parsing on a
/// background worker so live desktop sessions never block the editor frame.
pub struct Job {
    source: Source,
    command: &'static str,
    params: Value,
    result: Option<Result<Value, CommandError>>,
    done: bool,
    canceled: Arc<AtomicBool>,
}

impl Job {
    /// Immutable publication authority checked by the live job host before answering.
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// Single-step progress reported to the job host.
    pub fn progress(&self) -> crate::board::work::Progress {
        crate::board::work::Progress { stage: "Aligning 3D model", completed: usize::from(self.done), total: 1 }
    }

    /// Cooperative cancellation flag sampled before reading STEP geometry and before returning.
    pub fn cancellation(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.canceled)
    }

    /// Execute the captured alignment calculation (including any STEP byte read, hash verification
    /// and kernel parse) and report whether the job is complete.
    pub fn step(&mut self) -> bool {
        if self.done {
            return true;
        }
        if self.canceled.load(Ordering::Acquire) {
            self.done = true;
            return true;
        }
        let outcome = execute_captured(&self.source, self.command, &self.params);
        if !self.canceled.load(Ordering::Acquire) {
            self.result = Some(outcome);
        }
        self.done = true;
        true
    }

    /// Take the completed alignment result once; a canceled or unfinished job yields `None`.
    pub fn take_result(&mut self) -> Option<Result<Value, CommandError>> {
        if self.canceled.load(Ordering::Acquire) || !self.done {
            return None;
        }
        self.result.take()
    }
}

impl Session {
    /// Validate admission and capture immutable project and library authority for a deferred
    /// `model.align_face` or `model.align_auto` job. Never reads STEP bytes or touches disk.
    ///
    /// # Errors
    /// Read-only scope, stale revision, invalid parameters or an invalid target fail before
    /// scheduling background work.
    pub fn prepare_model_align(&self, command: &str, params: &Value) -> Result<Job, CommandError> {
        self.authorize_command(command)?;
        self.refuse_stale(command, params)?;
        let command_id = match command {
            ALIGN_FACE => ALIGN_FACE,
            ALIGN_AUTO => ALIGN_AUTO,
            _ => return Err(CommandError::InvalidParams("Command is not a deferred 3D model alignment helper.".into())),
        };
        self.validate_project_command(command_id, params)?;
        let source = capture_source(self);
        validate_target(&source, params)?;
        Ok(Job { source, command: command_id, params: params.clone(), result: None, done: false, canceled: Arc::new(AtomicBool::new(false)) })
    }
}

fn capture_source(session: &Session) -> Source {
    Source {
        session: Arc::clone(&session.clearance_identity),
        project: session.snapshot(),
        libraries: Arc::clone(&session.libraries),
        catalog_identity: session.libraries.cache_identity(),
        opening: session.history_root_revision(),
        revision: session.revision(),
    }
}

enum ValidatedTarget<'a> {
    DryRun { placed: Option<&'a Footprint> },
    Apply { project: &'a Project, placed: &'a Footprint, fp_id: &'a str },
}

fn resolve_placed_footprint<'a>(project: &'a Project, board_id: Option<&str>, fp_id: &str) -> Result<&'a Footprint, CommandError> {
    let _target = project.resolve_board(board_id)?;
    let numeric = fp_id
        .strip_prefix("footprint-")
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or_else(|| CommandError::InvalidParams("invalid footprint ID".into()))?;
    project.board.footprints().iter().find(|f| f.id == numeric).ok_or_else(|| CommandError::NotFound(format!("unknown footprint {fp_id}")))
}

/// Validate target board and footprint addressing (for both previews and apply) plus apply-mode
/// revision, binding and hypothetical parameter guards using metadata only (never reading STEP bytes).
fn validate_target<'a>(source: &'a Source, params: &'a Value) -> Result<ValidatedTarget<'a>, CommandError> {
    let dry_run = params.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
    let board_id = params.get("board").and_then(Value::as_str);
    let fp_id = params.get("footprint").and_then(Value::as_str);
    if dry_run {
        if let Some(fp_id) = fp_id {
            let project =
                source.project.as_deref().ok_or_else(|| CommandError::Unavailable("open a project to resolve a placed footprint".into()))?;
            let placed = resolve_placed_footprint(project, board_id, fp_id)?;
            return Ok(ValidatedTarget::DryRun { placed: Some(placed) });
        }
        if let Some(board_id) = board_id {
            let project = source.project.as_deref().ok_or_else(|| CommandError::Unavailable("open a project to address a board".into()))?;
            let _target = project.resolve_board(Some(board_id))?;
        }
        return Ok(ValidatedTarget::DryRun { placed: None });
    }
    if params["expected_revision"].as_u64() != Some(source.revision) {
        return Err(CommandError::StaleRevision { current: source.revision });
    }
    let fp_id = fp_id.ok_or_else(|| CommandError::InvalidParams("`footprint` is required when `dry_run` is not true.".into()))?;
    let project = source.project.as_deref().ok_or_else(|| CommandError::Unavailable("open a project to apply model alignment".into()))?;
    // The draft changes only alignment. Reject hypothetical inputs before reading geometry.
    let target = resolve_alignment_target(project, board_id, fp_id, &source.libraries)?;
    if let Some(model) = parse_optional::<Reference>(params, "model")?
        && model != target.definition
    {
        return Err(CommandError::InvalidParams("`model` must match the footprint's bound model".into()));
    }
    if let Some(requested) = parse_optional::<SourceFrame>(params, "source_frame")?
        && Some(requested) != target.record.source_frame
    {
        return Err(CommandError::InvalidParams("`source_frame` must match the bound model's source frame".into()));
    }
    Ok(ValidatedTarget::Apply { project, placed: target.placed, fp_id })
}

/// Shared execution body for headless `Session::execute` and background [`Job::step`].
fn execute_captured(source: &Source, id: &str, params: &Value) -> Result<Value, CommandError> {
    let project = source.project.as_deref();
    let libraries = source.libraries.as_ref();
    let target = validate_target(source, params)?;
    let placed = match target {
        ValidatedTarget::DryRun { placed } => placed,
        ValidatedTarget::Apply { placed, .. } => Some(placed),
    };
    let (alignment, mut reply) = match id {
        ALIGN_FACE => align_face(params, project, placed, libraries)?,
        ALIGN_TWO_POINTS => align_two_points(params, project, placed, libraries)?,
        ALIGN_AUTO => align_auto(params, project, placed, libraries)?,
        _ => return Err(CommandError::Unknown(id.to_owned())),
    };

    let ValidatedTarget::Apply { project, placed, fp_id } = target else {
        reply["dry_run"] = json!(true);
        reply["applied"] = json!(false);
        reply["revision"] = json!(source.revision);
        return Ok(reply);
    };
    reply["draft"] = alignment_draft(project, placed, libraries, fp_id, alignment)?;
    reply["dry_run"] = json!(false);
    reply["applied"] = json!(true);
    reply["footprint"] = json!(fp_id);
    reply["revision"] = json!(source.revision);
    Ok(reply)
}

/// Dispatch one of the three `model.align_*` commands without mutating the [`Session`].
/// Only the caller owns the resulting draft. Publishing and adoption are separate operations.
pub(crate) fn execute(session: &Session, id: &str, params: &Value) -> Result<Value, CommandError> {
    let source = capture_source(session);
    execute_captured(&source, id, params)
}

/// Start from the exact pin, not a potentially newer catalog revision. Use the same draft
/// types as the part form and Footprint Editor, never a replacement project dependency.
fn alignment_draft(
    project: &Project,
    placed: &Footprint,
    libraries: &Catalog,
    fp_id: &str,
    alignment: Option<Alignment>,
) -> Result<Value, CommandError> {
    // Follow the exact binding precedence of model inspection: an explicit `NoBody` package must
    // refuse alignment before touching any shared footprint-level default STEP.
    let part = placed.schematic_owner().and_then(|owner| project.components.get(&owner)).and_then(|c| c.part.as_ref());
    let package = part.and_then(|sel| Some((sel, sel.package.as_deref()?, sel.resolved.definition.packages.get(sel.package.as_deref()?)?)));

    match package.and_then(|(sel, pkg_id, pkg)| Some((sel, pkg_id, pkg.model.as_ref()?))) {
        Some((_, _, ModelBinding::NoBody {})) => {
            return Err(CommandError::InvalidParams(format!("footprint {fp_id} is marked no_body and has no 3D model to align")));
        }
        Some((selection, pkg_id, ModelBinding::Library { .. })) => {
            let mut part = (*selection.resolved.definition).clone();
            let Some(ModelBinding::Library { alignment: slot, .. }) = part.packages.get_mut(pkg_id).and_then(|pkg| pkg.model.as_mut()) else {
                return Err(CommandError::Unavailable("Missing package model binding".into()));
            };
            *slot = alignment;
            return Ok(json!({"kind": "part", "package": pkg_id, "record": crate::part_authoring::Record::Part(part)}));
        }
        None => {}
    }

    // Case 2: Footprint-level linked default STEP (the exact fields the Footprint Editor edits).
    if let Some(fp_key) = placed.key()
        && let Some(fp_def) = project.board.definitions.get(&fp_key)
        && let Some(link) = default_step::read(&fp_def.assets, &fp_def.imported_body_models)
    {
        let record = link.resolve(libraries).map_err(CommandError::Unavailable)?;
        let mut item = crate::authoring::Item::edit_footprint(fp_def).map_err(CommandError::InvalidParams)?;
        default_step::replace(&mut item.assets, &mut item.imported_body_models, Some((&record, alignment))).map_err(CommandError::InvalidParams)?;
        item.validate().map_err(CommandError::InvalidParams)?;
        return Ok(json!({"kind": "footprint", "item": item}));
    }

    Err(CommandError::InvalidParams(format!("footprint {fp_id} has no bound 3D model to align")))
}

/// Seat an extremal face, a picked face, or a point with its own normal. Reject
/// conflicting selectors rather than silently dropping a caller's point or normal.
fn align_face(
    params: &Value,
    project: Option<&Project>,
    placed: Option<&Footprint>,
    libraries: &Catalog,
) -> Result<(Option<Alignment>, Value), CommandError> {
    let face: Option<FaceSelector> = params.get("face").filter(|v| !v.is_null()).map(parse_face_selector).transpose()?;
    let explicit_point: Option<PointNm> = parse_optional(params, "point_nm")?;
    let explicit_normal: Option<[f64; 3]> = parse_optional(params, "normal")?;
    if face.is_some() && explicit_normal.is_some() {
        return Err(CommandError::InvalidParams("`face` already specifies the normal; omit `normal`.".into()));
    }
    if matches!(face, Some(FaceSelector::MinZ | FaceSelector::MaxZ)) && explicit_point.is_some() {
        return Err(CommandError::InvalidParams("use `point_nm` with `normal` or `face.pick`, not with `model_min_z` or `model_max_z`.".into()));
    }
    let explicit_bounds: Option<Bounds3d> = parse_optional(params, "model_bounds")?;
    let mut source_frame: Option<SourceFrame> = parse_optional(params, "source_frame")?;
    let target_normal_raw: [f64; 3] = parse_optional(params, "target_normal")?.unwrap_or([0.0, 0.0, -1.0]);
    let target_z_nm: i64 = parse_optional(params, "target_z_nm")?.unwrap_or(0);
    let target_point: Option<PointNm> = parse_optional(params, "target_point_nm")?;
    let in_plane_mdeg: u32 = parse_optional(params, "in_plane_rotation_mdeg")?.unwrap_or(0);
    let footprint_id: Option<String> = parse_optional(params, "footprint")?;
    let board_id: Option<String> = parse_optional(params, "board")?;

    if source_frame.is_none() {
        source_frame = infer_source_frame(placed, None, project, libraries);
    }

    let bad_normal = || CommandError::InvalidParams("`normal` must be a finite non-zero 3D vector.".into());
    let (p_model, n_src) = match face {
        Some(FaceSelector::MinZ) => {
            let (raw_min, raw_max, sf) = resolve_bounds_for_face(explicit_bounds, footprint_id.as_deref(), board_id.as_deref(), project, libraries)?;
            if source_frame.is_none() {
                source_frame = sf;
            }
            let (min, _max) = transform_bounds(&source_frame_transform(source_frame), raw_min, raw_max);
            ([0, 0, min[2]], [0.0, 0.0, -1.0])
        }
        Some(FaceSelector::MaxZ) => {
            let (raw_min, raw_max, sf) = resolve_bounds_for_face(explicit_bounds, footprint_id.as_deref(), board_id.as_deref(), project, libraries)?;
            if source_frame.is_none() {
                source_frame = sf;
            }
            let (_min, max) = transform_bounds(&source_frame_transform(source_frame), raw_min, raw_max);
            ([0, 0, max[2]], [0.0, 0.0, 1.0])
        }
        Some(FaceSelector::Pick(normal)) => {
            let raw_n = normalize(normal).ok_or_else(bad_normal)?;
            if let Some(p) = explicit_point {
                let sf_tf = source_frame_transform(source_frame);
                (sf_tf.apply_point_nm([p.x_nm, p.y_nm, p.z_nm]), normalize(sf_tf.apply_vector(normal)).ok_or_else(bad_normal)?)
            } else if cardinal_axis(raw_n).is_some() {
                let (raw_min, raw_max, sf) =
                    resolve_bounds_for_face(explicit_bounds, footprint_id.as_deref(), board_id.as_deref(), project, libraries)?;
                if source_frame.is_none() {
                    source_frame = sf;
                }
                let sf_tf = source_frame_transform(source_frame);
                let (min, max) = transform_bounds(&sf_tf, raw_min, raw_max);
                let n = normalize(sf_tf.apply_vector(normal)).ok_or_else(bad_normal)?;
                let (axis, positive) = cardinal_axis(n).ok_or_else(bad_normal)?;
                let mut p = [0_i64; 3];
                p[axis] = if positive { max[axis] } else { min[axis] };
                (p, n)
            } else {
                if explicit_bounds.is_some() {
                    return Err(CommandError::InvalidParams(
                        "`point_nm` is required for an oblique `face.pick` normal when only axis-aligned `model_bounds` are provided.".into(),
                    ));
                }
                let fp_id = footprint_id.as_deref().ok_or_else(|| {
                    CommandError::InvalidParams(
                        "provide `point_nm` or a placed `footprint` with a bound 3D model for an oblique `face.pick` normal.".into(),
                    )
                })?;
                let project = project.ok_or_else(|| CommandError::Unavailable("open a project to resolve a placed footprint".into()))?;
                let (record, bytes) = resolve_footprint_step_bytes(project, board_id.as_deref(), fp_id, libraries)?;
                if source_frame.is_none() {
                    source_frame = record.source_frame;
                }
                let sf_tf = source_frame_transform(source_frame);
                let n = normalize(sf_tf.apply_vector(normal)).ok_or_else(bad_normal)?;
                let sup_axes = rotation_between_normals(n, [0.0, 0.0, -1.0]);
                let sup_frame = Transform { axes: sup_axes, translation_nm: [0; 3] }.compose(&sf_tf);
                let (rot_min, rot_max) = step_bounding_box_in_frame(&bytes, &sup_frame)?;
                let q_sup = [(rot_min[0] as f64 + rot_max[0] as f64) * 0.5, (rot_min[1] as f64 + rot_max[1] as f64) * 0.5, rot_min[2] as f64];
                let p = apply_axes(transpose_axes(sup_axes), q_sup).map(|v| v.round() as i64);
                (p, n)
            }
        }
        None => {
            let p = explicit_point.ok_or_else(|| CommandError::InvalidParams("provide `face` or both `point_nm` and `normal`.".into()))?;
            let n = explicit_normal.ok_or_else(|| CommandError::InvalidParams("provide `face` or both `point_nm` and `normal`.".into()))?;
            let sf_tf = source_frame_transform(source_frame);
            (sf_tf.apply_point_nm([p.x_nm, p.y_nm, p.z_nm]), normalize(sf_tf.apply_vector(n)).ok_or_else(bad_normal)?)
        }
    };
    let n_dst =
        normalize(target_normal_raw).ok_or_else(|| CommandError::InvalidParams("`target_normal` must be a finite non-zero 3D vector.".into()))?;

    let mut axes = rotation_between_normals(n_src, n_dst);
    if in_plane_mdeg != 0 {
        // Spin around the inward axis so the default outward -Z keeps positive board Z rotation.
        let spin = axis_angle_axes(n_dst.map(|x| -x), (f64::from(in_plane_mdeg) / 1000.0).to_radians());
        axes = mat_mul(spin, axes);
    }
    let rotation_mdeg = rotation_axes_to_mdeg(axes);
    let quantized_axes = rotation_mdeg.to_axes();
    let p_rot = apply_axes(quantized_axes, p_model.map(|v| v as f64));

    let offset = if let Some(target) = target_point {
        PointNm {
            x_nm: target.x_nm.saturating_sub(p_rot[0].round() as i64),
            y_nm: target.y_nm.saturating_sub(p_rot[1].round() as i64),
            z_nm: target.z_nm.saturating_sub(p_rot[2].round() as i64),
        }
    } else {
        PointNm { x_nm: 0, y_nm: 0, z_nm: target_z_nm.saturating_sub(p_rot[2].round() as i64) }
    };

    let alignment = Alignment::new(offset, rotation_mdeg).map_err(CommandError::InvalidParams)?;
    let align_tf = alignment.as_ref().map_or(Transform::IDENTITY, Alignment::to_transform);
    let composed = model_to_footprint_transform(alignment.as_ref(), source_frame.as_ref());
    let final_normal = apply_axes(quantized_axes, n_src);
    let normal_error_mdeg = (dot(final_normal, n_dst).clamp(-1.0, 1.0).acos().to_degrees() * 1000.0).round() as u32;
    let seated_point = align_tf.apply_point_nm(p_model);

    Ok((
        alignment,
        json!({
            "alignment": alignment,
            "transform": transform_to_json(&align_tf),
            "composed_with_source_frame": transform_to_json(&composed),
            "normal_error_mdeg": normal_error_mdeg,
            "seated_z_nm": seated_point[2],
            "seated_point_nm": {"x_nm": seated_point[0], "y_nm": seated_point[1], "z_nm": seated_point[2]},
        }),
    ))
}

type ResolvedBounds = ([i64; 3], [i64; 3], Option<SourceFrame>);

fn resolve_bounds_for_face(
    explicit_bounds: Option<Bounds3d>,
    footprint_id: Option<&str>,
    board_id: Option<&str>,
    project: Option<&Project>,
    libraries: &Catalog,
) -> Result<ResolvedBounds, CommandError> {
    if let Some(b) = explicit_bounds {
        return Ok(([b.min_nm.x_nm, b.min_nm.y_nm, b.min_nm.z_nm], [b.max_nm.x_nm, b.max_nm.y_nm, b.max_nm.z_nm], None));
    }
    let fp_id =
        footprint_id.ok_or_else(|| CommandError::InvalidParams("provide `model_bounds` or a placed `footprint` with a bound 3D model.".into()))?;
    let project = project.ok_or_else(|| CommandError::Unavailable("open a project to resolve a placed footprint".into()))?;
    let (record, bytes) = resolve_footprint_step_bytes(project, board_id, fp_id, libraries)?;
    let (min, max) = step_bounding_box(&bytes)?;
    Ok((min, max, record.source_frame))
}

/// Match the span headings, then their inclinations, preserving the model's up
/// direction for reversed planar pins. A vertical span has no preferred heading.
fn align_two_points(
    params: &Value,
    project: Option<&Project>,
    placed: Option<&Footprint>,
    libraries: &Catalog,
) -> Result<(Option<Alignment>, Value), CommandError> {
    let model_pts: [PointNm; 2] = parse_field(params, "model_points")?;
    let explicit_targets: Option<[PointNm; 2]> = parse_optional(params, "target_points")?;
    let pads: Option<[String; 2]> = parse_optional(params, "pads")?;
    let tolerance_nm: i64 = parse_optional(params, "tolerance_nm")?.unwrap_or(DEFAULT_TWO_POINT_TOLERANCE_NM);
    let mut source_frame: Option<SourceFrame> = parse_optional(params, "source_frame")?;
    if source_frame.is_none() {
        source_frame = infer_source_frame(placed, None, project, libraries);
    }
    let anchor: String = parse_optional(params, "anchor")?.unwrap_or_else(|| "midpoint".to_owned());
    if anchor != "midpoint" && anchor != "first" {
        return Err(CommandError::InvalidParams("`anchor` must be `midpoint` or `first`.".into()));
    }

    let target_pts = match (explicit_targets, pads) {
        (Some(pts), None) => pts,
        (None, Some([pad_a, pad_b])) => {
            if pad_a == pad_b {
                return Err(CommandError::InvalidParams("`pads` must name two distinct pads.".into()));
            }
            let fp_id = params
                .get("footprint")
                .and_then(Value::as_str)
                .ok_or_else(|| CommandError::InvalidParams("`footprint` is required when resolving `pads`.".into()))?;
            let project = project.ok_or_else(|| CommandError::Unavailable("open a project to resolve footprint pads".into()))?;
            let placed = placed.ok_or_else(|| CommandError::NotFound(format!("unknown footprint {fp_id}")))?;
            let def = project
                .board
                .definition_for(placed)
                .ok_or_else(|| CommandError::Unavailable(format!("footprint {fp_id} has no pinned footprint definition")))?;
            let find_pad = |name: &str| -> Result<PointNm, CommandError> {
                let pad =
                    def.pads.iter().find(|p| p.number == name).ok_or_else(|| CommandError::NotFound(format!("pad `{name}` not found on {fp_id}")))?;
                pad_registration_target(effective_pad(placed, pad), fp_id)
            };
            [find_pad(&pad_a)?, find_pad(&pad_b)?]
        }
        (Some(_), Some(_)) => return Err(CommandError::InvalidParams("provide either `target_points` or `pads`, not both.".into())),
        (None, None) => return Err(CommandError::InvalidParams("provide either `target_points` or `pads`.".into())),
    };

    let sf_tf = source_frame_transform(source_frame);
    let m = [
        sf_tf.apply_point_nm([model_pts[0].x_nm, model_pts[0].y_nm, model_pts[0].z_nm]),
        sf_tf.apply_point_nm([model_pts[1].x_nm, model_pts[1].y_nm, model_pts[1].z_nm]),
    ];
    let t = [[target_pts[0].x_nm, target_pts[0].y_nm, target_pts[0].z_nm], [target_pts[1].x_nm, target_pts[1].y_nm, target_pts[1].z_nm]];

    let dm = [0, 1, 2].map(|i| (m[1][i] - m[0][i]) as f64);
    let dt = [0, 1, 2].map(|i| (t[1][i] - t[0][i]) as f64);
    let dm_len = vec_len(dm);
    let dt_len = vec_len(dt);
    if dm_len < 1.0 {
        return Err(CommandError::InvalidParams("`model_points` must be two distinct points.".into()));
    }
    if dt_len < 1.0 {
        return Err(CommandError::InvalidParams("`target_points` must be two distinct points.".into()));
    }

    let distance_mismatch_nm = (dt_len - dm_len).abs().round() as i64;
    if distance_mismatch_nm > tolerance_nm {
        return Err(CommandError::InvalidParams(format!(
            "two-point span mismatch: model span {:.3} mm ({} nm) vs target span {:.3} mm ({} nm) differs by {:.3} mm, exceeding tolerance {:.3} mm",
            dm_len * 1e-6,
            dm_len.round() as i64,
            dt_len * 1e-6,
            dt_len.round() as i64,
            distance_mismatch_nm as f64 * 1e-6,
            tolerance_nm as f64 * 1e-6,
        )));
    }

    let dm_xy = dm[0].hypot(dm[1]);
    let dt_xy = dt[0].hypot(dt[1]);
    let rotation_mdeg = if dm_xy >= 1.0 && dt_xy >= 1.0 {
        // The shortest 3D turn can roll the model upside down for nearly opposite spans.
        // Turn around Z first, then tilt about the horizontal axis across the target heading.
        let yaw = dt[1].atan2(dt[0]) - dm[1].atan2(dm[0]);
        let tilt = dm[2].atan2(dm_xy) - dt[2].atan2(dt_xy);
        let across = [-dt[1] / dt_xy, dt[0] / dt_xy, 0.0];
        rotation_axes_to_mdeg(mat_mul(axis_angle_axes(across, tilt), axis_angle_axes([0.0, 0.0, 1.0], yaw)))
    } else {
        let n_m = normalize(dm).ok_or_else(|| CommandError::InvalidParams("`model_points` must be distinct.".into()))?;
        let n_t = normalize(dt).ok_or_else(|| CommandError::InvalidParams("`target_points` must be distinct.".into()))?;
        rotation_axes_to_mdeg(rotation_between_normals(n_m, n_t))
    };

    let quantized_axes = rotation_mdeg.to_axes();
    let rm0 = apply_axes(quantized_axes, m[0].map(|v| v as f64));
    let rm1 = apply_axes(quantized_axes, m[1].map(|v| v as f64));
    let offset_arr = if anchor == "first" {
        [0, 1, 2].map(|i| t[0][i].saturating_sub(rm0[i].round() as i64))
    } else {
        [0, 1, 2].map(|i| {
            let sum_t = (t[0][i] as f64) + (t[1][i] as f64);
            let sum_rm = rm0[i] + rm1[i];
            ((sum_t - sum_rm) * 0.5).round() as i64
        })
    };
    let offset = PointNm { x_nm: offset_arr[0], y_nm: offset_arr[1], z_nm: offset_arr[2] };

    let alignment = Alignment::new(offset, rotation_mdeg).map_err(CommandError::InvalidParams)?;
    let align_tf = alignment.as_ref().map_or(Transform::IDENTITY, Alignment::to_transform);
    let composed = model_to_footprint_transform(alignment.as_ref(), source_frame.as_ref());

    let p0 = align_tf.apply_point_nm(m[0]);
    let p1 = align_tf.apply_point_nm(m[1]);
    let residual = |a: [i64; 3], b: [i64; 3]| -> i64 {
        let d = [0, 1, 2].map(|i| (a[i] - b[i]) as f64);
        vec_len(d).round() as i64
    };
    let r0 = residual(p0, t[0]);
    let r1 = residual(p1, t[1]);

    Ok((
        alignment,
        json!({
            "alignment": alignment,
            "transform": transform_to_json(&align_tf),
            "composed_with_source_frame": transform_to_json(&composed),
            "anchor": anchor,
            "model_span_nm": dm_len.round() as i64,
            "target_span_nm": dt_len.round() as i64,
            "distance_mismatch_nm": distance_mismatch_nm,
            "residuals_nm": [r0, r1],
            "max_residual_nm": r0.max(r1),
        }),
    ))
}

fn align_auto(
    params: &Value,
    project: Option<&Project>,
    placed: Option<&Footprint>,
    libraries: &Catalog,
) -> Result<(Option<Alignment>, Value), CommandError> {
    let explicit_model_bounds: Option<Bounds3d> = parse_optional(params, "model_bounds")?;
    let explicit_fp_bounds: Option<FootprintBounds> = parse_optional(params, "footprint_bounds")?;
    let mut source_frame: Option<SourceFrame> = parse_optional(params, "source_frame")?;
    let model_pin1: Option<PointNm> = parse_optional(params, "model_pin1_nm")?;
    let mut fp_pin1: Option<Point2dNm> = parse_optional(params, "footprint_pin1_nm")?;
    let target_z_nm: i64 = parse_optional(params, "target_z_nm")?.unwrap_or(0);
    let footprint_id: Option<String> = parse_optional(params, "footprint")?;
    let board_id: Option<String> = parse_optional(params, "board")?;
    // On apply the reference has already been checked; use the footprint's actual frame and geometry.
    let model_ref: Option<Reference> = if params.get("dry_run") == Some(&Value::Bool(true)) { parse_optional(params, "model")? } else { None };

    if source_frame.is_none() {
        source_frame = if model_ref.is_some() {
            infer_source_frame(None, model_ref.as_ref(), project, libraries)
        } else {
            infer_source_frame(placed, None, project, libraries)
        };
    }

    let mut resolved_fp_bounds = explicit_fp_bounds;
    let mut resolved_model_bounds =
        explicit_model_bounds.map(|b| ([b.min_nm.x_nm, b.min_nm.y_nm, b.min_nm.z_nm], [b.max_nm.x_nm, b.max_nm.y_nm, b.max_nm.z_nm]));

    if let (Some(project), Some(placed), Some(fp_id)) = (project, placed, footprint_id.as_deref()) {
        let definition = project.board.definition_for(placed);
        if resolved_fp_bounds.is_none() {
            let def = definition.ok_or_else(|| CommandError::Unavailable(format!("footprint {fp_id} has no pinned footprint definition")))?;
            resolved_fp_bounds = Some(placed_model_bounds(def, placed)?);
        }
        if model_pin1.is_some() && fp_pin1.is_none() {
            fp_pin1 = definition.and_then(|def| placed_pin1(def, placed));
        }
        if resolved_model_bounds.is_none() && model_ref.is_none() {
            let (record, bytes) = resolve_footprint_step_bytes(project, board_id.as_deref(), fp_id, libraries)?;
            if source_frame.is_none() {
                source_frame = record.source_frame;
            }
            resolved_model_bounds = Some(step_bounding_box(&bytes)?);
        }
    }

    if resolved_model_bounds.is_none()
        && let Some(reference) = model_ref.as_ref()
    {
        let (record, bytes) = resolve_model_bytes(reference, project, libraries)?;
        if source_frame.is_none() {
            source_frame = record.source_frame;
        }
        resolved_model_bounds = Some(step_bounding_box(&bytes)?);
    }

    let (raw_min, raw_max) = resolved_model_bounds.ok_or_else(|| {
        CommandError::InvalidParams("provide `model_bounds`, `model`, or a placed `footprint` with a readable bound 3D model.".into())
    })?;
    let fp = resolved_fp_bounds
        .ok_or_else(|| CommandError::InvalidParams("provide `footprint_bounds` or a placed `footprint` on the open board.".into()))?;

    let sf_tf = source_frame_transform(source_frame);
    let (model_min, model_max) = transform_bounds(&sf_tf, raw_min, raw_max);
    let model_pin1_tf = model_pin1.map(|p| sf_tf.apply_point_nm([p.x_nm, p.y_nm, p.z_nm]));

    let fp_w = i128::from(fp.max_x_nm - fp.min_x_nm);
    let fp_d = i128::from(fp.max_y_nm - fp.min_y_nm);
    let fp_cx = (fp.min_x_nm as f64 + fp.max_x_nm as f64) * 0.5;
    let fp_cy = (fp.min_y_nm as f64 + fp.max_y_nm as f64) * 0.5;

    struct AutoChoice {
        deg: u32,
        aspect_err: i128,
        pin1_err: f64,
        rmin: [i64; 3],
        rmax: [i64; 3],
    }

    let mut best_choice: Option<AutoChoice> = None;
    for deg in [0_u32, 90, 180, 270] {
        let mdeg = deg * 1000;
        let rot = Transform { axes: RotationMdeg { x: 0, y: 0, z: mdeg }.to_axes(), translation_nm: [0; 3] };
        let (rmin, rmax) = transform_bounds(&rot, model_min, model_max);
        let rw = i128::from(rmax[0] - rmin[0]);
        let rd = i128::from(rmax[1] - rmin[1]);
        // Compare width / (width + depth) without division: quarter turns preserve the denominator.
        let aspect_err = (rw * fp_d - rd * fp_w).abs();
        let pin1_err = if let (Some(mp1), Some(fp1)) = (model_pin1_tf, fp_pin1) {
            let rcx = (rmin[0] as f64 + rmax[0] as f64) * 0.5;
            let rcy = (rmin[1] as f64 + rmax[1] as f64) * 0.5;
            let rp1 = rot.apply_point_nm(mp1);
            let dx = (rp1[0] as f64 - rcx) - (fp1.x_nm as f64 - fp_cx);
            let dy = (rp1[1] as f64 - rcy) - (fp1.y_nm as f64 - fp_cy);
            dx.hypot(dy)
        } else {
            0.0
        };
        let is_better = match &best_choice {
            None => true,
            Some(best) => {
                if aspect_err != best.aspect_err {
                    aspect_err < best.aspect_err
                } else {
                    pin1_err + 1.0 < best.pin1_err
                }
            }
        };
        if is_better {
            best_choice = Some(AutoChoice { deg, aspect_err, pin1_err, rmin, rmax });
        }
    }

    let AutoChoice { deg: best_deg, rmin, rmax, .. } =
        best_choice.ok_or_else(|| CommandError::InvalidParams("could not determine model orientation".into()))?;
    let rcx = (rmin[0] as f64 + rmax[0] as f64) * 0.5;
    let rcy = (rmin[1] as f64 + rmax[1] as f64) * 0.5;
    let offset = PointNm { x_nm: (fp_cx - rcx).round() as i64, y_nm: (fp_cy - rcy).round() as i64, z_nm: target_z_nm.saturating_sub(rmin[2]) };
    let rotation_mdeg = RotationMdeg { x: 0, y: 0, z: best_deg * 1000 };
    let alignment = Alignment::new(offset, rotation_mdeg).map_err(CommandError::InvalidParams)?;
    let align_tf = alignment.as_ref().map_or(Transform::IDENTITY, Alignment::to_transform);
    let composed = model_to_footprint_transform(alignment.as_ref(), source_frame.as_ref());
    let (final_min, final_max) = transform_bounds(&align_tf, model_min, model_max);
    let size_mismatch_nm =
        [((final_max[0] - final_min[0]) - (fp.max_x_nm - fp.min_x_nm)).abs(), ((final_max[1] - final_min[1]) - (fp.max_y_nm - fp.min_y_nm)).abs()];

    Ok((
        alignment,
        json!({
            "alignment": alignment,
            "transform": transform_to_json(&align_tf),
            "composed_with_source_frame": transform_to_json(&composed),
            "rotation_deg": best_deg,
            "seated_z_nm": final_min[2],
            "size_mismatch_nm": size_mismatch_nm,
            "model_bounds_nm": {"min_nm": {"x_nm": final_min[0], "y_nm": final_min[1], "z_nm": final_min[2]}, "max_nm": {"x_nm": final_max[0], "y_nm": final_max[1], "z_nm": final_max[2]}},
            "footprint_bounds_nm": {"min_x_nm": fp.min_x_nm, "max_x_nm": fp.max_x_nm, "min_y_nm": fp.min_y_nm, "max_y_nm": fp.max_y_nm},
        }),
    ))
}

/// Infer the bound model record's `source_frame` from an already-validated placed footprint or
/// `model_ref` using metadata only (never reading STEP bytes).
fn infer_source_frame(
    placed: Option<&Footprint>,
    model_ref: Option<&Reference>,
    project: Option<&Project>,
    libraries: &Catalog,
) -> Option<SourceFrame> {
    if let Some(project) = project
        && let Some(placed) = placed
        && let Some(sf) = crate::board::model_pose::resolve_footprint_model(project, placed, Some(libraries)).source_frame
    {
        return Some(sf);
    }
    if let Some(reference) = model_ref {
        if let Some(record) = project.and_then(|p| p.pinned_models().get(reference).cloned()) {
            return record.source_frame;
        }
        let key = crate::library::sources::Key {
            library: reference.library.clone(),
            kind: crate::library::sources::Kind::Model,
            id: reference.id.clone(),
            revision: reference.revision,
        };
        if let Some(record) = libraries.item(&key).ok().and_then(|item| item.model()) {
            return record.source_frame;
        }
    }
    None
}

struct AlignmentTarget<'a> {
    placed: &'a Footprint,
    definition: Reference,
    record: Arc<crate::library::parts::ModelRecord>,
    storage: ModelMode,
}

fn resolve_footprint_step_bytes(
    project: &Project,
    board_id: Option<&str>,
    fp_id: &str,
    libraries: &Catalog,
) -> Result<(Arc<crate::library::parts::ModelRecord>, Arc<[u8]>), CommandError> {
    let target = resolve_alignment_target(project, board_id, fp_id, libraries)?;
    read_model_record_bytes(target.record, target.storage, Some(project), libraries)
}

fn resolve_alignment_target<'a>(
    project: &'a Project,
    board_id: Option<&str>,
    fp_id: &str,
    libraries: &Catalog,
) -> Result<AlignmentTarget<'a>, CommandError> {
    let placed = resolve_placed_footprint(project, board_id, fp_id)?;
    let resolved = crate::board::model_pose::resolve_footprint_model(project, placed, Some(libraries));
    match resolved.status {
        crate::board::model_pose::ModelBindingStatus::NoBody => {
            return Err(CommandError::InvalidParams(format!("footprint {fp_id} is marked no_body and has no 3D model")));
        }
        crate::board::model_pose::ModelBindingStatus::RecordMissing => {
            return Err(CommandError::Unavailable(
                resolved.reason.unwrap_or_else(|| format!("footprint {fp_id} model record metadata is unavailable")),
            ));
        }
        crate::board::model_pose::ModelBindingStatus::Unbound => {
            return Err(CommandError::Unavailable(format!("footprint {fp_id} has no bound 3D model")));
        }
        crate::board::model_pose::ModelBindingStatus::Imported => {
            return Err(CommandError::Unavailable(format!("footprint {fp_id} uses imported STEP bodies rather than a native library model binding")));
        }
        // The binding resolves; an embedded payload the project lacks is refused when (and only
        // when) an alignment reads the bytes, never by the metadata-only two-point helper.
        crate::board::model_pose::ModelBindingStatus::Resolved
        | crate::board::model_pose::ModelBindingStatus::GeometryUnavailable
        | crate::board::model_pose::ModelBindingStatus::HashMismatch => {}
    }
    let definition = resolved.definition.ok_or_else(|| CommandError::Unavailable(format!("footprint {fp_id} has no bound 3D model")))?;
    let record = resolved.record.ok_or_else(|| CommandError::Unavailable(format!("footprint {fp_id} model record metadata is unavailable")))?;
    let storage = resolved.storage.unwrap_or(ModelMode::Link);
    Ok(AlignmentTarget { placed, definition, record, storage })
}

// Board-local replacements are already in footprint coordinates. Do not apply the
// placement transform here or copy the replacement into the library draft.
fn effective_pad<'a>(placed: &'a Footprint, default: &'a RectPad) -> &'a RectPad {
    placed.pad_overrides.get(&default.number).unwrap_or(default)
}

/// Named targets require a landmark, whereas automatic pin-one selection may omit it.
fn pad_registration_target(pad: &RectPad, fp_id: &str) -> Result<PointNm, CommandError> {
    let center = pad_model_center(pad)
        .ok_or_else(|| CommandError::InvalidParams(format!("pad `{}` on {fp_id} has no usable mounting copper land to align against", pad.number)))?;
    Ok(PointNm { x_nm: center.x_nm, y_nm: center.y_nm, z_nm: 0 })
}

/// Use the rotated mounting copper bounds, not the electrical anchor of an asymmetric
/// land. Drilled and slotted pins instead follow the hole, even with omitted copper.
fn pad_model_center(pad: &RectPad) -> Option<Point2dNm> {
    let (x_nm, y_nm) = match pad.copper {
        CopperBinding::ComponentSide => {
            let land = pad.mounting_land()?.place(pad.center, &|point| point)?;
            let [left, top, right, bottom] = land.contour().bounds();
            if ![left, top, right, bottom].into_iter().all(f64::is_finite) || left > right || top > bottom {
                return None;
            }
            (left.midpoint(right).round() as i64, top.midpoint(bottom).round() as i64)
        }
        CopperBinding::AllCopper => (pad.center.x_nm, pad.center.y_nm),
    };
    Some(Point2dNm { x_nm, y_nm: y_nm.saturating_neg() })
}

fn placed_pin1(def: &FootprintDefinition, placed: &Footprint) -> Option<Point2dNm> {
    // Match the assembly pin-one convention used by IPC-2581, even when a pad numbered 1 exists.
    let authored = def.orientation.as_ref().and_then(|orientation| orientation.pin_1.as_deref());
    let pad = authored.into_iter().chain(["1", "A1"]).find_map(|key| def.pads.iter().find(|pad| pad.number == key))?;
    pad_model_center(effective_pad(placed, pad))
}

fn placed_model_bounds(def: &FootprintDefinition, placed: &Footprint) -> Result<FootprintBounds, CommandError> {
    if def.pads.is_empty() {
        return Err(CommandError::InvalidParams("footprint definition has no pads to align against".into()));
    }
    let mut min_x = i64::MAX;
    let mut max_x = i64::MIN;
    let mut min_y = i64::MAX;
    let mut max_y = i64::MIN;
    let mut has_geometry = false;
    let mut include_box = |x0: i64, x1: i64, y0: i64, y1: i64| {
        min_x = min_x.min(x0);
        max_x = max_x.max(x1);
        min_y = min_y.min(y0);
        max_y = max_y.max(y1);
        has_geometry = true;
    };
    for default in &def.pads {
        let pad = effective_pad(placed, default);
        let Some(offset_land) = pad.mounting_land() else {
            if pad.copper == CopperBinding::AllCopper {
                if let Some(diameter_nm) = pad.drill_nm {
                    let radius = diameter_nm.max(0) / 2;
                    let cy = pad.center.y_nm.saturating_neg();
                    include_box(
                        pad.center.x_nm.saturating_sub(radius),
                        pad.center.x_nm.saturating_add(radius),
                        cy.saturating_sub(radius),
                        cy.saturating_add(radius),
                    );
                } else if let Some(slot) = pad.plated_slot.and_then(|s| s.resolve(pad.center, 0, false)) {
                    let radius = slot.width_nm().max(0) / 2;
                    for end in slot.cap_centres() {
                        let cy = end.y_nm.saturating_neg();
                        include_box(
                            end.x_nm.saturating_sub(radius),
                            end.x_nm.saturating_add(radius),
                            cy.saturating_sub(radius),
                            cy.saturating_add(radius),
                        );
                    }
                } else {
                    let cy = pad.center.y_nm.saturating_neg();
                    include_box(pad.center.x_nm, pad.center.x_nm, cy, cy);
                }
            }
            continue;
        };
        let Some(land) = offset_land.place(pad.center, &|point| point) else {
            continue;
        };
        let [left, top, right, bottom] = land.contour().bounds();
        if left.is_finite() && top.is_finite() && right.is_finite() && bottom.is_finite() && left <= right && top <= bottom {
            // Convert footprint coordinates (+Y down) into the footprint's 3D model frame (+Y up).
            include_box(left.round() as i64, right.round() as i64, (bottom.round() as i64).saturating_neg(), (top.round() as i64).saturating_neg());
        }
    }
    drop(include_box);
    if !has_geometry {
        return Err(CommandError::InvalidParams("footprint definition has no mounting copper or hole geometry to align against".into()));
    }
    Ok(FootprintBounds { min_x_nm: min_x, max_x_nm: max_x, min_y_nm: min_y, max_y_nm: max_y })
}

fn read_model_record_bytes(
    record: Arc<crate::library::parts::ModelRecord>,
    storage: ModelMode,
    project: Option<&Project>,
    libraries: &Catalog,
) -> Result<(Arc<crate::library::parts::ModelRecord>, Arc<[u8]>), CommandError> {
    if storage == ModelMode::Embed {
        let path = assets::model_asset_path(&record.geometry.sha256);
        if let Some(project) = project
            && let Some(bytes) = project.asset_payloads.get(&path)
            && bytes.len() as u64 == record.geometry.size_bytes
            && format!("{:x}", Sha256::digest(bytes)) == record.geometry.sha256
        {
            return Ok((record, Arc::clone(bytes)));
        }
        return Err(CommandError::Unavailable(format!("embedded model asset `{path}` is missing or invalid")));
    }

    match libraries.verified_model_asset(&record) {
        Ok(bytes) => Ok((record, bytes)),
        Err(ModelAssetError::Missing(reason) | ModelAssetError::Mismatch(reason)) => Err(CommandError::Unavailable(reason)),
    }
}

fn resolve_model_bytes(
    reference: &Reference,
    project: Option<&Project>,
    libraries: &Catalog,
) -> Result<(Arc<crate::library::parts::ModelRecord>, Arc<[u8]>), CommandError> {
    if let Some(project) = project
        && let Some(record) = project.pinned_models().get(reference).cloned()
    {
        let storage = if project.model_storage.mode(reference) == ModelMode::Embed && record.redistribution == Redistribution::Allowed {
            ModelMode::Embed
        } else {
            ModelMode::Link
        };
        return read_model_record_bytes(record, storage, Some(project), libraries);
    }

    let key = crate::library::sources::Key {
        library: reference.library.clone(),
        kind: crate::library::sources::Kind::Model,
        id: reference.id.clone(),
        revision: reference.revision,
    };
    let record = libraries.item(&key).ok().and_then(|item| item.model()).ok_or_else(|| {
        CommandError::NotFound(format!("model record {}/{} r{} is not loaded or pinned", reference.library, reference.id, reference.revision))
    })?;
    read_model_record_bytes(record, ModelMode::Link, None, libraries)
}

fn step_bounding_box(bytes: &[u8]) -> Result<([i64; 3], [i64; 3]), CommandError> {
    step_bounding_box_in_frame(bytes, &Transform::IDENTITY)
}

fn step_bounding_box_in_frame(bytes: &[u8], frame: &Transform) -> Result<([i64; 3], [i64; 3]), CommandError> {
    let read = pcbcraft_geometry::read_step_preview(bytes).map_err(|e| CommandError::Unavailable(e.to_string()))?;
    if !read.refused.is_empty() {
        return Err(CommandError::Unavailable(format!("STEP reader refused {} solid item(s): {}", read.refused.len(), read.refused[0].message)));
    }
    let mut min = [i64::MAX; 3];
    let mut max = [i64::MIN; 3];
    let mut any = false;
    for placement in &read.placements {
        let placement_tf = frame.compose(&placement.transform);
        let body = read
            .bodies
            .get(placement.body)
            .ok_or_else(|| CommandError::Unavailable("STEP placement references missing body".into()))?
            .transformed(&placement_tf)
            .map_err(|e| CommandError::Unavailable(e.to_string()))?;
        let bbox = body.bounding_box().map_err(|e| CommandError::Unavailable(e.to_string()))?;
        for i in 0..3 {
            min[i] = min[i].min(bbox.min_nm[i]);
            max[i] = max[i].max(bbox.max_nm[i]);
        }
        any = true;
    }
    if !any {
        return Err(CommandError::Unavailable("STEP file contains no solid geometry".into()));
    }
    Ok((min, max))
}

fn transform_bounds(tf: &Transform, min: [i64; 3], max: [i64; 3]) -> ([i64; 3], [i64; 3]) {
    let mut out_min = [i64::MAX; 3];
    let mut out_max = [i64::MIN; 3];
    for &x in &[min[0], max[0]] {
        for &y in &[min[1], max[1]] {
            for &z in &[min[2], max[2]] {
                let p = tf.apply_point_nm([x, y, z]);
                for i in 0..3 {
                    out_min[i] = out_min[i].min(p[i]);
                    out_max[i] = out_max[i].max(p[i]);
                }
            }
        }
    }
    (out_min, out_max)
}

fn parse_field<T: for<'de> Deserialize<'de>>(params: &Value, name: &str) -> Result<T, CommandError> {
    let value = params.get(name).ok_or_else(|| CommandError::InvalidParams(format!("missing required parameter `{name}`")))?;
    serde_json::from_value(value.clone()).map_err(|error| CommandError::InvalidParams(format!("invalid `{name}`: {error}")))
}

fn parse_optional<T: for<'de> Deserialize<'de>>(params: &Value, name: &str) -> Result<Option<T>, CommandError> {
    match params.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            serde_json::from_value(value.clone()).map(Some).map_err(|error| CommandError::InvalidParams(format!("invalid `{name}`: {error}")))
        }
    }
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn vec_len(v: [f64; 3]) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

/// Normalize any finite nonzero direction. Callers check geometric distances separately.
fn normalize(v: [f64; 3]) -> Option<[f64; 3]> {
    if !v.iter().all(|x| x.is_finite()) {
        return None;
    }
    // Scaling the largest magnitude to one prevents overflow or underflow of the norm.
    let scale = v.into_iter().map(f64::abs).fold(0.0, f64::max);
    if scale == 0.0 {
        return None;
    }
    let scaled = v.map(|x| x / scale);
    let len = vec_len(scaled);
    Some(scaled.map(|x| x / len))
}

/// If unit vector `n` aligns with a cardinal axis (`±X`, `±Y`, `±Z`), return `(axis, positive)`.
fn cardinal_axis(n: [f64; 3]) -> Option<(usize, bool)> {
    const CARDINAL_TOL: f64 = 1e-12;
    let mut found = None;
    for (axis, &c) in n.iter().enumerate() {
        if c.abs() > CARDINAL_TOL {
            if found.is_some() {
                return None;
            }
            found = Some((axis, c > 0.0));
        }
    }
    found
}

fn transpose_axes(axes: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    std::array::from_fn(|i| std::array::from_fn(|j| axes[j][i]))
}

fn apply_axes(axes: [[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| v[0] * axes[0][i] + v[1] * axes[1][i] + v[2] * axes[2][i])
}

fn mat_mul(outer: [[f64; 3]; 3], inner: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    inner.map(|col| apply_axes(outer, col))
}

/// Minimal right-handed rotation matrix (column vectors) mapping unit vector `from` to `to`.
fn rotation_between_normals(from: [f64; 3], to: [f64; 3]) -> [[f64; 3]; 3] {
    let c = dot(from, to).clamp(-1.0, 1.0);
    if c > 1.0 - 1e-12 {
        return Transform::IDENTITY.axes;
    }
    if c < -1.0 + 1e-12 {
        let candidate = if from[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
        let axis = normalize(cross(from, candidate)).unwrap_or([1.0, 0.0, 0.0]);
        return axis_angle_axes(axis, std::f64::consts::PI);
    }
    let axis = normalize(cross(from, to)).unwrap_or([0.0, 0.0, 1.0]);
    axis_angle_axes(axis, c.acos())
}

/// Rodrigues rotation matrix (column vectors) for unit `axis` and `angle` radians.
fn axis_angle_axes(axis: [f64; 3], angle: f64) -> [[f64; 3]; 3] {
    let (s, c) = angle.sin_cos();
    let t = 1.0 - c;
    let [ux, uy, uz] = axis;
    [
        [t * ux * ux + c, t * ux * uy + s * uz, t * ux * uz - s * uy],
        [t * ux * uy - s * uz, t * uy * uy + c, t * uy * uz + s * ux],
        [t * ux * uz + s * uy, t * uy * uz - s * ux, t * uz * uz + c],
    ]
}

fn radians_to_mdeg(rad: f64) -> u32 {
    let mdeg = (rad.to_degrees() * 1000.0).round() as i64;
    mdeg.rem_euclid(i64::from(FULL_TURN_MDEG)) as u32
}

/// Decompose a right-handed rotation matrix `axes` (column vectors) into whole-millidegree
/// intrinsic XYZ angles `R = Rx(x) · Ry(y) · Rz(z)`.
fn rotation_axes_to_mdeg(axes: [[f64; 3]; 3]) -> RotationMdeg {
    let sb = axes[2][0].clamp(-1.0, 1.0);
    let b = sb.asin();
    let (a, c) = if sb.abs() < 1.0 - 1e-12 {
        ((-axes[2][1]).atan2(axes[2][2]), (-axes[1][0]).atan2(axes[0][0]))
    } else if sb > 0.0 {
        (axes[0][1].atan2(axes[1][1]), 0.0)
    } else {
        ((-axes[0][1]).atan2(axes[1][1]), 0.0)
    };
    RotationMdeg { x: radians_to_mdeg(a), y: radians_to_mdeg(b), z: radians_to_mdeg(c) }
}

#[cfg(test)]
mod tests;
