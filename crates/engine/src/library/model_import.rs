//! Model import: STEP bytes and metadata into a validated `pcbcraft-model/1` record and its
//! content-addressed asset, without paths or file I/O. The headless command and the desktop
//! host both prepare through [`prepare`], so validation lives once
//! (`docs/design/3d-model-records.md`).
use super::{
    file_names,
    parts::{Geometry, GeometryKind, MAX_MODEL_BYTES, MODEL_FORMAT, ModelRecord, PointNm, Redistribution, SourceFrame, UpAxis},
    sources::{Documents, Kind, NativeSource},
};
use crate::{authoring::publishing::Publication, board::definition::Source};
use pcbcraft_geometry::{BoundingBox, StepRead};
use pcbcraft_units::MAX_LENGTH_NM;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;

/// Largest decoded STEP file `library.prepare_model_import` accepts inline. Base64 and JSON
/// framing must fit the 16 MiB MCP frame, as for [`crate::kicad_import`]'s text limit.
pub const MAX_TRANSPORT_BYTES: usize = 8 << 20;
/// Longest padded base64 text of [`MAX_TRANSPORT_BYTES`].
pub const MAX_TRANSPORT_BASE64: usize = MAX_TRANSPORT_BYTES.div_ceil(3) * 4;

/// File up axis as entered; `z` is the identity and is not stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    Z,
    Y,
}

/// What a person states about a model on import. `redistribution` and `source` are required:
/// they record a decision and provenance, so there is no default.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metadata {
    /// Portable item ID; when absent it is derived from `name` and must be new to the library.
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    pub license: String,
    pub redistribution: Redistribution,
    pub source: Source,
    #[serde(default)]
    pub up_axis: Option<Axis>,
    #[serde(default)]
    pub origin_offset: Option<PointNm>,
}

impl Metadata {
    /// Read the metadata object shared by `library.prepare_model_import` and
    /// `app.library_import_model`; unknown fields and missing required fields are refused.
    pub fn parse(value: &Value) -> Result<Self, String> {
        Self::deserialize(value).map_err(|error| format!("Invalid model metadata: {error}"))
    }

    /// The record ID: the given one, or one derived from `name` with the file-name slug rule.
    pub fn item_id(&self) -> String {
        self.id.clone().unwrap_or_else(|| file_names::slug(&self.name))
    }

    /// The canonical source frame: Z up and a zero offset are the identity and are omitted.
    fn source_frame(&self) -> Option<SourceFrame> {
        let up_axis = (self.up_axis == Some(Axis::Y)).then_some(UpAxis::Y);
        let origin_offset = self.origin_offset.filter(|offset| [offset.x_nm, offset.y_nm, offset.z_nm] != [0, 0, 0]);
        (up_axis.is_some() || origin_offset.is_some()).then_some(SourceFrame { up_axis, origin_offset })
    }
}

/// Length units the inspection names, as millimetres per unit; any other scale has no name.
const UNIT_NAMES: [(f64, &str); 6] =
    [(0.001, "micrometre"), (1.0, "millimetre"), (10.0, "centimetre"), (25.4, "inch"), (304.8, "foot"), (1000.0, "metre")];

/// Most placements that turn a body off the axes, or scale it, that one inspection measures in
/// the kernel. Each costs a body transform, and a small file can place one body 100,000 times.
const MAX_TURNED_PLACEMENTS: usize = 1_000;

/// How far a placement axis entry may be from 0 or ±1 and still count as on the axes.
const AXIS_TOLERANCE: f64 = 1e-12;

/// Most that the residue of a placement on the axes may move a point of its body, in nanometres,
/// for the body's own box to stand for the placed body.
const MAX_AXIS_DRIFT_NM: f64 = 0.5;

/// What the STEP reader saw in the file of a [`Prepared`] import, kept from the one read that
/// validates the file, so a caller can check the body before binding it.
#[derive(Clone, Debug, PartialEq)]
struct Inspection {
    /// Uses of a body in the file: one for each placement, so a part placed twice counts twice.
    solids: usize,
    /// Distinct bodies read.
    bodies: usize,
    /// Millimetres per file length unit, one entry for each body.
    length_units_mm: Vec<f64>,
    /// The box of every placed body in the model frame, or why there is none.
    bounds: Result<BoundingBox, String>,
}

impl Inspection {
    /// Summarise a completed read for a record with source frame `frame`. It measures the bodies
    /// the read holds, with the bounded work of [`world_bounds`], and never reads the file again.
    /// A box the source frame carries out of the supported range gives the reason instead.
    fn of(read: &StepRead, frame: Option<SourceFrame>) -> Self {
        Self {
            solids: read.placements.len(),
            bodies: read.bodies.len(),
            length_units_mm: read.length_units_mm.clone(),
            bounds: world_bounds(read, MAX_TURNED_PLACEMENTS).map(|bounds| model_frame(bounds, frame)).and_then(in_range),
        }
    }

    /// The fixed-shape `inspection` object of the reply: `solid_count`, `body_count`, each
    /// distinct file unit once in ascending order (named only when it is a common unit), and
    /// either `bounding_box` or `bounding_box_problem`, the other being null.
    fn report(&self) -> Value {
        let mut scales = self.length_units_mm.clone();
        scales.sort_by(f64::total_cmp);
        scales.dedup();
        let name = |scale: f64| UNIT_NAMES.iter().find(|(unit, _)| (scale - unit).abs() <= unit * 1e-9).map(|(_, name)| *name);
        let units: Vec<Value> = scales.iter().map(|scale| json!({"millimetres_per_unit":scale,"name":name(*scale)})).collect();
        let point = |[x_nm, y_nm, z_nm]: [i64; 3]| json!({"x_nm":x_nm,"y_nm":y_nm,"z_nm":z_nm});
        let (bounding_box, problem) = match &self.bounds {
            Ok(bounds) => (json!({"min_nm":point(bounds.min_nm),"max_nm":point(bounds.max_nm)}), Value::Null),
            Err(reason) => (Value::Null, json!(reason)),
        };
        json!({"solid_count":self.solids,"body_count":self.bodies,"length_units":units,"bounding_box":bounding_box,"bounding_box_problem":problem})
    }
}

/// For a placement that keeps an axis-aligned box on the axes (a move, quarter turns, a mirror):
/// the body axis each world axis takes and whether it is negated. `None` for any other placement,
/// such as a turn by 30° or a scale.
fn axis_map(axes: &[[f64; 3]; 3]) -> Option<[(usize, bool); 3]> {
    let mut map = [(0, false); 3];
    let mut used = [false; 3];
    for (world, slot) in map.iter_mut().enumerate() {
        let mut found = None;
        for (body, axis) in axes.iter().enumerate() {
            let entry = axis[world];
            if (entry.abs() - 1.0).abs() <= AXIS_TOLERANCE && found.is_none() {
                found = Some((body, entry < 0.0));
            } else if entry.abs() > AXIS_TOLERANCE {
                return None;
            }
        }
        let (body, negated) = found?;
        if std::mem::replace(&mut used[body], true) {
            return None;
        }
        *slot = (body, negated);
    }
    Some(map)
}

/// How far, in nanometres, the residue of a placement [`axis_map`] accepts can move a point of a
/// body whose own box is `measured`: each axis entry's distance from 0 or ±1 times the body's
/// reach along that axis, summed for each world axis, and the largest of the three sums. Zero
/// for exact axes, whatever the body.
fn axis_drift_nm(axes: &[[f64; 3]; 3], measured: &BoundingBox) -> f64 {
    let reach = |body: usize| measured.min_nm[body].unsigned_abs().max(measured.max_nm[body].unsigned_abs()) as f64;
    let residue = |entry: f64| entry.abs().min((entry.abs() - 1.0).abs());
    let drift = |world: usize| axes.iter().enumerate().map(|(body, axis)| residue(axis[world]) * reach(body)).sum::<f64>();
    (0..3).map(drift).fold(0.0, f64::max)
}

/// `bounds` when every corner lies in the range the geometry layer holds, [`MAX_LENGTH_NM`]
/// either side of zero: the range a body moved in the kernel is held to.
///
/// # Errors
///
/// The reason in words when a corner lies outside that range.
fn in_range(bounds: BoundingBox) -> Result<BoundingBox, String> {
    if bounds.min_nm.iter().chain(&bounds.max_nm).all(|value| value.unsigned_abs() <= MAX_LENGTH_NM.unsigned_abs()) {
        Ok(bounds)
    } else {
        Err("A placed solid reaches outside the supported range of 1 km from the origin, so the box is not measured.".into())
    }
}

/// The box of every placed body in the file's world frame, with bounded work. A placement that
/// keeps a box on the axes is measured from the body's own box, which is measured once for each
/// body; the result is within a nanometre of moving the body first. Any other placement moves
/// its body in the kernel and measures the turned surfaces, and at most `turned_limit` of those
/// are measured. A placement whose axis residue could move its body more than
/// [`MAX_AXIS_DRIFT_NM`] is one of those, which only a body hundreds of metres from its own
/// origin reaches.
///
/// # Errors
///
/// The reason in words when nothing is placed, when more than `turned_limit` placements need
/// the kernel, when the kernel cannot move or bound a body, or when the box reaches outside the
/// supported range.
fn world_bounds(read: &StepRead, turned_limit: usize) -> Result<BoundingBox, String> {
    let mut own: Vec<Option<BoundingBox>> = vec![None; read.bodies.len()];
    let mut turned = 0_usize;
    let mut out: Option<BoundingBox> = None;
    for placement in &read.placements {
        let body = read.bodies.get(placement.body).ok_or("A placement names no body of the file.")?;
        let mut on_axes = None;
        if let Some(map) = axis_map(&placement.transform.axes) {
            let measured = match own.get(placement.body).copied().flatten() {
                Some(measured) => measured,
                None => body.bounding_box().map_err(|error| error.to_string())?,
            };
            if let Some(slot) = own.get_mut(placement.body) {
                *slot = Some(measured);
            }
            if axis_drift_nm(&placement.transform.axes, &measured) <= MAX_AXIS_DRIFT_NM {
                on_axes = Some((map, measured));
            }
        }
        let placed = if let Some((map, measured)) = on_axes {
            let mut placed = measured;
            for (world, (axis, negated)) in map.into_iter().enumerate() {
                let (low, high) = if negated {
                    (measured.max_nm[axis].saturating_neg(), measured.min_nm[axis].saturating_neg())
                } else {
                    (measured.min_nm[axis], measured.max_nm[axis])
                };
                placed.min_nm[world] = low.saturating_add(placement.transform.translation_nm[world]);
                placed.max_nm[world] = high.saturating_add(placement.transform.translation_nm[world]);
            }
            placed
        } else {
            turned += 1;
            if turned > turned_limit {
                return Err(format!(
                    "The file turns more than {turned_limit} placed solids off the axes; the box is measured for at most {turned_limit} of them."
                ));
            }
            body.transformed(&placement.transform).and_then(|moved| moved.bounding_box()).map_err(|error| error.to_string())?
        };
        out = Some(out.map_or(placed, |so_far| so_far.union(&placed)));
    }
    in_range(out.ok_or_else(|| String::from("The reader placed no body to measure."))?)
}

/// Move a box from the file's world frame into the model frame, `F = T(origin_offset) · U`. The
/// Y-up turn maps a file point `(x, y, z)` to `(x, −z, y)`: a quarter turn, so the box of the
/// turned body is the turned box and nothing is lost to rounding. Without a frame the box is
/// returned unchanged.
fn model_frame(bounds: BoundingBox, frame: Option<SourceFrame>) -> BoundingBox {
    let BoundingBox { min_nm: [x0, y0, z0], max_nm: [x1, y1, z1] } = bounds;
    let (mut min_nm, mut max_nm) = if frame.is_some_and(|frame| frame.up_axis == Some(UpAxis::Y)) {
        ([x0, z1.saturating_neg(), y0], [x1, z0.saturating_neg(), y1])
    } else {
        ([x0, y0, z0], [x1, y1, z1])
    };
    if let Some(offset) = frame.and_then(|frame| frame.origin_offset) {
        for (axis, delta) in [offset.x_nm, offset.y_nm, offset.z_nm].into_iter().enumerate() {
            min_nm[axis] = min_nm[axis].saturating_add(delta);
            max_nm[axis] = max_nm[axis].saturating_add(delta);
        }
    }
    BoundingBox { min_nm, max_nm }
}

/// A validated record with the exact bytes it describes. Hosts write the asset, then the record.
#[derive(Clone, Debug)]
pub struct Prepared {
    record: ModelRecord,
    inspection: Inspection,
    documents: Documents,
    manifest: String,
    latest: u32,
    asset: String,
    bytes: Arc<[u8]>,
}

impl Prepared {
    /// The record as it will be published.
    pub fn record(&self) -> &ModelRecord {
        &self.record
    }

    /// Whether `metadata` describes this record, so an import naming it retries this capture.
    /// The revision and the file are not compared; the host checks the file's digest.
    pub fn matches(&self, metadata: &Metadata) -> bool {
        let record = &self.record;
        record.id == metadata.item_id()
            && record.name == metadata.name
            && record.license == metadata.license
            && record.redistribution == metadata.redistribution
            && record.source == metadata.source
            && record.source_frame == metadata.source_frame()
    }

    /// Portable result for MCP: the address, the record document, the asset's identity and the
    /// `inspection` of what the reader saw (solid and body counts, the file's length units and
    /// the box of the placed bodies in the model frame, in nanometres). The bytes are never
    /// echoed.
    pub fn inspect(&self) -> Value {
        let geometry = &self.record.geometry;
        json!({"address":{"library":self.record.library,"id":self.record.id,"revision":self.record.revision},
            "documents":self.documents,
            "asset":{"path":self.asset,"sha256":geometry.sha256,"size_bytes":geometry.size_bytes},
            "inspection":self.inspection.report(),"saved":false})
    }
}

impl Publication for Prepared {
    fn documents(&self) -> &Documents {
        &self.documents
    }
    fn manifest(&self) -> &str {
        &self.manifest
    }
    fn latest(&self) -> u32 {
        self.latest
    }
    fn reference(&self) -> super::parts::Reference {
        self.record.reference()
    }
    fn kind(&self) -> Kind {
        Kind::Model
    }
    fn asset(&self) -> Option<(&str, &[u8])> {
        Some((&self.asset, &self.bytes))
    }
}

/// JSON schema of the metadata object, published by both import commands.
pub fn metadata_schema() -> Value {
    let text = |max: usize| json!({"type":"string","minLength":1,"maxLength":max});
    let axis = json!({"type":"integer","minimum":-super::parts::MAX_ORIGIN_OFFSET_NM,"maximum":super::parts::MAX_ORIGIN_OFFSET_NM});
    json!({"type":"object","additionalProperties":false,"required":["name","license","redistribution","source"],"properties":{
        "id":{"type":"string","minLength":1,"maxLength":64,"pattern":"^[a-z0-9]([a-z0-9-]*[a-z0-9])?$"},
        "name":text(64),"license":text(128),
        "redistribution":{"type":"string","enum":["allowed","not_allowed","unknown"]},
        "source":{"type":"object","additionalProperties":false,"required":["kind","reference","locator"],
            "properties":{"kind":text(64),"reference":text(2048),"locator":text(1024)}},
        "up_axis":{"type":"string","enum":["z","y"]},
        "origin_offset":{"type":"object","additionalProperties":false,"required":["x_nm","y_nm","z_nm"],
            "properties":{"x_nm":axis,"y_nm":axis,"z_nm":axis}}},
        "description":"Model record metadata: optional portable id (derived from name when omitted, and then it must be new), name, license, redistribution (allowed, not_allowed or unknown; no default), source {kind, reference, locator}, optional up_axis (z default, or y) and origin_offset in nanometres"})
}

/// Decode the inline STEP of `library.prepare_model_import`, refusing more than
/// [`MAX_TRANSPORT_BYTES`] before decoding.
pub fn decode_inline(text: &str) -> Result<Vec<u8>, String> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let too_large = || {
        format!(
            "Inline STEP is limited to {} MiB so the request fits the MCP frame; import a larger file from a path with app.library_import_model in the desktop app.",
            MAX_TRANSPORT_BYTES >> 20
        )
    };
    if text.len() > MAX_TRANSPORT_BASE64 {
        return Err(too_large());
    }
    let bytes = STANDARD.decode(text).map_err(|error| format!("`step_base64` is not standard padded base64: {error}"))?;
    if bytes.len() > MAX_TRANSPORT_BYTES {
        return Err(too_large());
    }
    Ok(bytes)
}

/// Highest known revision of the metadata's record ID: in the destination contents or `known`,
/// the loaded catalog's highest revision of it, whichever is later.
pub fn latest_revision(destination: &NativeSource, known: u32, metadata: &Metadata) -> u32 {
    let id = metadata.item_id();
    let local = destination.items().iter().filter(|item| item.key.kind == Kind::Model && item.key.id == id).map(|item| item.key.revision).max();
    local.unwrap_or(0).max(known)
}

/// Run `library.prepare_model_import` on checked parameters: transported destination documents,
/// metadata and inline STEP. Writes nothing and accepts no path.
pub fn execute(params: &Value, catalog: &super::sources::Catalog) -> Result<Value, String> {
    let metadata = Metadata::parse(&params["metadata"])?;
    let bytes = decode_inline(params["step_base64"].as_str().unwrap_or_default())?;
    let documents: Documents = serde_json::from_value(params["documents"].clone()).map_err(|error| error.to_string())?;
    let destination = NativeSource::load(&documents)?;
    if !destination.problems().is_empty() {
        return Err(destination.problems().join("\n"));
    }
    let manifest = documents.get("library.json").ok_or("Missing library manifest")?;
    let latest = latest_revision(&destination, catalog.highest_revision(destination.library(), Kind::Model, &metadata.item_id()), &metadata);
    let base = params["base_revision"].as_u64().and_then(|revision| u32::try_from(revision).ok());
    prepare(&bytes, &metadata, &destination, manifest, latest, base, params["allow_older"] == true).map(|prepared| prepared.inspect())
}

/// Refuse an empty file or one larger than a record may describe, before reading it.
pub fn check_size(len: usize) -> Result<(), String> {
    if len == 0 {
        return Err("The STEP file is empty.".into());
    }
    if len as u64 > MAX_MODEL_BYTES {
        return Err(format!("The STEP file is larger than 64 MiB ({len} bytes); a model record describes at most {MAX_MODEL_BYTES} bytes."));
    }
    Ok(())
}

/// Read the STEP bytes and refuse a file the reader rejects, one with no solid, or one with any
/// refused solid (the contract's `unreadable`: a partial read is never used). It is the reader the
/// 3D views use, so an edge trim may be fitted within the file's tolerance. An accepted file gives
/// the [`Inspection`] of that same read, with its box in the model frame of `frame`, so the file
/// is read once. Slow on large files; never call it on the editor loop.
fn check_step(bytes: &[u8], frame: Option<SourceFrame>) -> Result<Inspection, String> {
    let read = pcbcraft_geometry::read_step_preview(bytes).map_err(|error| format!("The STEP file cannot be imported ({error})."))?;
    if let Some(first) = read.refused.first() {
        return Err(format!(
            "The STEP file cannot be imported (unreadable): {} solid item(s) were refused, the first #{} ({}: {}).",
            read.refused.len(),
            first.entity,
            first.code,
            first.message
        ));
    }
    if read.bodies.is_empty() {
        return Err("The STEP file cannot be imported (unreadable): it contains no solid.".into());
    }
    Ok(Inspection::of(&read, frame))
}

/// Refuse an import into `library` that would silently become a new revision of an existing
/// model: with `latest > 0` an ID derived from the name is refused (pass `id`), and an explicit
/// `id` needs a `base_revision` of at least `latest`, or `allow_older`. A `base_revision` newer
/// than `latest` also passes, and the import still becomes revision `latest + 1`. Each refusal names the
/// parameter to pass and the revision the import would become. Cheap; hosts may run it before
/// reading the file, against the revisions they know of.
pub fn check_revision(metadata: &Metadata, library: &str, latest: u32, base: Option<u32>, allow_older: bool) -> Result<(), String> {
    let id = metadata.item_id();
    if metadata.id.is_none() && latest > 0 {
        return Err(format!(
            "A model with ID {id:?} already exists in {library}. Pass `id` to publish a new revision of it, or choose another name."
        ));
    }
    if latest == 0 || allow_older {
        return Ok(());
    }
    let next = latest.saturating_add(1);
    match base {
        None => Err(format!(
            "Model {id:?} already has revision {latest} in {library}, so this import would be revision {next}. Pass `base_revision: {latest}` to confirm it is based on revision {latest}, or `allow_older: true` to import it anyway."
        )),
        Some(base) if base < latest => Err(format!(
            "`base_revision` {base} is older than revision {latest} of model {id:?} in {library}; importing may omit its changes. Pass `base_revision: {latest}`, or `allow_older: true` to import it anyway as revision {next}."
        )),
        Some(_) => Ok(()),
    }
}

/// Validate `bytes` and `metadata` and allocate the next revision in the library that
/// `manifest` names, without writing anything. `destination` is that library's current
/// contents and chooses the record's file name; `latest` is the highest known revision of the
/// ID. A new ID is r1. An existing ID gets `latest + 1`, and an import not based on `latest`
/// needs `allow_older`, as for other publications. An ID derived from the name must be new, and
/// content identical to the destination's latest revision is refused rather than duplicated.
/// The cheap checks (size, destination, revision rules, record) run before the slow STEP read.
pub fn prepare(
    bytes: &[u8],
    metadata: &Metadata,
    destination: &NativeSource,
    manifest: &str,
    latest: u32,
    base: Option<u32>,
    allow_older: bool,
) -> Result<Prepared, String> {
    check_size(bytes.len())?;
    let library = crate::authoring::publishing::destination(manifest)?;
    if destination.library() != library {
        return Err("The destination documents do not match the library manifest.".into());
    }
    let id = metadata.item_id();
    check_revision(metadata, &library, latest, base, allow_older)?;
    let revision = latest.checked_add(1).filter(|revision| *revision < u32::MAX - 1).ok_or("Library revision limit reached.")?;
    let record = ModelRecord {
        format: MODEL_FORMAT.into(),
        library,
        id,
        revision,
        name: metadata.name.clone(),
        license: metadata.license.clone(),
        source: metadata.source.clone(),
        redistribution: metadata.redistribution,
        geometry: Geometry { kind: GeometryKind::Step, sha256: format!("{:x}", Sha256::digest(bytes)), size_bytes: bytes.len() as u64 },
        source_frame: metadata.source_frame(),
    };
    record.validate()?;
    let inspection = check_step(bytes, record.source_frame)?;
    if let Some(previous) =
        destination.items().iter().filter_map(|item| item.model()).filter(|model| model.id == record.id).max_by_key(|model| model.revision)
        && (ModelRecord { revision: previous.revision, ..record.clone() }) == *previous
    {
        return Err(format!("This model is already published as r{} with the same file and metadata.", previous.revision));
    }
    let text = record.encode()?;
    let path = file_names::path(Some(destination), Kind::Model, &record.id, &record.name, record.revision)?;
    let documents = Documents::from([(path, text)]);
    let mut complete = documents.clone();
    complete.insert("library.json".into(), manifest.into());
    let parsed = NativeSource::load(&complete)?;
    if !parsed.problems().is_empty() {
        return Err(parsed.problems().join("\n"));
    }
    let asset = format!("models/assets/{}.step", record.geometry.sha256);
    Ok(Prepared { record, inspection, documents, manifest: manifest.into(), latest, asset, bytes: bytes.into() })
}

#[cfg(test)]
mod tests;
