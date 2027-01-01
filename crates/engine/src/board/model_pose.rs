//! Composed 3D model transforms and metadata-only placed-footprint model pose resolution.
//!
//! Implements the exact frame contract from `docs/design/3d-model-records.md`:
//!
//! ```text
//! P = T(x, -y, 0) · Rz(r) · S · A · F
//! A = T(offset) · R(rotation_mdeg)
//! F = T(origin_offset) · U
//! S = I                         on the top side
//! S = T(0, 0, -t) · Ry(180°)    on the bottom side
//! ```
//!
//! This module is the single source of truth for [`component_pose`] and [`alignment_transform`],
//! reused by `pcbcraft-board-solid`, the desktop 3D render workspace, package previews,
//! Properties display, and MCP project inspection. Ordinary inspection resolves only pinned
//! metadata and never reads STEP bytes or touches disk.

use std::sync::Arc;

use pcbcraft_geometry::Transform;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Project,
    board::{
        Footprint,
        footprint_assets::{Axes, BodyModel, MediaType, Storage, default_step},
        model_states::imported_record,
    },
    library::{
        parts::{Alignment, ModelBinding, ModelRecord, Redistribution, Reference, RotationMdeg, SourceFrame, UpAxis},
        sources::Catalog,
    },
    part_instances::model_storage::ModelMode,
    persistence::assets,
    schematic::Point,
};

/// The pose of a model in the board/1 frame for a footprint at board `position`, turned
/// `rotation` whole degrees counterclockwise as seen from the top, on the bottom side when
/// `bottom`, on a board `thickness_nm` thick:
///
/// ```text
/// P = T(x, −y, 0) · Rz(r) · S · A
/// S = I                         on the top side
/// S = T(0, 0, −t) · Ry(180°)    on the bottom side
/// ```
///
/// `A` is `alignment` (which may already incorporate the record's source-frame correction `F`,
/// i.e. `A · F`). A bottom part is turned over about Y, never mirrored, because the 2D bottom
/// placement mirrors local X before the rotation. Quarter turns are exact.
pub fn component_pose(position: Point, rotation: u16, bottom: bool, thickness_nm: i64, alignment: &Transform) -> Transform {
    let (sin, cos) = match rotation % 360 {
        0 => (0.0, 1.0),
        90 => (1.0, 0.0),
        180 => (0.0, -1.0),
        270 => (-1.0, 0.0),
        r => f64::from(r).to_radians().sin_cos(),
    };
    let turn =
        Transform { axes: [[cos, sin, 0.0], [-sin, cos, 0.0], [0.0, 0.0, 1.0]], translation_nm: [position.x_nm, position.y_nm.saturating_neg(), 0] };
    let side = if bottom {
        Transform { axes: [[-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]], translation_nm: [0, 0, thickness_nm.saturating_neg()] }
    } else {
        Transform::IDENTITY
    };
    turn.compose(&side).compose(alignment)
}

/// Convert an optional [`Alignment`] into `A = T(offset) · R(rotation_mdeg)` in the footprint's
/// model frame. Shared by the desktop 3D view, package preview, and composed world-pose inspection.
pub fn alignment_transform(alignment: Option<Alignment>) -> Transform {
    alignment.map_or(Transform::IDENTITY, |a| a.to_transform())
}

/// Convert an optional [`SourceFrame`] into `F = T(origin_offset) · U`, mapping file coordinates
/// into the model frame. `UpAxis::Y` applies `Rx(+90°)`, mapping `(x, y, z)` to `(x, -z, y)`.
pub fn source_frame_transform(source_frame: Option<SourceFrame>) -> Transform {
    let Some(sf) = source_frame else {
        return Transform::IDENTITY;
    };
    let axes = match sf.up_axis {
        Some(UpAxis::Y) => [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]],
        None => Transform::IDENTITY.axes,
    };
    let translation_nm = sf.origin_offset.map_or([0; 3], |o| [o.x_nm, o.y_nm, o.z_nm]);
    Transform { axes, translation_nm }
}

/// Compose the package binding alignment `A` with the model record's source-frame correction `F`:
/// `M = A · F`, mapping file coordinates into the footprint's model frame.
pub fn model_to_footprint_transform(alignment: Option<&Alignment>, source_frame: Option<&SourceFrame>) -> Transform {
    let a = alignment_transform(alignment.copied());
    let f = source_frame_transform(source_frame.copied());
    a.compose(&f)
}

/// Compose the local model-to-footprint transform for an imported (KiCad) STEP body:
/// KiCad's `Rz(-z) · Ry(-y) · Rx(-x)` is the transpose of the native intrinsic `Rx · Ry · Rz`
/// axes, keeping `offset` in the footprint frame, with optional per-instance `scale_ppm` applied
/// in the STEP file frame before alignment.
pub fn imported_model_to_footprint_transform(alignment: Option<&Alignment>, scale_ppm: Option<Axes>) -> Transform {
    let mut local = alignment_transform(alignment.copied());
    let axes = local.axes;
    local.axes = std::array::from_fn(|i| std::array::from_fn(|j| axes[j][i]));
    if let Some(scale) = scale_ppm {
        let [sx, sy, sz] = [scale.x, scale.y, scale.z].map(|v| f64::from(v) * 1e-6);
        let scale_tf = Transform { axes: [[sx, 0.0, 0.0], [0.0, sy, 0.0], [0.0, 0.0, sz]], translation_nm: [0; 3] };
        local = local.compose(&scale_tf);
    }
    local
}

/// Compose the world pose in `board/1` using [`component_pose`], applying KiCad's bottom-side
/// 180° Z reconciliation when `kicad_rotation` is true (matching the 3D render workspace).
fn placement_world_pose(position: Point, rotation: u16, bottom: bool, thickness_nm: i64, local: &Transform, kicad_rotation: bool) -> Transform {
    let eff_rotation = if kicad_rotation && bottom { (rotation % 360 + 180) % 360 } else { rotation };
    component_pose(position, eff_rotation, bottom, thickness_nm, local)
}

/// Metadata-only binding classification reported during ordinary inspection (no STEP I/O),
/// published as `binding`. It is not the contract's model state: it never says `bound`, because
/// `bound` needs the bytes read and the STEP reader run. `pcb.inspect_model_states` reports the
/// verified state. For package bindings and linked footprint defaults, the values it shares
/// with the contract (`no_body`, `unbound`, `record_missing`, `geometry_unavailable`,
/// `hash_mismatch`) mean the same and come from the same metadata checks; `resolved` means the
/// binding and its record resolve and any embedded payload is carried with the record's size,
/// but the bytes were not read. `imported` means the footprint shows visible imported (KiCad)
/// STEP bodies whose bytes the project carries (recording `reason` if a sibling visible STEP
/// body is unavailable, or `geometry_unavailable` when no carried body remains); `imported` is
/// not a contract state, because imported bodies are not a package or default-STEP binding, so
/// `pcb.inspect_model_states` lists such a footprint as `unbound`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelBindingStatus {
    NoBody,
    Unbound,
    RecordMissing,
    GeometryUnavailable,
    HashMismatch,
    Resolved,
    Imported,
}

impl ModelBindingStatus {
    /// Return the `snake_case` value serialized in the inspection `binding` field.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoBody => "no_body",
            Self::Unbound => "unbound",
            Self::RecordMissing => "record_missing",
            Self::GeometryUnavailable => "geometry_unavailable",
            Self::HashMismatch => "hash_mismatch",
            Self::Resolved => "resolved",
            Self::Imported => "imported",
        }
    }

    /// Return the user-facing binding status shown in Properties.
    pub const fn label(self) -> &'static str {
        match self {
            Self::NoBody => "No body",
            Self::Unbound => "Unbound",
            Self::RecordMissing => "Record missing",
            Self::GeometryUnavailable => "Geometry unavailable",
            Self::HashMismatch => "Hash mismatch",
            Self::Resolved => "Resolved (not verified)",
            Self::Imported => "Imported STEP bodies (not verified)",
        }
    }
}

/// Why a project does not carry usable embedded bytes for a pinned record, from metadata only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PayloadFault {
    /// The project does not carry the payload.
    GeometryUnavailable,
    /// The payload was rejected on open, or its size differs from the record.
    HashMismatch,
}

/// The embedded payload the project carries for `record`, checked against the record from
/// metadata only: present with the record's size, else the contract's fault and its reason.
/// Shared by `pcb.inspect_model_states` and ordinary inspection so both agree.
pub(crate) fn embedded_payload<'a>(project: &'a Project, record: &ModelRecord) -> Result<&'a Arc<[u8]>, (PayloadFault, String)> {
    let path = assets::model_asset_path(&record.geometry.sha256);
    match project.asset_payloads.get(&path) {
        Some(bytes) if bytes.len() as u64 == record.geometry.size_bytes => Ok(bytes),
        // Another record with the same SHA-256 adopted these bytes; their size differs from this
        // record's, so only this record reports a mismatch.
        Some(bytes) => Err((PayloadFault::HashMismatch, format!("{path} has {} bytes; the record says {}", bytes.len(), record.geometry.size_bytes))),
        None if project.rejected_model_assets.contains(&path) => Err((PayloadFault::HashMismatch, format!("{path} differs from the record"))),
        None => Err((PayloadFault::GeometryUnavailable, format!("the project does not carry {path}"))),
    }
}

/// Metadata-only imported STEP body selected for one placed footprint, shared between
/// `model_states` (renderer placement) and `model_pose` (Properties and MCP inspection).
pub(crate) struct SelectedImportedBody<'a> {
    pub body: &'a BodyModel,
    pub record: Arc<ModelRecord>,
    pub embedded: bool,
    pub bytes: &'a Arc<[u8]>,
    pub alignment: Option<Alignment>,
}

/// Shared metadata-only model selection for one placed footprint, enforcing the exact precedence
/// of the 3D renderer: package `NoBody` -> package `Library` -> footprint `default_step` link ->
/// visible imported STEP bodies -> `Unbound`. Never reads external STEP bytes or runs the STEP
/// reader.
pub(crate) enum SelectedFootprintModel<'a> {
    NoBody,
    Unbound,
    RecordMissing { definition: Reference, mode: Option<ModelMode>, alignment: Option<Alignment>, reason: String },
    Native { definition: Reference, record: Arc<ModelRecord>, alignment: Option<Alignment>, embedded: bool, assigned: bool },
    Imported { bodies: Vec<SelectedImportedBody<'a>>, unavailable_reason: Option<String> },
}

/// Select the model binding(s) for `footprint` using the shared renderer precedence without
/// reading STEP geometry or touching disk. When `variant` is supplied, its pinned component
/// substitution replaces Base for that component without mutating board placement data.
pub(crate) fn select_footprint_model<'a>(
    project: &'a Project,
    footprint: &Footprint,
    catalog: Option<&Catalog>,
    include_imported: bool,
    variant: Option<&super::assembly::variants::Variant>,
) -> SelectedFootprintModel<'a> {
    let part = footprint
        .schematic_owner()
        .and_then(|id| project.components.get(&id))
        .and_then(|component| variant.and_then(|build| build.substitutions.get(&component.ordinal)).or(component.part.as_ref()));
    let package = part.and_then(|p| p.resolved.definition.packages.get(p.package.as_deref()?));

    match package.and_then(|pkg| pkg.model.as_ref()) {
        Some(ModelBinding::NoBody {}) => SelectedFootprintModel::NoBody,
        Some(ModelBinding::Library { definition, alignment }) => {
            let Some(record) = part.and_then(|p| p.resolved.models.get(definition)).cloned() else {
                return SelectedFootprintModel::RecordMissing {
                    definition: definition.clone(),
                    mode: None,
                    alignment: *alignment,
                    reason: "the project does not pin this model record".into(),
                };
            };
            let embedded = project.model_storage.mode(definition) == ModelMode::Embed && record.redistribution == Redistribution::Allowed;
            SelectedFootprintModel::Native { definition: definition.clone(), record, alignment: *alignment, embedded, assigned: true }
        }
        None => {
            let Some(fp_def) = project.board.definition_for(footprint) else {
                return SelectedFootprintModel::Unbound;
            };
            let Some(link) = default_step::read(&fp_def.assets, &fp_def.imported_body_models) else {
                if include_imported {
                    let (bodies, unavailable_reason) = select_imported_bodies(project, fp_def);
                    if !bodies.is_empty() || unavailable_reason.is_some() {
                        return SelectedFootprintModel::Imported { bodies, unavailable_reason };
                    }
                }
                return SelectedFootprintModel::Unbound;
            };
            let Some(catalog) = catalog else {
                return SelectedFootprintModel::RecordMissing {
                    definition: link.model,
                    mode: Some(ModelMode::Link),
                    alignment: link.alignment,
                    reason: "linked footprint model metadata requires an installed library catalog".into(),
                };
            };
            match link.resolve(catalog) {
                Ok(record) => {
                    SelectedFootprintModel::Native { definition: link.model, record, alignment: link.alignment, embedded: false, assigned: false }
                }
                Err(reason) => {
                    SelectedFootprintModel::RecordMissing { definition: link.model, mode: Some(ModelMode::Link), alignment: link.alignment, reason }
                }
            }
        }
    }
}

/// Select all visible imported STEP bodies whose verified payload is carried by `project`,
/// without parsing or reading STEP bytes. Also returns the first unavailability reason if any
/// visible imported STEP asset lacks a carried payload (so previews keep readable siblings while
/// export and inspection report the missing asset).
fn select_imported_bodies<'a>(
    project: &'a Project,
    fp_def: &'a crate::board::definition::FootprintDefinition,
) -> (Vec<SelectedImportedBody<'a>>, Option<String>) {
    let mut selected = Vec::new();
    let mut unavailable_reason = None;
    for body in &fp_def.imported_body_models {
        if body.visible == Some(false) || body.opacity_ppm == Some(0) {
            continue;
        }
        let Some(asset) = fp_def.assets.iter().find(|a| a.media_type == MediaType::Step && body.asset.as_ref() == Some(&a.id)) else {
            continue;
        };
        let embedded = asset.storage == Storage::Packaged;
        let Some(bytes) = (if embedded { project.asset_payloads.get(&asset.path) } else { project.linked_steps.get(&asset.sha256) }) else {
            // Keep readable siblings for previews, but record that the footprint lacks a visible body.
            let source = if embedded { "embedded" } else { "linked" };
            unavailable_reason.get_or_insert_with(|| format!("{source} STEP body unavailable"));
            continue;
        };
        let record = Arc::new(imported_record(asset, bytes.len() as u64));
        let rotation_mdeg = body.rotation_mdeg.map(|r| RotationMdeg { x: r.x, y: r.y, z: r.z });
        let alignment = (body.offset.is_some() || rotation_mdeg.is_some()).then_some(Alignment { offset: body.offset, rotation_mdeg });
        selected.push(SelectedImportedBody { body, record, embedded, bytes, alignment });
    }
    (selected, unavailable_reason)
}

/// One resolved 3D model body on a placed footprint (either the single native/linked model or
/// one visible imported STEP body), computed purely from metadata without reading STEP payloads.
#[derive(Clone, Debug)]
pub struct ResolvedModelBody {
    pub definition: Reference,
    pub record: Arc<ModelRecord>,
    pub storage: ModelMode,
    pub source_path: Option<String>,
    pub alignment: Option<Alignment>,
    pub source_frame: Option<SourceFrame>,
    pub scale_ppm: Option<Axes>,
    pub kicad_rotation: bool,
    /// Local transform from STEP file coordinates into the footprint's model frame.
    /// Native/linked models use `A · F`; imported KiCad bodies use `A_kicad · Scale(scale_ppm)`.
    pub model_to_footprint: Transform,
    /// Composed world pose in the `board/1` frame. Omitted on the bottom side when Board Setup
    /// declares no finished thickness (mechanical results never fabricate `t`).
    pub world_pose: Option<Transform>,
}

impl ResolvedModelBody {
    /// JSON representation for one resolved visible model body.
    pub fn inspect(&self, thickness_nm: Option<i64>) -> Value {
        let mut out = json!({
            "definition": self.definition,
            "storage": self.storage,
            "name": self.record.name,
            "license": self.record.license,
            "redistribution": self.record.redistribution,
            "source": self.record.source,
            "geometry": self.record.geometry,
            "model_to_footprint": transform_to_json(&self.model_to_footprint),
        });
        if let Some(source_path) = &self.source_path {
            out["source_path"] = json!(source_path);
        }
        if let Some(source_frame) = &self.source_frame {
            out["source_frame"] = json!(source_frame);
        }
        if let Some(alignment) = &self.alignment {
            out["alignment"] = json!(alignment);
        }
        if let Some(scale_ppm) = &self.scale_ppm {
            out["scale_ppm"] = json!(scale_ppm);
        }
        if self.kicad_rotation {
            out["kicad_rotation"] = json!(true);
        }
        if let Some(pose) = &self.world_pose {
            let mut pose_json = transform_to_json(pose);
            if let Some(thickness_nm) = thickness_nm {
                pose_json["thickness_nm"] = json!(thickness_nm);
            }
            out["world_pose"] = pose_json;
        }
        out
    }
}

/// Resolved 3D model metadata and composed world pose for one placed footprint, computed purely
/// from the immutable project snapshot (and optional installed catalog metadata) without reading
/// STEP bytes.
#[derive(Clone, Debug)]
pub struct ResolvedFootprintModel {
    pub footprint: String,
    pub reference: String,
    pub position: Point,
    pub rotation: u16,
    pub bottom: bool,
    pub status: ModelBindingStatus,
    pub definition: Option<Reference>,
    pub record: Option<Arc<ModelRecord>>,
    pub storage: Option<ModelMode>,
    pub alignment: Option<Alignment>,
    pub source_frame: Option<SourceFrame>,
    /// `A · F` (or `A_kicad · Scale` for a single imported body): model file coordinates into the
    /// footprint's model frame. Omitted when multiple distinct imported bodies are present; inspect
    /// [`Self::bodies`] for each body's transform.
    pub model_to_footprint: Option<Transform>,
    /// `P = T(x, -y, 0) · Rz(r) · S · A · F` in the `board/1` frame for a single body. Omitted on
    /// the bottom side when Board Setup declares no finished thickness (mechanical results never
    /// fabricate `t`), or when multiple bodies are present (see [`Self::bodies`]).
    pub world_pose: Option<Transform>,
    /// All visible resolved model bodies on this footprint (1 for native/linked bindings, 1+ for
    /// imported STEP bodies, empty when unbound, no_body or record_missing).
    pub bodies: Vec<ResolvedModelBody>,
    /// Declared finished thickness used for `world_pose`, when Board Setup declares one.
    pub thickness_nm: Option<i64>,
    /// Diagnostic note when the bound record is missing or cannot be verified against metadata.
    pub reason: Option<String>,
    /// Why `world_pose` is absent even though the binding is present (e.g. bottom side without
    /// declared finished board thickness).
    pub pose_unavailable_reason: Option<String>,
}

impl ResolvedFootprintModel {
    /// JSON representation published on placed footprints in `project.inspect` / MCP inspection.
    pub fn inspect(&self) -> Value {
        let mut out = json!({
            "binding": self.status.as_str(),
        });
        if let Some(definition) = &self.definition {
            out["definition"] = json!(definition);
        }
        if let Some(storage) = self.storage {
            out["storage"] = json!(storage);
        }
        if let Some(record) = &self.record {
            out["name"] = json!(record.name);
            out["license"] = json!(record.license);
            out["redistribution"] = json!(record.redistribution);
            out["source"] = json!(record.source);
            out["geometry"] = json!(record.geometry);
        }
        if let Some(source_frame) = &self.source_frame {
            out["source_frame"] = json!(source_frame);
        }
        if let Some(alignment) = &self.alignment {
            out["alignment"] = json!(alignment);
        }
        if let [body] = self.bodies.as_slice() {
            if let Some(source_path) = &body.source_path {
                out["source_path"] = json!(source_path);
            }
            if let Some(scale_ppm) = &body.scale_ppm {
                out["scale_ppm"] = json!(scale_ppm);
            }
            if body.kicad_rotation {
                out["kicad_rotation"] = json!(true);
            }
        }
        if let Some(local) = &self.model_to_footprint {
            out["model_to_footprint"] = transform_to_json(local);
        }
        if let Some(pose) = &self.world_pose {
            let mut pose_json = transform_to_json(pose);
            if let Some(thickness_nm) = self.thickness_nm {
                pose_json["thickness_nm"] = json!(thickness_nm);
            }
            out["world_pose"] = pose_json;
        }
        if !self.bodies.is_empty() {
            out["bodies"] = json!(self.bodies.iter().map(|body| body.inspect(self.thickness_nm)).collect::<Vec<_>>());
        }
        if let Some(reason) = &self.reason {
            out["reason"] = json!(reason);
        }
        if let Some(reason) = &self.pose_unavailable_reason {
            out["pose_unavailable_reason"] = json!(reason);
        }
        out
    }
}

/// Serialize a [`Transform`] with exact nanometre translation, linear axes and 4×4 mm matrix.
pub fn transform_to_json(transform: &Transform) -> Value {
    json!({
        "axes": transform.axes,
        "translation_nm": transform.translation_nm,
        "matrix_mm": transform.matrix_4x4_mm(),
    })
}

/// Resolve one placed footprint's 3D model metadata and composed world pose from the immutable
/// project snapshot and optional library catalog metadata. Never reads STEP bytes or touches disk.
pub(crate) fn resolve_footprint_model(project: &Project, footprint: &Footprint, catalog: Option<&Catalog>) -> ResolvedFootprintModel {
    let footprint_id = format!("footprint-{}", footprint.id);
    let reference = footprint.reference_on(project).unwrap_or("").to_owned();
    let position = Point { x_nm: footprint.x_nm, y_nm: footprint.y_nm };
    let declared_thickness_nm = project.board.setup.as_ref().and_then(|setup| setup.stackup().finished_thickness_nm);
    let base = |status: ModelBindingStatus| ResolvedFootprintModel {
        footprint: footprint_id.clone(),
        reference: reference.clone(),
        position,
        rotation: footprint.rotation,
        bottom: footprint.bottom,
        status,
        definition: None,
        record: None,
        storage: None,
        alignment: None,
        source_frame: None,
        model_to_footprint: None,
        world_pose: None,
        bodies: Vec::new(),
        thickness_nm: declared_thickness_nm,
        reason: None,
        pose_unavailable_reason: None,
    };

    let compute_world_pose = |local: &Transform, kicad_rotation: bool| match declared_thickness_nm {
        Some(thickness) => (Some(placement_world_pose(position, footprint.rotation, footprint.bottom, thickness, local, kicad_rotation)), None),
        None if !footprint.bottom => (Some(placement_world_pose(position, footprint.rotation, false, 0, local, kicad_rotation)), None),
        None => (None, Some("declare the finished board thickness in Board Setup to compute the bottom-side world pose".into())),
    };

    match select_footprint_model(project, footprint, catalog, true, None) {
        SelectedFootprintModel::NoBody => base(ModelBindingStatus::NoBody),
        SelectedFootprintModel::Unbound => base(ModelBindingStatus::Unbound),
        SelectedFootprintModel::RecordMissing { definition, mode, alignment, reason } => {
            let mut resolved = base(ModelBindingStatus::RecordMissing);
            resolved.definition = Some(definition);
            resolved.storage = mode;
            resolved.alignment = alignment;
            resolved.reason = Some(reason);
            resolved
        }
        SelectedFootprintModel::Native { definition, record, alignment, embedded, assigned: _ } => {
            let storage = if embedded { ModelMode::Embed } else { ModelMode::Link };
            // The same metadata-only payload check as `pcb.inspect_model_states`, so an embedded
            // model the project does not carry is never reported as resolved.
            let (status, reason) = match embedded.then(|| embedded_payload(project, &record)) {
                Some(Err((PayloadFault::GeometryUnavailable, reason))) => (ModelBindingStatus::GeometryUnavailable, Some(reason)),
                Some(Err((PayloadFault::HashMismatch, reason))) => (ModelBindingStatus::HashMismatch, Some(reason)),
                Some(Ok(_)) | None => (ModelBindingStatus::Resolved, None),
            };
            let source_frame = record.source_frame;
            let local = model_to_footprint_transform(alignment.as_ref(), source_frame.as_ref());
            let (world_pose, pose_unavailable_reason) = compute_world_pose(&local, false);
            let body = ResolvedModelBody {
                definition: definition.clone(),
                record: Arc::clone(&record),
                storage,
                source_path: None,
                alignment,
                source_frame,
                scale_ppm: None,
                kicad_rotation: false,
                model_to_footprint: local,
                world_pose,
            };
            ResolvedFootprintModel {
                footprint: footprint_id,
                reference,
                position,
                rotation: footprint.rotation,
                bottom: footprint.bottom,
                status,
                definition: Some(definition),
                record: Some(record),
                storage: Some(storage),
                alignment,
                source_frame,
                model_to_footprint: Some(local),
                world_pose,
                bodies: vec![body],
                thickness_nm: declared_thickness_nm,
                reason,
                pose_unavailable_reason,
            }
        }
        SelectedFootprintModel::Imported { bodies: selected_bodies, unavailable_reason } => {
            if selected_bodies.is_empty() {
                let mut resolved = base(ModelBindingStatus::GeometryUnavailable);
                resolved.reason = unavailable_reason;
                return resolved;
            }
            let mut pose_unavailable_reason = None;
            let mut bodies = Vec::with_capacity(selected_bodies.len());
            for item in selected_bodies {
                let storage = if item.embedded { ModelMode::Embed } else { ModelMode::Link };
                let local = imported_model_to_footprint_transform(item.alignment.as_ref(), item.body.scale_ppm);
                let (world_pose, unavailable) = compute_world_pose(&local, true);
                if pose_unavailable_reason.is_none() {
                    pose_unavailable_reason = unavailable;
                }
                bodies.push(ResolvedModelBody {
                    definition: item.record.reference(),
                    record: item.record,
                    storage,
                    source_path: item.body.source_path.clone(),
                    alignment: item.alignment,
                    source_frame: None,
                    scale_ppm: item.body.scale_ppm,
                    kicad_rotation: true,
                    model_to_footprint: local,
                    world_pose,
                });
            }
            if bodies.len() == 1 {
                let first = &bodies[0];
                ResolvedFootprintModel {
                    footprint: footprint_id,
                    reference,
                    position,
                    rotation: footprint.rotation,
                    bottom: footprint.bottom,
                    status: ModelBindingStatus::Imported,
                    definition: Some(first.definition.clone()),
                    record: Some(Arc::clone(&first.record)),
                    storage: Some(first.storage),
                    alignment: first.alignment,
                    source_frame: None,
                    model_to_footprint: Some(first.model_to_footprint),
                    world_pose: first.world_pose,
                    bodies,
                    thickness_nm: declared_thickness_nm,
                    reason: unavailable_reason,
                    pose_unavailable_reason,
                }
            } else {
                let first_storage = bodies.first().map(|b| b.storage);
                let uniform_storage = first_storage.filter(|s| bodies.iter().all(|b| b.storage == *s));
                ResolvedFootprintModel {
                    footprint: footprint_id,
                    reference,
                    position,
                    rotation: footprint.rotation,
                    bottom: footprint.bottom,
                    status: ModelBindingStatus::Imported,
                    definition: None,
                    record: None,
                    storage: uniform_storage,
                    alignment: None,
                    source_frame: None,
                    model_to_footprint: None,
                    world_pose: None,
                    bodies,
                    thickness_nm: declared_thickness_nm,
                    reason: unavailable_reason,
                    pose_unavailable_reason,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::parts::{PointNm, RotationMdeg, UpAxis};

    fn assert_transform_within_nm(actual: &Transform, expected: &Transform, tolerance_nm: i64) {
        for axis in 0..3 {
            for component in 0..3 {
                assert!(
                    (actual.axes[axis][component] - expected.axes[axis][component]).abs() < 1e-12,
                    "axis[{axis}][{component}]: actual {:?} vs expected {:?}",
                    actual.axes,
                    expected.axes
                );
            }
            let delta = (actual.translation_nm[axis] - expected.translation_nm[axis]).abs();
            assert!(
                delta <= tolerance_nm,
                "translation[{axis}]: actual {:?} vs expected {:?} (delta {delta} nm > {tolerance_nm} nm)",
                actual.translation_nm,
                expected.translation_nm
            );
        }
    }

    /// Required fixture: offset (1, 2, 0.5) mm + 90 deg Z on bottom side at (10, 10) mm rotated
    /// 180 deg, verified within 1 nm both without and with a Y-up + origin_offset SourceFrame.
    #[test]
    fn required_bottom_fixture_composes_source_frame_alignment_and_component_pose_within_1nm() {
        let position = Point { x_nm: 10_000_000, y_nm: 10_000_000 };
        let thickness_nm = 1_600_000;
        let alignment = Alignment {
            offset: Some(PointNm { x_nm: 1_000_000, y_nm: 2_000_000, z_nm: 500_000 }),
            rotation_mdeg: Some(RotationMdeg { x: 0, y: 0, z: 90_000 }),
        };

        // Case 1: Identity SourceFrame (Z-up, zero origin offset).
        let local = model_to_footprint_transform(Some(&alignment), None);
        let pose = component_pose(position, 180, true, thickness_nm, &local);
        let expected =
            Transform { axes: [[0.0, -1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, -1.0]], translation_nm: [11_000_000, -12_000_000, -2_100_000] };
        assert_transform_within_nm(&pose, &expected, 1);

        // Non-origin model point p = (3, 4, 2) mm transforms consistently.
        assert_eq!(pose.apply_point_nm([3_000_000, 4_000_000, 2_000_000]), [7_000_000, -15_000_000, -4_100_000]);

        // Case 2: Y-up + origin_offset SourceFrame composed with the same binding alignment & placement.
        let source_frame = SourceFrame { up_axis: Some(UpAxis::Y), origin_offset: Some(PointNm { x_nm: 100_000, y_nm: -200_000, z_nm: -350_000 }) };
        let local = model_to_footprint_transform(Some(&alignment), Some(&source_frame));
        let pose_with_sf = component_pose(position, 180, true, thickness_nm, &local);
        let expected_with_sf =
            Transform { axes: [[0.0, -1.0, 0.0], [0.0, 0.0, -1.0], [1.0, 0.0, 0.0]], translation_nm: [11_200_000, -12_100_000, -1_750_000] };
        assert_transform_within_nm(&pose_with_sf, &expected_with_sf, 1);
        assert_eq!(pose_with_sf.apply_point_nm([0, 350_000, 0]), [11_200_000, -12_100_000, -2_100_000]);
    }

    /// Rotation order (90°, 0, 90°) gives Rx(90°) · Rz(90°), distinct from fixed-axes Rz(90°) · Rx(90°).
    #[test]
    fn alignment_rotation_is_intrinsic_xyz() {
        let alignment = Alignment { offset: None, rotation_mdeg: Some(RotationMdeg { x: 90_000, y: 0, z: 90_000 }) };
        let tf = alignment.to_transform();
        assert_eq!(tf.apply_point_nm([1_000_000, 0, 0]), [0, 0, 1_000_000]);
        let sf = SourceFrame { up_axis: Some(UpAxis::Y), origin_offset: Some(PointNm { x_nm: 0, y_nm: 0, z_nm: -350_000 }) };
        assert_eq!(source_frame_transform(Some(sf)).apply_point_nm([0, 350_000, 0]), [0, 0, 0]);
    }
}
