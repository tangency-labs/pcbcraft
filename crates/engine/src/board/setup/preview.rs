//! Disposable review of a complete setup candidate through the ordinary setup validator.

use super::{BoardSetup, Layer, SetupRequest};
use crate::{
    CommandError, Project, Session,
    board::{
        reference_intent::ReferenceTarget,
        view::{BoardView, CopperLayers},
    },
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Write},
    sync::Arc,
};
use uuid::Uuid;

/// Review a stack edit without changing authored state or history.
pub const PREVIEW_BOARD_SETUP: &str = "pcb.preview_board_setup";
/// Revoke the named session-local setup review without an authored edit.
pub const CANCEL_BOARD_SETUP_PREVIEW: &str = "pcb.cancel_board_setup_preview";
const MAX_REPORT_BYTES: usize = 8 * 1024 * 1024;
// Keep the affected layer/object review bounded independently of the typed reference records.
// Those records have model limits and still count towards the complete transport envelope.
const MAX_CHANGES_BYTES: usize = 2 * 1024 * 1024;

/// Changes to stable layer identities and physical copper positions.
#[derive(Debug, Serialize)]
pub struct SetupChanges {
    pub removed_layers: Vec<Layer>,
    pub added_layers: Vec<Layer>,
    pub renumbered_layers: Vec<LayerPosition>,
    pub affected_objects: Vec<AffectedObject>,
    pub affected_groups: Vec<super::groups::UserLayerGroup>,
    /// Memberships discarded during normalization, keyed by proposed group UUID.
    pub pruned_group_memberships: Vec<super::groups::PrunedGroupMembership>,
    /// Complete replacement when intent changes; `{}` means clear, omission means unchanged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_intent: Option<crate::board::reference_intent::ReferenceIntent>,
    /// Unchanged binding targets whose current net lineage this candidate explicitly reaffirms.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub review_reference_bindings: Vec<crate::board::reference_intent::ReferenceBinding>,
    /// Advisory differences between effective defaults and unchanged authored zones.
    /// Empty or refused candidates omit this field; this never disallows Apply.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub plane_default_zone_differences: Vec<PlaneDefaultZoneDifference>,
}

/// One proposed default differing from ordinary zone assignments on its layer.
#[derive(Debug, Serialize)]
pub struct PlaneDefaultZoneDifference {
    pub layer: Uuid,
    pub default_net: Uuid,
    pub zones: Vec<DifferingZone>,
}

/// An unchanged authored zone and its exact assigned net, independent of retained fill.
#[derive(Debug, Serialize)]
pub struct DifferingZone {
    pub zone: Uuid,
    pub net: Uuid,
}

/// A surviving copper layer whose one-based physical position changes.
#[derive(Debug, Serialize)]
pub struct LayerPosition {
    pub id: Uuid,
    pub before: usize,
    pub after: usize,
}

/// An object affected by a layer removal, role change or copper-span change.
#[derive(Debug, Serialize)]
pub struct AffectedObject {
    pub kind: &'static str,
    pub id: String,
    /// Authored layer or ordered copper span before the proposed change.
    pub layers: Vec<Uuid>,
}

/// The real command's short refusal; machine-readable changes live separately in the report.
#[derive(Debug, Serialize)]
pub struct SetupRefusal {
    pub kind: &'static str,
    pub message: String,
}

/// Complete review shared by native callers and MCP; never persisted in the project.
#[derive(Debug, Serialize)]
pub struct SetupPreview {
    pub plan_token: Uuid,
    pub revision: u64,
    pub project: Uuid,
    pub board: Uuid,
    pub changes: SetupChanges,
    pub requires_populated_board_consent: bool,
    pub can_apply: bool,
    pub refusal: Option<SetupRefusal>,
}

/// One bounded runtime capability, separate from authored snapshots and undo history.
#[derive(Debug)]
pub(crate) struct CachedPreview {
    snapshot: Arc<Project>,
    opening: u64,
    request: SetupRequest,
    pub(in crate::board) report: SetupPreview,
}

impl CachedPreview {
    /// Require the exact opening and immutable input, even after undo or reopen.
    fn matches(&self, session: &Session) -> bool {
        self.report.revision == session.revision()
            && self.opening == session.history_root_revision
            && session.snapshot().is_some_and(|snapshot| Arc::ptr_eq(&self.snapshot, &snapshot))
    }
}

impl Session {
    /// Borrow current native review data. A changed or reopened project has no usable review.
    pub fn board_setup_preview(&self) -> Option<&SetupPreview> {
        self.setup_preview.as_ref().filter(|preview| preview.matches(self)).map(|preview| &preview.report)
    }

    /// Return the ordinary `pcb.preview_board_setup` reply, replacing the cached preview only
    /// after `authorize` succeeds. The synchronous callback runs after validating and bounding
    /// the report, just before publishing the session-local token. If the host refuses, the
    /// prior preview remains current. A successful review never edits the authored project.
    pub fn preview_board_setup_with_commit<E: From<CommandError>>(
        &mut self,
        params: &Value,
        authorize: impl FnOnce() -> Result<(), E>,
    ) -> Result<Value, E> {
        self.cache_board_setup_preview(params, authorize)?;
        Ok(json!({"revision":self.revision(),"board_setup_preview":self.board_setup_preview()}))
    }

    /// Validate and bound the report using Apply's checks before authorizing the runtime cache
    /// replacement. An Apply refusal is review data; malformed candidates and stale revisions
    /// return errors before authorization. Revision-only dispatch need not build a JSON reply.
    pub(crate) fn cache_board_setup_preview<E: From<CommandError>>(
        &mut self,
        params: &Value,
        authorize: impl FnOnce() -> Result<(), E>,
    ) -> Result<(), E> {
        self.authorize_command(PREVIEW_BOARD_SETUP)?;
        self.refuse_stale(PREVIEW_BOARD_SETUP, params)?;
        self.validate_project_command(PREVIEW_BOARD_SETUP, params)?;
        self.check_revision(params)?;
        let preview = self.prepare_board_setup_preview(params, None)?;
        authorize()?;
        self.setup_preview = Some(preview);
        Ok(())
    }

    /// Preserve pruning evidence when the importer has already normalized the candidate.
    pub(in crate::board) fn prepare_board_setup_preview(
        &self,
        params: &Value,
        imported_pruning: Option<Vec<super::groups::PrunedGroupMembership>>,
    ) -> Result<CachedPreview, CommandError> {
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let (request, pruned) = SetupRequest::parse(&snapshot, params)?;
        let before = snapshot.board_setup().ok_or_else(|| CommandError::Unavailable("initialize board setup first".into()))?;
        let target = snapshot.resolve_board(params.get("board").and_then(Value::as_str))?;
        let mut changes = changes(&snapshot, before, &request, imported_pruning.unwrap_or(pruned))?;
        let refusal = self
            .board_setup_candidate(params)
            .and_then(|candidate| candidate.map(|(project, _reference_only)| self.prepare_change(project)).transpose())
            .err()
            .map(refusal);
        if refusal.is_none() {
            let view = snapshot.board_view(target).ok_or_else(|| CommandError::NotFound("Unknown board.".into()))?;
            changes.plane_default_zone_differences = default_zone_differences(view, &request);
        }
        let report = SetupPreview {
            plan_token: crate::fresh_id()?,
            revision: self.revision(),
            project: target.project,
            board: target.board,
            requires_populated_board_consent: !snapshot.board.footprints().is_empty() && !before.same_topology(&request.setup),
            can_apply: refusal.is_none(),
            refusal,
            changes,
        };
        serde_json::to_writer(ReportSize::new(MAX_REPORT_BYTES), &report)
            .map_err(|e| CommandError::Unavailable(format!("board setup preview is too large to review: {e}")))?;
        Ok(CachedPreview { snapshot, opening: self.history_root_revision, request, report })
    }

    /// Check optional review authority before any adoption. The token freezes the canonical
    /// setup and any explicit replacements; it cannot authorize a different candidate.
    pub(super) fn validate_board_setup_token(&self, params: &Value) -> Result<(), CommandError> {
        if params.get("plan_token").is_none() {
            return Ok(());
        }
        let request = SetupRequest::parse(self.open_project()?, params)?.0;
        let token = token(params)?;
        let preview = self
            .setup_preview
            .as_ref()
            .filter(|p| p.report.plan_token == token)
            .ok_or_else(|| CommandError::Unavailable("unknown, stale or replaced board setup preview; preview again".into()))?;
        if !preview.matches(self) {
            return Err(CommandError::Unavailable("board setup preview is stale; preview again".into()));
        }
        if preview.request != request {
            return Err(CommandError::InvalidParams(
                "board setup preview does not match the candidate, consent, silkscreen settings, reference intent or reaffirmed bindings".into(),
            ));
        }
        Ok(())
    }

    /// Cancel only the current named capability, so a late cancellation cannot revoke a newer review.
    pub(crate) fn cancel_board_setup_preview(&mut self, params: &Value) -> Result<(), CommandError> {
        let token = token(params)?;
        if !self.board_setup_preview().is_some_and(|report| report.plan_token == token) {
            return Err(CommandError::Unavailable("unknown or replaced board setup preview".into()));
        }
        self.setup_preview = None;
        Ok(())
    }
}

/// Parse only non-nil UUID capabilities; arbitrary text and persistent IDs are not authority.
fn token(params: &Value) -> Result<Uuid, CommandError> {
    params["plan_token"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .filter(|id| !id.is_nil())
        .ok_or_else(|| CommandError::InvalidParams("invalid board setup preview token".into()))
}

/// Preserve command error categories in the review's serialized refusal.
fn refusal(error: CommandError) -> SetupRefusal {
    let kind = error.code().as_str();
    SetupRefusal { kind, message: error.to_string() }
}

/// A budget failure in Preview does not revoke existing authority or affect ordinary Apply.
fn report_budget(error: impl std::fmt::Display) -> CommandError {
    CommandError::Unavailable(format!("complete board setup review exceeds its byte budget: {error}"))
}

/// Borrow a span while counting its encoded cost, before retaining another layer-vector copy.
#[derive(Serialize)]
struct ObjectRef<'a> {
    kind: &'static str,
    id: &'a str,
    layers: &'a [Uuid],
}

/// Charge every complete object and comma before allocation; over-budget lists are never truncated.
fn append(objects: &mut Vec<AffectedObject>, budget: &mut ReportSize, kind: &'static str, id: String, layers: &[Uuid]) -> Result<(), CommandError> {
    serde_json::to_writer(&mut *budget, &ObjectRef { kind, id: &id, layers }).map_err(report_budget)?;
    budget.write_all(b",").map_err(report_budget)?;
    objects.push(AffectedObject { kind, id, layers: layers.to_vec() });
    Ok(())
}

/// Compare all effective defaults on a validated candidate; omitted intent keeps the
/// saved values. Only UUIDs are copied. Each authored zone can appear in at most one row,
/// since the candidate has at most one default per copper layer. Both inputs are UUID ordered.
fn default_zone_differences(board: BoardView<'_>, request: &SetupRequest) -> Vec<PlaneDefaultZoneDifference> {
    request
        .reference_intent
        .as_ref()
        .unwrap_or_else(|| board.reference_intent())
        .plane_defaults()
        .iter()
        .filter_map(|default| {
            let target = ReferenceTarget { layer: default.layer, net: default.net };
            let zones: Vec<_> = board.plane_default_zone_differences(target).map(|zone| DifferingZone { zone: zone.id, net: zone.net }).collect();
            (!zones.is_empty()).then_some(PlaneDefaultZoneDifference { layer: target.layer, default_net: target.net, zones })
        })
        .collect()
}

/// Enumerate layer-addressed authored objects without computing geometry or electrical connectivity.
/// Through vias and all-copper pads are affected when their resolved physical spans change.
fn changes(
    project: &Project,
    before: &BoardSetup,
    request: &SetupRequest,
    pruned_group_memberships: Vec<super::groups::PrunedGroupMembership>,
) -> Result<SetupChanges, CommandError> {
    let after = &request.setup;
    let positions = |setup: &BoardSetup| setup.copper_stack().enumerate().map(|(i, layer)| (layer.layer, i + 1)).collect::<BTreeMap<_, _>>();
    let (old, new) = (positions(before), positions(after));
    let changed: BTreeSet<_> = before
        .layers()
        .iter()
        .filter(|layer| {
            !after.layers().iter().any(|next| next.id == layer.id && next.purpose == layer.purpose && next.side == layer.side)
                || old.get(&layer.id) != new.get(&layer.id)
                || before.copper(layer.id).map(|c| c.role) != after.copper(layer.id).map(|c| c.role)
        })
        .map(|l| l.id)
        .collect();
    let mut report = SetupChanges {
        removed_layers: before.layers().iter().filter(|l| !after.layers().iter().any(|n| n.id == l.id)).cloned().collect(),
        added_layers: after.layers().iter().filter(|l| !before.layers().iter().any(|n| n.id == l.id)).cloned().collect(),
        renumbered_layers: old
            .iter()
            .filter_map(|(id, before)| {
                new.get(id).filter(|after| *after != before).map(|after| LayerPosition { id: *id, before: *before, after: *after })
            })
            .collect(),
        affected_objects: Vec::new(),
        affected_groups: before.stackup.layer_groups.iter().filter(|group| !after.stackup.layer_groups.contains(group)).cloned().collect(),
        pruned_group_memberships,
        reference_intent: None,
        review_reference_bindings: Vec::new(),
        plane_default_zone_differences: Vec::new(),
    };
    let mut budget = ReportSize::new(MAX_CHANGES_BYTES);
    serde_json::to_writer(&mut budget, &report).map_err(report_budget)?;
    let mut objects = Vec::new();
    for track in &project.board.tracks {
        if changed.contains(&track.layer) {
            append(&mut objects, &mut budget, "track", track.id.to_string(), &[track.layer])?;
        }
    }
    for arc in &project.board.arcs {
        if changed.contains(&arc.layer) {
            append(&mut objects, &mut budget, "arc", arc.id.to_string(), &[arc.layer])?;
        }
    }
    if before.copper_stack().map(|l| l.layer).ne(after.copper_stack().map(|l| l.layer)) {
        let layers: Vec<_> = before.copper_stack().map(|l| l.layer).collect();
        for via in &project.board.vias {
            append(&mut objects, &mut budget, "via", via.id.to_string(), via.span_layers().as_deref().unwrap_or(&layers))?;
        }
    }
    for zone in &project.board.zones {
        // A change to any one of a zone's layers lists the zone with its whole authored layer list.
        if zone.layers.iter().any(|layer| changed.contains(layer)) {
            append(&mut objects, &mut budget, "zone", zone.id.to_string(), &zone.layers)?;
        }
    }
    if let Some(drawings) = &project.board.drawings {
        for drawing in &drawings.items {
            if changed.contains(&drawing.layer) {
                append(&mut objects, &mut budget, "drawing", drawing.id.to_string(), &[drawing.layer])?;
            }
        }
    }
    use crate::board::definition::CopperBinding::{AllCopper, ComponentSide};
    let spans: Vec<_> = [(ComponentSide, false), (ComponentSide, true), (AllCopper, false), (AllCopper, true)]
        .into_iter()
        .map(|(binding, bottom)| {
            (binding, bottom, CopperLayers::resolve(Some(before), binding, bottom), CopperLayers::resolve(Some(after), binding, bottom))
        })
        .collect();
    for footprint in project.board.footprints() {
        if let Some(definition) = project.board.definition_for(footprint) {
            for pad in &definition.pads {
                if let Some((_, _, previous, next)) =
                    spans.iter().find(|(binding, bottom, _, _)| *binding == pad.copper && *bottom == footprint.bottom)
                    && previous != next
                    && let CopperLayers::Resolved { layers, .. } = previous
                {
                    append(&mut objects, &mut budget, "pad", format!("footprint-{}/{}", footprint.id, pad.number), layers)?;
                }
            }
        }
    }
    objects.sort_by(|a, b| (a.kind, &a.id).cmp(&(b.kind, &b.id)));
    report.affected_objects = objects;
    // These typed, size-limited inputs are not enumerated affected objects. Keep the complete
    // choices in both the report and its cached request; MAX_REPORT_BYTES still caps the reply.
    report.reference_intent = request.reference_intent.as_ref().filter(|intent| *intent != project.board.reference_intent.intent()).cloned();
    report.review_reference_bindings = request.review_reference_bindings.clone();
    Ok(report)
}

/// Count a complete report without allocating an unbounded serialized intermediate.
struct ReportSize {
    bytes: usize,
    limit: usize,
}
impl ReportSize {
    /// Start a fresh bounded counting sink without retaining serialized data.
    fn new(limit: usize) -> Self {
        Self { bytes: 0, limit }
    }
}
impl Write for ReportSize {
    /// Stop before a complete review would exceed the transport budget.
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.bytes = self
            .bytes
            .checked_add(bytes.len())
            .filter(|n| *n <= self.limit)
            .ok_or_else(|| io::Error::other("complete review exceeds its byte budget"))?;
        Ok(bytes.len())
    }
    /// The counting sink has no output to flush.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
