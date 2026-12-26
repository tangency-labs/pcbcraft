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

/// A validated record with the exact bytes it describes. Hosts write the asset, then the record.
#[derive(Clone, Debug)]
pub struct Prepared {
    record: ModelRecord,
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

    /// Portable result for MCP: the address, the record document and the asset's identity.
    /// The bytes are never echoed.
    pub fn inspect(&self) -> Value {
        let geometry = &self.record.geometry;
        json!({"address":{"library":self.record.library,"id":self.record.id,"revision":self.record.revision},
            "documents":self.documents,
            "asset":{"path":self.asset,"sha256":geometry.sha256,"size_bytes":geometry.size_bytes},"saved":false})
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
/// 3D views use, so an edge trim may be fitted within the file's tolerance. Slow on large
/// files; never call it on the editor loop.
fn check_step(bytes: &[u8]) -> Result<(), String> {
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
    Ok(())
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
    check_step(bytes)?;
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
    Ok(Prepared { record, documents, manifest: manifest.into(), latest, asset, bytes: bytes.into() })
}

#[cfg(test)]
mod tests;
