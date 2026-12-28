//! Read-only output recipe capture and generation, independent of any destination.

use super::{Archive, DrillCensus, DrillChart, Manifest, OutlineView, Output, Selection};
use crate::{
    CommandError, Project, Session,
    board::{drc::CompletedCheck, fill::CapturedZoneFill, origin::Resolved, output_recipe::Units, rules, view::BoardTarget},
    persistence::encode_documents,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use uuid::Uuid;
use web_time::SystemTime;

mod capture_time;
pub(super) use capture_time::format_utc;

/// An immutable input for one fabrication run. It holds the source alive even if the
/// session is edited or closed; dropping it without running produces no output.
pub struct CapturedRun {
    project: Arc<Project>,
    target: BoardTarget,
    recipe: Uuid,
    captured_at_utc: String,
    source_revision: String,
    editor_revision: u64,
    snapshot_id: String,
    snapshot_sha256: String,
    drc: DrcFreshness,
    zone_fill: CapturedZoneFill,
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
        let uses_rule_overrides = source.effective.sources.values().any(|source| match source {
            rules::Source::Builtin | rules::Source::Board { .. } => false,
            rules::Source::Request | rules::Source::FabricationProfile { .. } => true,
        });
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
    /// The resolved frame used by both the Gerber and drill writers.
    pub origin: Resolved,
    /// Freshness and clean/failed/stale summary of the supplied completed DRC for this capture;
    /// never a release authorization or ERC verdict.
    pub drc: DrcFreshness,
    /// Independent drill read-back for this run, absent when drills were not selected.
    pub drill_census: Option<DrillCensus>,
    /// Generator version and integrity of exactly the delivered members, as in the default ZIP.
    #[serde(flatten)]
    pub manifest: Manifest,
}

impl RunRecord {
    /// Derive the capture identity from its runtime revision and binary logical document digest.
    pub fn snapshot_fingerprint(revision: u64, digest: &[u8; 32]) -> String {
        let mut capture = Sha256::new();
        capture.update(b"pcbcraft:fabrication-capture:1\0");
        capture.update(revision.to_be_bytes());
        capture.update(digest);
        format!("{:x}", capture.finalize())
    }
}

/// In-memory fabrication files and their source record, with no publication side effects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeneratedRun {
    pub(super) panel_findings: Vec<String>,
    files: Vec<Output>,
    drill_chart: DrillChart,
    outline: Option<OutlineView>,
    record: RunRecord,
    archive: Option<Archive>,
}

impl GeneratedRun {
    /// Exact UTF-8 member bytes in generation order. The record hashes this same data.
    pub fn files(&self) -> &[Output] {
        &self.files
    }

    /// Census of tools in the emitted drill files; empty if the recipe excludes drills.
    pub(super) fn drill_chart(&self) -> &DrillChart {
        &self.drill_chart
    }

    /// Closed board-outline view in the resolved output frame, when the outline layer was selected.
    pub(super) fn outline(&self) -> Option<&OutlineView> {
        self.outline.as_ref()
    }

    /// Provenance and integrity for these members, not for an enclosing package.
    pub fn record(&self) -> &RunRecord {
        &self.record
    }

    /// Consume the generated run into its files and provenance record.
    pub(super) fn into_parts(self) -> (Vec<Output>, RunRecord) {
        (self.files, self.record)
    }

    /// Pack the generated files into one deterministic ZIP, reusing the reviewed archive
    /// already built when the recipe includes assembly layers.
    pub(super) fn into_archive(self) -> Result<Archive, String> {
        match self.archive {
            Some(archive) => Ok(archive),
            None => super::zip_with_manifest(&self.files, &self.record.manifest).map(|bytes| Archive { bytes }),
        }
    }
}

impl Session {
    /// Resolve a saved recipe in the expected live revision, then retain the immutable
    /// snapshot, UTC time, content revision and completed DRC status. Capture binds the
    /// source and encodes logical documents in memory to hash the exact snapshot; it does
    /// no file I/O, DRC or export encoding. Stale revisions, unsaved recipe IDs,
    /// unavailable boards and unsupported clock values are refused here; unsupported
    /// recipe settings (such as non-millimeter units, assembly profile selections or
    /// unresolved layers) are refused later by [`CapturedRun::generate`]. Do not call
    /// this on a latency-sensitive input path.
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
        let zone_fill =
            project.board_view(target).ok_or_else(|| CommandError::Unavailable("The recipe's board is unavailable.".into()))?.capture_zone_fill();
        let captured_at_utc = capture_time::format_utc(now())
            .ok_or_else(|| CommandError::Unavailable("The system clock is outside the supported fabrication capture date range.".into()))?;
        let snapshot_digest = snapshot_digest(project.clone())
            .map_err(|error| CommandError::Unavailable(format!("The fabrication source could not be identified: {error}")))?;
        let snapshot_sha256 = format!("{snapshot_digest:x}");
        let source_revision = snapshot_sha256.chars().take(24).collect();
        let snapshot_id = RunRecord::snapshot_fingerprint(editor_revision, &snapshot_digest.into());
        Ok(CapturedRun {
            project,
            target,
            recipe,
            captured_at_utc,
            source_revision,
            editor_revision,
            snapshot_id,
            snapshot_sha256,
            drc: DrcFreshness::at_capture(drc, self, target),
            zone_fill,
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

    /// The physical board captured for this run.
    pub(super) fn target(&self) -> BoardTarget {
        self.target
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
    /// unsupported settings (including non-millimeter units and assembly profile
    /// selections) rather than silently substituting defaults. The synchronous call
    /// encodes the selected manufacturing files; it does not read, write or lock a
    /// destination.
    pub fn generate(&self) -> Result<GeneratedRun, String> {
        self.generate_for_variant(None, false)
    }

    /// Generate files, origin metadata and provenance from this captured snapshot for `variant`
    /// (`None` for Base). Uses only the captured project, recipe, board and zone fill, records the
    /// validated fabrication origin (and separate test-netlist origin when present) in the
    /// manifest, and reviews the assembled ZIP when assembly layers are enabled. When
    /// `neutral_net_names` is true, copper Gerber `.N` attributes use deterministic placeholders
    /// while preserving the captured recipe's snapshot headers and provenance. Refuses missing
    /// captured recipe or board state, non-millimeter units, assembly profile selections,
    /// invalid origin coordinates, or any fabrication/review failure.
    pub(super) fn generate_for_variant(&self, variant: Option<&super::Variant>, neutral_net_names: bool) -> Result<GeneratedRun, String> {
        let recipe =
            self.project.output_recipes().iter().find(|saved| saved.id == self.recipe).ok_or("The captured output recipe is unavailable.")?;
        if recipe.content.units != Units::Mm {
            return Err("Fabrication output recipes currently support only millimeters.".into());
        }
        if recipe.content.assembly_profile.is_some() {
            return Err("Fabrication output recipes cannot run with an assembly profile selection yet.".into());
        }
        let view = self.project.board_view(self.target).ok_or("The captured board is unavailable.")?;
        let header = if recipe.content.gerber_layers.is_empty() && !recipe.content.assembly_layers {
            String::new()
        } else {
            super::file_attributes::snapshot_header(&self.project.name, self.project_guid(), self.captured_at_utc(), self.source_revision())?
        };
        let fabrication = super::job::finish(view.write_fabrication(
            Selection::recipe(recipe, &header, &self.zone_fill),
            variant,
            neutral_net_names,
            None,
            |_, _| {},
        ))?;
        let mut manifest = Manifest::from_outputs(&fabrication.files, true);
        manifest.variant = variant.map(|build| build.id);
        manifest.neutral_net_names = neutral_net_names;
        manifest.set_fabrication_origin(fabrication.origin.record()?);
        let archive = if recipe.content.assembly_layers { Some(super::review_assembly_archive(&fabrication.files, &manifest)?) } else { None };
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
            drill_census: fabrication.drill_census,
            manifest,
        };
        Ok(GeneratedRun {
            panel_findings: fabrication.panel_findings,
            files: fabrication.files,
            drill_chart: fabrication.drill_chart,
            outline: fabrication.outline,
            record,
            archive,
        })
    }
}

/// Hash the logical folder encoding in sorted path order, framing each UTF-8 path and
/// document by its byte length. Container metadata and filesystem state are not inputs, and neither
/// are review comments: they are no part of any output, so writing one keeps the source revision.
fn snapshot_digest(mut project: Arc<Project>) -> Result<sha2::digest::Output<Sha256>, String> {
    if project.owns_comments {
        let project = Arc::make_mut(&mut project);
        project.review_comments = Arc::default();
        project.owns_comments = false;
    }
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
