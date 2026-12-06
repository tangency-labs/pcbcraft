//! Read-only output recipe capture and generation, independent of any destination.

use super::{Manifest, Output, Selection};
use crate::{
    CommandError, Project, Session,
    board::{drc::CompletedCheck, fill::CapturedZoneFill, origin::Resolved, rules, view::BoardTarget},
    persistence::encode_documents,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use uuid::Uuid;
use web_time::SystemTime;

mod capture_time;

/// An immutable input for one fabrication run. It holds the source alive even if the
/// session is edited or closed; dropping it without running produces no output.
pub struct CapturedRun {
    project: Arc<Project>,
    target: BoardTarget,
    recipe: Uuid,
    zone_fill: CapturedZoneFill,
    captured_at_utc: String,
    source_revision: String,
    editor_revision: u64,
    snapshot_id: String,
    snapshot_sha256: String,
    drc: DrcFreshness,
}

/// Freshness and pass/fail summary of the last supplied completed DRC relative to the
/// captured board. A check for the captured snapshot is `Clean` (zero violations) or
/// `Failed` (one or more violations), and turns `Stale` once the board, opening, revision
/// or fill authority diverges. Diagnostic rule overrides remain visible on every recorded status.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DrcFreshness {
    NotRecorded,
    Clean { checked_revision: u64, uses_rule_overrides: bool },
    Failed { checked_revision: u64, violation_count: usize, uses_rule_overrides: bool },
    Stale { checked_revision: u64, violation_count: usize, uses_rule_overrides: bool },
}

impl DrcFreshness {
    /// Record only a completed check for this physical board. Use the checker's authority
    /// so that equal revision numbers from a different opening cannot imply freshness.
    fn at_capture(check: Option<&CompletedCheck>, session: &Session, target: BoardTarget) -> Self {
        let Some(check) = check.filter(|check| check.source().target() == target) else {
            return Self::NotRecorded;
        };
        let source = check.source();
        let checked_revision = source.revision();
        let violation_count = check.violation_count();
        let uses_rule_overrides = source.effective.sources.values().any(|source| matches!(source, rules::Source::Request));
        if !source.is_current(session) {
            Self::Stale { checked_revision, violation_count, uses_rule_overrides }
        } else if violation_count == 0 {
            Self::Clean { checked_revision, uses_rule_overrides }
        } else {
            Self::Failed { checked_revision, violation_count, uses_rule_overrides }
        }
    }
}

/// Read-only provenance and byte integrity for the generated members. This is not a
/// release authorization, a saved project document or a destination manifest format.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RunRecord {
    /// Project and physical board selected by the recipe.
    pub target: BoardTarget,
    /// Deterministic fingerprint of the project digest and its captured runtime revision.
    pub snapshot_id: String,
    /// SHA-256 of the path-ordered, length-framed logical native documents.
    pub snapshot_sha256: String,
    /// Time of capture in UTC at whole-second precision, not the time of generation.
    pub captured_at_utc: String,
    /// First 24 lowercase hexadecimal digits of the captured logical document digest.
    pub source_revision: String,
    /// Runtime revision observed at capture, not a persisted project field.
    pub revision: u64,
    /// The stable ID of the authored recipe in this capture.
    pub recipe: Uuid,
    /// SHA-256 of the compact JSON encoding of that recipe's typed ID and content.
    pub recipe_sha256: String,
    /// The resolved frame used by all generated Gerber and drill files.
    pub origin: Resolved,
    /// Freshness and clean/failed/stale summary of the supplied completed DRC for this capture;
    /// never a release authorization or ERC verdict.
    pub drc: DrcFreshness,
    /// Generator version, selection flag and integrity of exactly the delivered members,
    /// matching configured fabrication manifests.
    #[serde(flatten)]
    pub manifest: Manifest,
}

/// In-memory fabrication files and their source record, with no publication side effects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeneratedRun {
    files: Vec<Output>,
    record: RunRecord,
}

impl GeneratedRun {
    /// Exact UTF-8 member bytes in generation order. The record hashes this same data.
    pub fn files(&self) -> &[Output] {
        &self.files
    }

    /// Provenance and integrity for these members, not for an enclosing package.
    pub fn record(&self) -> &RunRecord {
        &self.record
    }
}

impl Session {
    /// Resolve a saved recipe in the expected live revision, then retain the immutable
    /// snapshot, UTC time, content revision and completed DRC status. Capture encodes
    /// logical documents in memory to hash the exact snapshot; it does no file I/O,
    /// DRC or export encoding. Invalid recipes, stale revisions and unsupported
    /// clock values are refused. Do not call this on a latency-sensitive input path.
    pub fn capture_fabrication_run(&self, recipe: Uuid, expected_revision: u64, drc: Option<&CompletedCheck>) -> Result<CapturedRun, CommandError> {
        self.capture_fabrication_run_with_clock(recipe, expected_revision, drc, SystemTime::now)
    }

    /// Bind the validated source and exactly one clock reading in the same immutable capture.
    fn capture_fabrication_run_with_clock(
        &self,
        recipe: Uuid,
        expected_revision: u64,
        drc: Option<&CompletedCheck>,
        now: impl FnOnce() -> SystemTime,
    ) -> Result<CapturedRun, CommandError> {
        let editor_revision = self.revision();
        if editor_revision != expected_revision {
            return Err(CommandError::StaleRevision { current: editor_revision });
        }
        let project = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let board = project
            .output_recipes()
            .iter()
            .find(|saved| saved.id == recipe)
            .map(|saved| saved.content.board)
            .ok_or_else(|| CommandError::InvalidParams(format!("Output recipe {recipe} is not saved in this project.")))?;
        let target = project
            .board_target()
            .filter(|target| target.board == board)
            .ok_or_else(|| CommandError::Unavailable("The recipe's board is unavailable.".into()))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("The recipe's board is unavailable.".into()))?;
        let zone_fill = view.capture_zone_fill();
        let captured_at_utc = capture_time::format_utc(now())
            .ok_or_else(|| CommandError::Unavailable("The system clock is outside the supported fabrication capture date range.".into()))?;
        let snapshot_digest = snapshot_digest(project.clone())
            .map_err(|error| CommandError::Unavailable(format!("The fabrication source could not be identified: {error}")))?;
        let snapshot_sha256 = format!("{snapshot_digest:x}");
        let source_revision = snapshot_sha256.chars().take(24).collect();
        let mut capture = Sha256::new();
        capture.update(b"pcbcraft:fabrication-capture:1\0");
        capture.update(editor_revision.to_be_bytes());
        capture.update(snapshot_digest);
        let snapshot_id = format!("{:x}", capture.finalize());
        Ok(CapturedRun {
            project,
            target,
            recipe,
            zone_fill,
            captured_at_utc,
            source_revision,
            editor_revision,
            snapshot_id,
            snapshot_sha256,
            drc: DrcFreshness::at_capture(drc, self, target),
        })
    }
}

impl CapturedRun {
    /// UTC wall-clock date and time frozen at capture, in `YYYY-MM-DDTHH:MM:SSZ` form.
    pub fn captured_at_utc(&self) -> &str {
        &self.captured_at_utc
    }

    /// The saved project identity in this frozen view, never generated by export.
    pub fn project_guid(&self) -> Uuid {
        self.target.project
    }

    /// A short lowercase hex revision of the captured logical project content.
    /// Identical content keeps its revision across editor openings and capture dates.
    pub fn source_revision(&self) -> &str {
        &self.source_revision
    }

    /// Deterministic fingerprint of the captured logical project digest and runtime revision.
    pub fn snapshot_id(&self) -> &str {
        &self.snapshot_id
    }

    /// SHA-256 of the captured logical native documents in sorted path order.
    pub fn snapshot_sha256(&self) -> &str {
        &self.snapshot_sha256
    }

    /// DRC freshness captured for this run (`Clean`, `Failed`, `Stale`, or `NotRecorded`).
    pub fn drc(&self) -> DrcFreshness {
        self.drc
    }

    /// Generate files and provenance from this capture only. Refuse unresolved layers or
    /// unsupported settings rather than silently substituting defaults. The synchronous
    /// call encodes the selected manufacturing files; it does not read, write or lock a destination.
    pub fn generate(&self) -> Result<GeneratedRun, String> {
        let recipe =
            self.project.output_recipes().iter().find(|saved| saved.id == self.recipe).ok_or("The captured output recipe is unavailable.")?;
        let view = self.project.board_view(self.target).ok_or("The captured board is unavailable.")?;
        let fabrication = view.fabrication_selection(Selection::recipe(recipe, &self.zone_fill))?;
        if recipe.content.assembly_layers {
            let _ = super::review_assembly_archive(&fabrication.files, true)?;
        }
        let recipe_bytes = serde_json::to_vec(recipe).map_err(|error| error.to_string())?;
        let record = RunRecord {
            target: self.target,
            snapshot_id: self.snapshot_id.clone(),
            snapshot_sha256: self.snapshot_sha256.clone(),
            captured_at_utc: self.captured_at_utc.clone(),
            source_revision: self.source_revision().to_owned(),
            revision: self.editor_revision,
            recipe: recipe.id,
            recipe_sha256: format!("{:x}", Sha256::digest(recipe_bytes)),
            origin: fabrication.origin,
            drc: self.drc,
            manifest: Manifest::from_outputs(&fabrication.files, true),
        };
        Ok(GeneratedRun { files: fabrication.files, record })
    }
}

/// Hash the logical folder encoding in sorted path order, framing each UTF-8 path and
/// document by its byte length. Container metadata and filesystem state are not inputs.
fn snapshot_digest(project: Arc<Project>) -> Result<sha2::digest::Output<Sha256>, String> {
    let mut digest = Sha256::new();
    digest.update(b"pcbcraft:fabrication-snapshot:1\0");
    for (path, bytes) in encode_documents(project)? {
        digest.update((path.len() as u64).to_be_bytes());
        digest.update(path.as_bytes());
        digest.update((bytes.len() as u64).to_be_bytes());
        digest.update(bytes);
    }
    Ok(digest.finalize())
}

#[cfg(test)]
mod tests;
