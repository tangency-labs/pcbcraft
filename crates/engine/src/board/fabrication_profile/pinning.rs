//! Project-level immutable fabrication profile pinning and single-board adoption.
//!
//! A project may pin validated portable fabrication profiles in its catalog and a board may pin
//! at most one exact `(profile, revision, digest)` tuple. Pinning is atomic and one undo step,
//! never rewrites design rules or geometry, and remains valid offline even if the profile
//! identity is later retired from new selection.

use super::{
    BoundedWriter, CANONICAL_LENGTH_UNIT, CANONICAL_RATIO_UNIT, CANONICAL_SIZE_ERROR, CURRENT_FORMAT, FabricationProfile, MAX_OFFERED_STACKUPS,
    MAX_PROFILE_BYTES, keyed_list,
};
use crate::{CommandError, Project, board::view::BoardView};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    sync::Arc,
};
use uuid::Uuid;

/// Pin an immutable fabrication profile revision in the project, or retire a profile identity.
pub const SET_FABRICATION_PROFILE: &str = "pcb.set_fabrication_profile";
/// Pin one exact fabrication profile revision on a board, or clear the board's pin with null.
pub const PIN_FABRICATION_PROFILE: &str = "pcb.pin_fabrication_profile";

/// Maximum distinct fabrication profile identities (active, retired or watermarked) per project.
pub const MAX_PROFILES: usize = 64;
/// Maximum retained fabrication profile revision payloads per project.
pub const MAX_REVISIONS: usize = 64;
/// Maximum combined canonical JSON size across all retained revisions in one project (8 MiB).
pub const MAX_CATALOG_BYTES: usize = 8 * 1024 * 1024;

/// A board's single pinned fabrication profile choice.
///
/// The board records exact profile identity, content revision and canonical SHA-256 digest so
/// saved files never silently drift to a newer or tampered profile revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Adoption {
    /// Stable profile identity from the project's pinned fabrication profile catalog.
    pub profile: Uuid,
    /// Exact positive content revision pinned on the board.
    pub revision: u32,
    /// Lowercase 64-hex SHA-256 digest of the pinned revision's canonical JSON export.
    pub digest: String,
}

impl Adoption {
    /// Check structural invariants without consulting a project catalog.
    pub fn validate_shape(&self) -> Result<(), String> {
        if self.profile.is_nil() || self.revision == 0 {
            return Err("Fabrication profile pin requires a non-nil profile UUID and positive revision.".into());
        }
        if !is_sha256_hex(&self.digest) {
            return Err("Fabrication profile pin digest must be a 64-character lowercase hexadecimal SHA-256.".into());
        }
        Ok(())
    }
}

/// Latest authored revision and retirement state for one fabrication profile identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileHead {
    /// Stable fabrication profile identity.
    pub profile: Uuid,
    /// Highest authored revision for this identity.
    pub revision: u32,
    /// Retired identities remain unavailable for new pins without invalidating existing board pins.
    pub removed: bool,
}

/// Monotonic revision watermark retained after an authored pin is undone so the same revision
/// number cannot later be reissued with different content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionWatermark {
    /// Stable fabrication profile identity.
    pub profile: Uuid,
    /// Highest issued revision for this identity when above any current head.
    pub revision: u32,
}

/// Project-owned immutable fabrication profile catalog, sorted by profile identity and revision.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    /// Latest authored revision and retirement status per profile identity, sorted by `profile`.
    #[serde(deserialize_with = "keyed_list")]
    pub heads: Vec<ProfileHead>,
    /// Issued revision floors retained across Undo so undone revisions cannot be reissued.
    #[serde(default, deserialize_with = "nonempty_watermarks", skip_serializing_if = "Vec::is_empty")]
    pub revision_watermarks: Vec<RevisionWatermark>,
    /// Retained immutable profile payloads, sorted by `(id, revision)`.
    #[serde(serialize_with = "serialize_revisions", deserialize_with = "deserialize_revisions")]
    pub revisions: Vec<Arc<FabricationProfile>>,
}

/// Metered validator used by native project saving so one encoder step inspects at most one
/// retained fabrication profile revision.
#[derive(Default)]
pub(crate) struct CatalogValidation {
    phase: u8,
    index: usize,
    total_bytes: usize,
}

impl CatalogValidation {
    /// Validate one bounded unit of the fabrication profile catalog. Returns true when complete.
    pub(crate) fn step(&mut self, catalog: &Catalog, adoption: Option<&Adoption>) -> Result<bool, String> {
        match self.phase {
            0 => {
                catalog.validate_envelope()?;
                self.phase = 1;
                self.index = 0;
                self.total_bytes = 0;
            }
            1 => {
                if let Some(revision) = catalog.revisions.get(self.index) {
                    let bytes = revision.validate_and_measure()?;
                    self.total_bytes = self.total_bytes.saturating_add(bytes);
                    if self.total_bytes > MAX_CATALOG_BYTES {
                        return Err("The fabrication profiles of one project may carry at most 8 MiB in canonical JSON.".into());
                    }
                    self.index += 1;
                } else {
                    self.phase = 2;
                }
            }
            2 => {
                catalog.validate_references(adoption)?;
                return Ok(true);
            }
            _ => return Err("Unexpected fabrication profile catalog validation phase.".into()),
        }
        Ok(false)
    }
}

/// Metered encoder used by native project saving so one encoder step serializes at most one
/// retained fabrication profile revision.
#[derive(Default)]
pub(crate) struct CatalogEncoding {
    phase: u8,
    index: usize,
}

impl CatalogEncoding {
    /// Serialize one bounded unit of the fabrication profile catalog. Returns true when closed.
    pub(crate) fn step(&mut self, out: &mut impl Write, catalog: &Catalog) -> Result<bool, String> {
        match self.phase {
            0 => {
                emit(out, b"{\"heads\":")?;
                compact(out, &catalog.heads)?;
                if !catalog.revision_watermarks.is_empty() {
                    emit(out, b",\"revision_watermarks\":")?;
                    compact(out, &catalog.revision_watermarks)?;
                }
                emit(out, b",\"revisions\":[")?;
                self.phase = 1;
                self.index = 0;
            }
            1 => {
                if let Some(revision) = catalog.revisions.get(self.index) {
                    if self.index > 0 {
                        emit(out, b",")?;
                    }
                    compact(out, revision.as_ref())?;
                    self.index += 1;
                } else {
                    emit(out, b"]}")?;
                    return Ok(true);
                }
            }
            _ => return Err("Unexpected fabrication profile catalog encoding phase.".into()),
        }
        Ok(false)
    }
}

/// Parsed request payload for [`PIN_FABRICATION_PROFILE`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PinRequest {
    pub profile: Uuid,
    pub revision: u32,
    pub digest: Option<String>,
}

/// Streaming `Write` sink that feeds bytes into a SHA-256 hasher without allocating a buffer.
struct Sha256Writer(Sha256);

impl Write for Sha256Writer {
    /// Update the incremental SHA-256 state with `buf`.
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }

    /// Hashing holds no buffered output.
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl FabricationProfile {
    /// Compute the lowercase 64-hex SHA-256 digest of this profile's canonical JSON export.
    pub fn digest(&self) -> Result<String, String> {
        self.validate_fields()?;
        let hasher = self.write_canonical_bounded(Sha256Writer(Sha256::new()))?;
        Ok(format!("{:x}", hasher.0.finalize()))
    }

    /// Validate all fields and return the exact canonical JSON byte count within [`MAX_PROFILE_BYTES`].
    pub(super) fn validate_and_measure(&self) -> Result<usize, String> {
        self.validate_fields()?;
        let mut writer = BoundedWriter::new(std::io::sink(), MAX_PROFILE_BYTES);
        if let Err(err) = serde_json::to_writer_pretty(&mut writer, self) {
            return Err(if writer.exceeded { CANONICAL_SIZE_ERROR.into() } else { err.to_string() });
        }
        if let Err(err) = writer.write_all(b"\n") {
            return Err(if writer.exceeded { CANONICAL_SIZE_ERROR.into() } else { err.to_string() });
        }
        Ok(writer.written)
    }
}

impl Catalog {
    /// Whether there is neither authored content nor reserved revision identity to persist.
    pub fn is_empty(&self) -> bool {
        self.heads.is_empty() && self.revision_watermarks.is_empty() && self.revisions.is_empty()
    }

    /// Look up the latest authored head for one profile identity.
    pub fn head(&self, profile: Uuid) -> Option<&ProfileHead> {
        self.heads.binary_search_by_key(&profile, |head| head.profile).ok().map(|index| &self.heads[index])
    }

    /// Resolve one exact immutable revision. No lookup ever substitutes a newer revision.
    pub fn get(&self, profile: Uuid, revision: u32) -> Option<&FabricationProfile> {
        self.revisions.binary_search_by_key(&(profile, revision), |item| (item.id, item.revision)).ok().map(|index| self.revisions[index].as_ref())
    }

    /// Highest issued revision for one identity, including revisions whose pin has been undone.
    pub(crate) fn issued_revision(&self, id: Uuid) -> u32 {
        let head = self.head(id).map_or(0, |head| head.revision);
        let mark = self.revision_watermarks.binary_search_by_key(&id, |m| m.profile).ok().map_or(0, |i| self.revision_watermarks[i].revision);
        head.max(mark)
    }

    /// Merge issuance from the snapshot being left, keeping only watermarks above restored heads.
    fn retained_watermarks(&self, previous: &Self) -> Vec<RevisionWatermark> {
        let mut issued = BTreeMap::<Uuid, u32>::new();
        for (id, revision) in self
            .revision_watermarks
            .iter()
            .map(|mark| (mark.profile, mark.revision))
            .chain(previous.revision_watermarks.iter().map(|mark| (mark.profile, mark.revision)))
            .chain(previous.heads.iter().map(|head| (head.profile, head.revision)))
        {
            issued.entry(id).and_modify(|value| *value = (*value).max(revision)).or_insert(revision);
        }
        issued
            .into_iter()
            .filter(|(id, revision)| self.head(*id).is_none_or(|head| head.revision < *revision))
            .map(|(profile, revision)| RevisionWatermark { profile, revision })
            .collect()
    }

    /// Validate bounds, canonical ordering, retained revisions, total byte ceiling and board pin.
    pub fn validate(&self, adoption: Option<&Adoption>) -> Result<(), String> {
        let mut validation = CatalogValidation::default();
        while !validation.step(self, adoption)? {}
        Ok(())
    }

    /// Check bounded identity and revision tables before inspecting revision payloads.
    fn validate_envelope(&self) -> Result<(), String> {
        if self.heads.len() > MAX_PROFILES || self.revision_watermarks.len() > MAX_PROFILES || self.revisions.len() > MAX_REVISIONS {
            return Err(format!("A project may retain at most {MAX_PROFILES} fabrication profile identities and {MAX_REVISIONS} revisions."));
        }
        let identities: BTreeSet<_> =
            self.heads.iter().map(|head| head.profile).chain(self.revision_watermarks.iter().map(|mark| mark.profile)).collect();
        if identities.len() > MAX_PROFILES {
            return Err(format!("A project may retain at most {MAX_PROFILES} fabrication profile identities and {MAX_REVISIONS} revisions."));
        }
        if self.heads.windows(2).any(|pair| pair[0].profile >= pair[1].profile)
            || self.heads.iter().any(|head| head.profile.is_nil() || head.revision == 0)
            || self.revisions.windows(2).any(|pair| (pair[0].id, pair[0].revision) >= (pair[1].id, pair[1].revision))
            || self.revisions.iter().any(|rev| rev.id.is_nil() || rev.revision == 0)
        {
            return Err("Fabrication profile identities and revisions must be non-nil, positive, unique and sorted.".into());
        }
        if self.revision_watermarks.windows(2).any(|pair| pair[0].profile >= pair[1].profile)
            || self
                .revision_watermarks
                .iter()
                .any(|mark| mark.profile.is_nil() || mark.revision == 0 || self.head(mark.profile).is_some_and(|head| head.revision >= mark.revision))
        {
            return Err("Fabrication profile revision watermarks must be non-nil, positive, sorted, unique and above their authored heads.".into());
        }
        for rev in &self.revisions {
            let Some(head) = self.head(rev.id) else {
                return Err("Every retained fabrication profile revision must have a matching profile head.".into());
            };
            if rev.revision > head.revision {
                return Err("A retained fabrication profile revision cannot exceed its profile head revision.".into());
            }
        }
        Ok(())
    }

    /// Ensure active heads resolve to pinned revisions and the board pin's digest matches.
    fn validate_references(&self, adoption: Option<&Adoption>) -> Result<(), String> {
        for head in self.heads.iter().filter(|head| !head.removed) {
            if self.get(head.profile, head.revision).is_none() {
                return Err("An available fabrication profile is missing its latest revision.".into());
            }
        }
        if let Some(adoption) = adoption {
            adoption.validate_shape()?;
            let pinned = self
                .get(adoption.profile, adoption.revision)
                .ok_or("Board fabrication profile pin must reference a pinned profile revision in the project.")?;
            let actual = pinned.digest()?;
            if actual != adoption.digest {
                return Err("Board fabrication profile digest does not match the pinned profile revision.".into());
            }
        }
        Ok(())
    }

    /// Release unreferenced superseded or retired payloads while retaining every active head and
    /// any board-pinned revision. Older Undo snapshots keep their own shared `Arc` payloads.
    fn cleanup(&mut self, adoption: Option<&Adoption>) {
        let heads = &self.heads;
        self.revisions.retain(|record| {
            adoption.is_some_and(|pin| pin.profile == record.id && pin.revision == record.revision)
                || heads
                    .binary_search_by_key(&record.id, |head| head.profile)
                    .is_ok_and(|i| !heads[i].removed && heads[i].revision == record.revision)
        });
    }
}

impl Project {
    /// Retain issued fabrication profile revision watermarks across Undo/Redo without keeping
    /// undone payloads. A watermark-only catalog keeps the storage metadata required to save it.
    pub(crate) fn with_fabrication_profile_watermarks(mut project: Arc<Self>, previous: &Self) -> Arc<Self> {
        if previous.fabrication_profiles.is_empty() || Arc::ptr_eq(&project.fabrication_profiles, &previous.fabrication_profiles) {
            return project;
        }
        let watermarks = project.fabrication_profiles.retained_watermarks(&previous.fabrication_profiles);
        if watermarks == project.fabrication_profiles.revision_watermarks {
            return project;
        }
        let next = Arc::make_mut(&mut project);
        Arc::make_mut(&mut next.fabrication_profiles).revision_watermarks = watermarks;
        next.adopt_occurrence_metadata(previous);
        if next.layout.is_none()
            && let Some(layout) = &previous.layout
        {
            let same_board = next.board_target() == previous.board_target();
            next.layout = Some(crate::persistence::layout::Layout { root: layout.root.clone(), folder: None });
            next.refresh_board_folder();
            if same_board && let Some(current) = &mut next.layout {
                current.folder = layout.folder.clone();
            }
        }
        project
    }

    /// Project-owned pinned fabrication profiles and revision watermarks.
    pub fn fabrication_profiles(&self) -> &Catalog {
        &self.fabrication_profiles
    }
}

impl<'a> BoardView<'a> {
    /// The board's exact pinned fabrication profile identity, revision and digest, if any.
    pub fn fabrication_profile(self) -> Option<&'a Adoption> {
        self.project().board.fabrication_profile.as_ref()
    }

    /// Resolve the board's exact pinned fabrication profile content from the project catalog.
    pub fn pinned_fabrication_profile(self) -> Option<&'a FabricationProfile> {
        let adoption = self.fabrication_profile()?;
        self.project().fabrication_profiles.get(adoption.profile, adoption.revision)
    }
}

/// Published schema for the `content` parameter of [`SET_FABRICATION_PROFILE`].
pub(crate) fn content_schema() -> Value {
    let text = |max: usize| {
        json!({"type": "string", "minLength": 1, "maxLength": max, "allOf": [
            {"not": {"pattern": r"^[\s\u0085]|[\s\u0085]$"}}, {"not": {"pattern": r"[\u0000-\u001f\u007f-\u009f]"}}
        ]})
    };
    let locator = json!({"allOf":[text(1024), {"not":{"pattern":r"^([fF][iI][lL][eE]:|[/\\]|~[/\\]|[A-Za-z]:[/\\])|^(?:(?!://).)*://[^/?#]*@"}}]});
    let provenance = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["document"],
        "properties": {
            "document": text(200),
            "revision": text(80),
            "locator": locator
        }
    });
    let mut setup = super::BoardSetup::schema();
    if let Some(materials) = setup.pointer_mut("/properties/materials/items/properties").and_then(Value::as_object_mut) {
        materials.insert("source".into(), provenance.clone());
        for report in ["tg", "dielectric", "thermal_conductivity", "cte", "dielectric_strength", "cti"] {
            if let Some(props) = materials.get_mut(report).and_then(|v| v.pointer_mut("/items/properties")).and_then(Value::as_object_mut) {
                props.insert("source".into(), provenance.clone());
            }
        }
    }
    json!({
        "oneOf": [
            {"type": "null"},
            {
                "type": "object",
                "additionalProperties": false,
                "required": ["format", "id", "revision", "name", "version_date", "provenance", "units", "constraints"],
                "properties": {
                    "format": {"const": CURRENT_FORMAT},
                    "id": crate::non_nil_uuid_schema(),
                    "revision": {"type": "integer", "minimum": 1, "maximum": u32::MAX},
                    "name": text(80),
                    "fabricator": text(80),
                    "process": text(80),
                    "version_date": {"type": "string", "format": "date", "pattern": r"^(19[0-9]{2}|[2-9][0-9]{3})-[0-9]{2}-[0-9]{2}(?![\s\S])"},
                    "provenance": provenance,
                    "units": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["length", "ratio"],
                        "properties": {
                            "length": {"const": CANONICAL_LENGTH_UNIT},
                            "ratio": {"const": CANONICAL_RATIO_UNIT}
                        }
                    },
                    "constraints": super::command_schema::constraints(),
                    "offered_stackups": {
                        "type": "array",
                        "maxItems": MAX_OFFERED_STACKUPS,
                        "items": {"type": "object", "additionalProperties": false, "required": ["id", "name", "setup"], "properties": {
                            "id": crate::non_nil_uuid_schema(), "name": text(80), "setup": setup,
                            "min_finished_thickness_nm": {"type":"integer", "minimum":1, "maximum":super::MAX_DIMENSION_NM},
                            "max_finished_thickness_nm": {"type":"integer", "minimum":1, "maximum":super::MAX_DIMENSION_NM}
                        }}
                    }
                }
            }
        ]
    })
}

/// Published schema for the `pin` parameter of [`PIN_FABRICATION_PROFILE`].
pub(crate) fn pin_schema() -> Value {
    json!({
        "oneOf": [
            {"type": "null"},
            {
                "type": "object",
                "additionalProperties": false,
                "required": ["profile", "revision"],
                "properties": {
                    "profile": crate::non_nil_uuid_schema(),
                    "revision": {"type": "integer", "minimum": 1, "maximum": u32::MAX},
                    "digest": {"type": "string", "pattern": r"^[0-9a-f]{64}(?![\s\S])"}
                }
            }
        ]
    })
}

/// Decode and validate the `content` parameter of [`SET_FABRICATION_PROFILE`] through the same
/// strict portable codec used for standalone fabrication profile files.
pub(crate) fn parse_command_content(value: &Value) -> Result<Option<FabricationProfile>, String> {
    if value.is_null() {
        return Ok(None);
    }
    if !value.is_object() {
        return Err("must be a fabrication profile object or null to retire the profile".into());
    }
    // Bound the decoded command before allocating a private copy. JSON Schema's integer type
    // includes integral decimals; normalize those on the command wire, never in portable files.
    serde_json::to_writer(BoundedWriter::new(std::io::sink(), MAX_PROFILE_BYTES), value).map_err(|e| e.to_string())?;
    let mut content = value.clone();
    normalize_command_integers(&mut content);
    if command_uuid(&content["id"]).is_none() {
        return Err("id must identify a fabrication profile by non-nil hyphenated UUID".into());
    }
    let bytes = serde_json::to_vec(&content).map_err(|error| error.to_string())?;
    FabricationProfile::decode(&bytes).map(Some)
}

/// Leave fractional numbers for the typed codec to refuse; never round them to an integer.
fn normalize_command_integers(value: &mut Value) {
    match value {
        Value::Object(map) => map.values_mut().for_each(normalize_command_integers),
        Value::Array(list) => list.iter_mut().for_each(normalize_command_integers),
        Value::Number(_) if value.is_f64() => {
            if let Some(integer) = super::super::assembly_profile::integer(value) {
                *value = json!(integer);
            }
        }
        _ => {}
    }
}

/// The command contract uses the hyphenated UUID form, with either letter case.
pub(crate) fn command_uuid(value: &Value) -> Option<Uuid> {
    let text = value.as_str()?;
    let id = Uuid::parse_str(text).ok()?;
    (!id.is_nil() && text.len() == 36).then_some(id)
}

/// Parse and validate the `pin` parameter of [`PIN_FABRICATION_PROFILE`].
pub(crate) fn parse_pin(value: &Value) -> Result<Option<PinRequest>, String> {
    if value.is_null() {
        return Ok(None);
    }
    let object = value.as_object().ok_or("must be a pin object with profile and revision, or null to unpin")?;
    for key in object.keys() {
        if !matches!(key.as_str(), "profile" | "revision" | "digest") {
            return Err(format!("pin has unknown field `{key}`"));
        }
    }
    let profile_val = object.get("profile").ok_or("pin requires `profile`")?;
    let profile = command_uuid(profile_val).ok_or("pin `profile` must be a non-nil hyphenated UUID")?;
    let revision_val = object.get("revision").ok_or("pin requires `revision`")?;
    let revision = super::super::assembly_profile::integer(revision_val)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n > 0)
        .ok_or("pin `revision` must be a positive integer")?;
    let digest = match object.get("digest") {
        Some(raw) => {
            let text = raw.as_str().filter(|s| is_sha256_hex(s)).ok_or("pin `digest` must be a 64-character lowercase hexadecimal SHA-256")?;
            Some(text.to_owned())
        }
        None => None,
    };
    Ok(Some(PinRequest { profile, revision, digest }))
}

impl Project {
    /// Pin an immutable fabrication profile revision in the project catalog or retire an identity.
    /// Identical `(id, revision)` content is a strict no-op; conflicting content or reissued
    /// revisions are refused. Retiring an identity leaves an active board pin valid.
    pub(super) fn profile_candidate(&self, params: &Value) -> Result<Option<Self>, CommandError> {
        let id: Uuid = serde_json::from_value(params["profile"].clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
        if id.is_nil() {
            return Err(CommandError::InvalidParams("Fabrication profile ID must be a non-nil UUID.".into()));
        }
        let content = parse_command_content(&params["content"]).map_err(CommandError::InvalidParams)?;
        let mut candidate = self.clone();
        let catalog = Arc::make_mut(&mut candidate.fabrication_profiles);
        match content {
            Some(record) => {
                if record.id != id {
                    return Err(CommandError::InvalidParams("Fabrication profile `profile` must match `content.id`.".into()));
                }
                if let Some(existing) = catalog.get(id, record.revision) {
                    return if existing == &record {
                        Ok(None)
                    } else {
                        Err(CommandError::InvalidParams(
                            "Fabrication profile content conflict: the same ID and revision already have different content.".into(),
                        ))
                    };
                }
                if record.revision <= catalog.issued_revision(id) {
                    return Err(CommandError::InvalidParams(
                        "Fabrication profile revision conflict: this revision was already issued, superseded or retired.".into(),
                    ));
                }
                if let Some(head) = catalog.heads.iter_mut().find(|h| h.profile == id) {
                    head.revision = record.revision;
                    head.removed = false;
                } else {
                    catalog.heads.push(ProfileHead { profile: id, revision: record.revision, removed: false });
                }
                catalog.revisions.push(Arc::new(record));
                catalog.revisions.sort_by_key(|r| (r.id, r.revision));
                catalog.heads.sort_by_key(|h| h.profile);
                catalog.revision_watermarks.retain(|mark| mark.profile != id);
            }
            None => {
                let head = catalog
                    .heads
                    .iter_mut()
                    .find(|h| h.profile == id)
                    .ok_or_else(|| CommandError::InvalidParams("Name an existing fabrication profile to retire.".into()))?;
                if head.removed {
                    return Ok(None);
                }
                head.removed = true;
            }
        }
        catalog.cleanup(candidate.board.fabrication_profile.as_ref());
        // The native preflight validates retained revisions in batches before this candidate can be published.
        if candidate.layout.is_none() {
            candidate = candidate.with_board_folders(".").map_err(CommandError::InvalidParams)?;
        }
        if !candidate.has_sheet_occurrences() {
            candidate = candidate.with_sheet_occurrences().map_err(CommandError::InvalidParams)?;
        }
        Ok(Some(candidate))
    }

    /// Pin one exact fabrication profile revision from the project catalog on the addressed board,
    /// or clear the board's pin when `pin` is null. One command and one undo step; never mutates
    /// design rules, copper geometry, materials or output recipes.
    pub(super) fn pin_candidate(&self, params: &Value) -> Result<Option<Self>, CommandError> {
        let project = self;
        let _board = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let request = parse_pin(&params["pin"]).map_err(CommandError::InvalidParams)?;
        let target = match request {
            Some(req) => {
                let pinned = project
                    .fabrication_profiles
                    .get(req.profile, req.revision)
                    .ok_or_else(|| CommandError::InvalidParams("No pinned fabrication profile at that ID and revision.".into()))?;
                let digest = pinned.digest().map_err(CommandError::InvalidParams)?;
                if let Some(expected) = &req.digest
                    && expected != &digest
                {
                    return Err(CommandError::InvalidParams("Fabrication profile digest does not match the pinned profile revision.".into()));
                }
                let adoption = Adoption { profile: req.profile, revision: req.revision, digest };
                if project.board.fabrication_profile.as_ref() == Some(&adoption) {
                    return Ok(None);
                }
                if project.fabrication_profiles.head(req.profile).is_some_and(|head| head.removed) {
                    return Err(CommandError::InvalidParams("A retired fabrication profile cannot be newly pinned to a board.".into()));
                }
                Some(adoption)
            }
            None => {
                if project.board.fabrication_profile.is_none() {
                    return Ok(None);
                }
                None
            }
        };
        let mut candidate = project.clone();
        Arc::make_mut(&mut candidate.board).fabrication_profile = target;
        let catalog = Arc::make_mut(&mut candidate.fabrication_profiles);
        catalog.cleanup(candidate.board.fabrication_profile.as_ref());
        Ok(Some(candidate))
    }
}

/// Whether `text` is a canonical 64-character lowercase hexadecimal SHA-256 digest.
fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Write literal JSON syntax bytes to `out`.
fn emit(out: &mut impl Write, bytes: &[u8]) -> Result<(), String> {
    out.write_all(bytes).map_err(|error| error.to_string())
}

/// Write one compact JSON value to `out`.
fn compact(out: &mut impl Write, item: &impl Serialize) -> Result<(), String> {
    serde_json::to_writer(out, item).map_err(|error| error.to_string())
}

/// Serialize shared `Arc<FabricationProfile>` records without cloning.
fn serialize_revisions<S: serde::Serializer>(revisions: &[Arc<FabricationProfile>], serializer: S) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeSeq;
    let mut sequence = serializer.serialize_seq(Some(revisions.len()))?;
    for revision in revisions {
        sequence.serialize_element(revision.as_ref())?;
    }
    sequence.end()
}

/// Deserialize retained revisions as keyed JSON objects wrapped in shared `Arc`s.
fn deserialize_revisions<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<Arc<FabricationProfile>>, D::Error> {
    let raw = Vec::<&serde_json::value::RawValue>::deserialize(deserializer)?;
    raw.into_iter()
        .map(|record| {
            let bytes = record.get().as_bytes();
            super::check_json_shape(bytes).map_err(serde::de::Error::custom)?;
            serde_json::from_slice::<super::Keyed<FabricationProfile>>(bytes).map(|record| Arc::new(record.0)).map_err(serde::de::Error::custom)
        })
        .collect()
}

/// Refuse explicit empty or null `revision_watermarks` arrays in saved project documents.
fn nonempty_watermarks<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<RevisionWatermark>, D::Error> {
    let items: Vec<RevisionWatermark> = keyed_list(deserializer)?;
    if items.is_empty() {
        return Err(serde::de::Error::custom("revision_watermarks must be omitted when empty"));
    }
    Ok(items)
}
