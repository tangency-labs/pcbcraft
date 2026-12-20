//! Read-only counts and SHA-256 digests of footprint, track, via, drawing and zone records.
//! These compare authored records, not poured copper or the entire board. Pour keepouts, board
//! setup and stackup, rules, local nets and via-protection defaults are not hashed. Boards without
//! a drawings record include the legacy outline as a drawing in the drawing digest.

use super::{
    Footprint,
    arc::{ArcTrack, Direction},
    drawing::Drawing,
    setup::LayerPurpose,
    track::{Track, Via},
    view::{BoardTarget, BoardView, CopperLayers},
    work::Source,
    zones::{Connection, Hatch, Options as ZoneOptions, Zone},
};
use crate::{CommandError, Session, schematic::Point};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};
use uuid::Uuid;

#[cfg(test)]
mod tests;

/// Inspect board counts by kind, layer, net and lock state, plus canonical SHA-256 digests.
pub const CENSUS: &str = "pcb.census";

/// Total authored object counts on one board snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct KindCounts {
    pub footprints: usize,
    pub pads: usize,
    pub tracks: usize,
    pub vias: usize,
    pub drawings: usize,
    pub zones: usize,
}

/// Counts of board objects present on one layer UUID. A through via counts on every copper layer, a blind
/// or buried one on those it reaches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct LayerCounts {
    pub pads: usize,
    pub tracks: usize,
    pub vias: usize,
    pub drawings: usize,
    pub zones: usize,
}

/// Counts for one named net or the separate unresolved bucket.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct NetCounts {
    pub pads: usize,
    pub tracks: usize,
    pub vias: usize,
    pub zones: usize,
}

/// Counts of objects with their lock flag set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct LockedCounts {
    pub footprints: usize,
    pub tracks: usize,
    pub vias: usize,
    pub total: usize,
}

/// Lowercase hex SHA-256 digests of the five listed kinds, sorted by object ID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct KindDigests {
    pub footprints: String,
    pub tracks: String,
    pub vias: String,
    pub drawings: String,
    pub zones: String,
}

/// Deterministic board census tied to an explicit board target and session revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Census {
    pub board: BoardTarget,
    pub revision: u64,
    pub by_kind: KindCounts,
    pub by_layer: BTreeMap<String, LayerCounts>,
    /// Only resolved names, including a literal `no net` if present.
    pub by_net: BTreeMap<String, NetCounts>,
    /// Objects with no unambiguous net name.
    pub unresolved: NetCounts,
    pub locked: LockedCounts,
    pub digests: KindDigests,
}

/// Board census paired with runtime snapshot authority for callers that verify currency before apply.
#[derive(Clone, Debug)]
pub struct SnapshotCensus {
    pub source: Source,
    pub census: Census,
}

/// Verified before-and-after census proof recorded when an add-only routing proposal is applied.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ApplyCensusGate {
    /// Board census captured from the live board before publication.
    pub before: Census,
    /// Board census captured from the published board inside the atomic publication check.
    pub after: Census,
    /// Existing circular arc tracks verified untouched across apply.
    pub preserved_arcs: usize,
    /// SHA-256 digest of circular arc tracks verified identical before and after apply.
    pub arcs_digest: String,
    /// Proposed straight tracks verified added.
    pub added_tracks: usize,
    /// Proposed through vias verified added.
    pub added_vias: usize,
}

/// Internal pre/post snapshot captured by the add-only apply census gate.
#[derive(Clone, Debug)]
pub(super) struct BoardCensusCapture {
    pub(super) census: Census,
    pub(super) arc_count: usize,
    pub(super) arcs_digest: String,
    pub(super) copper_layers: Vec<Uuid>,
    pub(super) pad_memberships: BTreeMap<(String, String), Option<usize>>,
    pub(super) copper_memberships: BTreeMap<Uuid, usize>,
    pub(super) existing_track_ids: BTreeSet<Uuid>,
    pub(super) existing_via_ids: BTreeSet<Uuid>,
    pub(super) existing_arc_ids: BTreeSet<Uuid>,
}

impl BoardCensusCapture {
    /// Prove that `after_view` preserves every pre-existing board record, lock state, layer count
    /// and resolved net membership from `self` and adds only `proposed_tracks` and `proposed_vias`.
    pub(super) fn verify_add_only_apply(
        &self,
        after_view: BoardView<'_>,
        after_revision: u64,
        proposed_tracks: &[&Track],
        proposed_vias: &[&Via],
    ) -> Result<ApplyCensusGate, CommandError> {
        let after = after_view.capture_for_apply_gate(after_revision)?;
        let noop = proposed_tracks.is_empty() && proposed_vias.is_empty();

        if after.census.board != self.census.board {
            return Err(CommandError::Unavailable("Census gate refused apply: board target changed.".into()));
        }
        if noop {
            if after.census != self.census
                || after.arc_count != self.arc_count
                || after.arcs_digest != self.arcs_digest
                || after.copper_layers != self.copper_layers
                || after.pad_memberships != self.pad_memberships
                || after.copper_memberships != self.copper_memberships
            {
                return Err(CommandError::Unavailable("Census gate refused apply: no-op apply mutated board census.".into()));
            }
            return Ok(ApplyCensusGate {
                before: self.census.clone(),
                after: after.census,
                preserved_arcs: self.arc_count,
                arcs_digest: self.arcs_digest.clone(),
                added_tracks: 0,
                added_vias: 0,
            });
        }
        if after.census.revision <= self.census.revision {
            return Err(CommandError::Unavailable("Census gate refused apply: revision did not advance.".into()));
        }

        let mut proposed_track_ids = BTreeSet::new();
        for track in proposed_tracks {
            if !proposed_track_ids.insert(track.id) {
                return Err(CommandError::Unavailable("Census gate refused apply: duplicate proposed track identity.".into()));
            }
            if self.existing_track_ids.contains(&track.id) || self.existing_via_ids.contains(&track.id) || self.existing_arc_ids.contains(&track.id) {
                return Err(CommandError::Unavailable("Census gate refused apply: proposed track overwrites existing copper identity.".into()));
            }
        }
        let mut proposed_via_ids = BTreeSet::new();
        for via in proposed_vias {
            if !proposed_via_ids.insert(via.id) {
                return Err(CommandError::Unavailable("Census gate refused apply: duplicate proposed via identity.".into()));
            }
            if proposed_track_ids.contains(&via.id)
                || self.existing_track_ids.contains(&via.id)
                || self.existing_via_ids.contains(&via.id)
                || self.existing_arc_ids.contains(&via.id)
            {
                return Err(CommandError::Unavailable("Census gate refused apply: proposed via overwrites existing or proposed identity.".into()));
            }
        }

        if after.census.digests.footprints != self.census.digests.footprints {
            return Err(CommandError::Unavailable("Census gate refused apply: existing footprints changed.".into()));
        }
        if after.census.digests.drawings != self.census.digests.drawings {
            return Err(CommandError::Unavailable("Census gate refused apply: existing drawings changed.".into()));
        }
        if after.census.digests.zones != self.census.digests.zones {
            return Err(CommandError::Unavailable("Census gate refused apply: existing zones changed.".into()));
        }
        if after.arc_count != self.arc_count || after.arcs_digest != self.arcs_digest {
            return Err(CommandError::Unavailable("Census gate refused apply: existing circular arc tracks changed.".into()));
        }

        let (added_tracks, retained_tracks): (Vec<&Track>, Vec<&Track>) =
            after_view.tracks().iter().partition(|track| proposed_track_ids.contains(&track.id));
        if retained_tracks.len() != self.census.by_kind.tracks || digest_track_refs(retained_tracks) != self.census.digests.tracks {
            return Err(CommandError::Unavailable("Census gate refused apply: existing tracks changed.".into()));
        }
        if added_tracks.len() != proposed_tracks.len() || digest_track_refs(added_tracks) != digest_track_refs(proposed_tracks.to_vec()) {
            return Err(CommandError::Unavailable("Census gate refused apply: published tracks differ from declared proposal.".into()));
        }

        let (added_vias, retained_vias): (Vec<&Via>, Vec<&Via>) = after_view.vias().iter().partition(|via| proposed_via_ids.contains(&via.id));
        if retained_vias.len() != self.census.by_kind.vias || digest_via_refs(retained_vias)? != self.census.digests.vias {
            return Err(CommandError::Unavailable("Census gate refused apply: existing vias changed.".into()));
        }
        if added_vias.len() != proposed_vias.len() || digest_via_refs(added_vias)? != digest_via_refs(proposed_vias.to_vec())? {
            return Err(CommandError::Unavailable("Census gate refused apply: published vias differ from declared proposal.".into()));
        }

        let expected_by_kind = KindCounts {
            tracks: self.census.by_kind.tracks + proposed_tracks.len(),
            vias: self.census.by_kind.vias + proposed_vias.len(),
            ..self.census.by_kind
        };
        if after.census.by_kind != expected_by_kind {
            return Err(CommandError::Unavailable("Census gate refused apply: object counts do not match declared additions.".into()));
        }

        let added_locked_tracks = proposed_tracks.iter().filter(|track| track.locked).count();
        let added_locked_vias = proposed_vias.iter().filter(|via| via.locked).count();
        let expected_locked = LockedCounts {
            footprints: self.census.locked.footprints,
            tracks: self.census.locked.tracks + added_locked_tracks,
            vias: self.census.locked.vias + added_locked_vias,
            total: self.census.locked.total + added_locked_tracks + added_locked_vias,
        };
        if after.census.locked != expected_locked {
            return Err(CommandError::Unavailable("Census gate refused apply: locked object counts changed unexpectedly.".into()));
        }

        if after.copper_layers != self.copper_layers {
            return Err(CommandError::Unavailable("Census gate refused apply: copper stackup layers changed.".into()));
        }
        let mut expected_by_layer = self.census.by_layer.clone();
        for track in proposed_tracks {
            expected_by_layer.entry(track.layer.to_string()).or_default().tracks += 1;
        }
        if !proposed_vias.is_empty() {
            for layer in &self.copper_layers {
                let reached = proposed_vias.iter().filter(|via| via.reaches(*layer)).count();
                // A layer without objects has no entry, so a via that passes it must not add one.
                if reached > 0 {
                    expected_by_layer.entry(layer.to_string()).or_default().vias += reached;
                }
            }
        }
        if after.census.by_layer != expected_by_layer {
            return Err(CommandError::Unavailable("Census gate refused apply: per-layer counts do not match declared additions.".into()));
        }

        if after.pad_memberships != self.pad_memberships {
            return Err(CommandError::Unavailable("Census gate refused apply: existing pad net memberships changed.".into()));
        }
        for (&id, &before_member) in &self.copper_memberships {
            if after.copper_memberships.get(&id).copied() != Some(before_member) {
                return Err(CommandError::Unavailable(format!("Census gate refused apply: existing copper {id} changed net membership.")));
            }
        }
        for name in self.census.by_net.keys().chain(after.census.by_net.keys()) {
            let before_net = self.census.by_net.get(name).copied().unwrap_or_default();
            let after_net = after.census.by_net.get(name).copied().unwrap_or_default();
            if after_net.pads != before_net.pads || after_net.zones != before_net.zones {
                return Err(CommandError::Unavailable(format!("Census gate refused apply: net {name} pad or zone counts changed.")));
            }
            if after_net.tracks < before_net.tracks || after_net.vias < before_net.vias {
                return Err(CommandError::Unavailable(format!("Census gate refused apply: net {name} lost existing copper.")));
            }
        }
        if after.census.unresolved.pads != self.census.unresolved.pads || after.census.unresolved.zones != self.census.unresolved.zones {
            return Err(CommandError::Unavailable("Census gate refused apply: unresolved pad or zone counts changed.".into()));
        }
        let total_net_tracks: usize = after.census.by_net.values().map(|counts| counts.tracks).sum::<usize>() + after.census.unresolved.tracks;
        let total_net_vias: usize = after.census.by_net.values().map(|counts| counts.vias).sum::<usize>() + after.census.unresolved.vias;
        if total_net_tracks != expected_by_kind.tracks || total_net_vias != expected_by_kind.vias {
            return Err(CommandError::Unavailable("Census gate refused apply: net copper totals disagree with kind counts.".into()));
        }

        Ok(ApplyCensusGate {
            before: self.census.clone(),
            after: after.census,
            preserved_arcs: self.arc_count,
            arcs_digest: self.arcs_digest.clone(),
            added_tracks: proposed_tracks.len(),
            added_vias: proposed_vias.len(),
        })
    }
}

impl SnapshotCensus {
    /// Reject any edit, undo/redo, repour, reopening or session change since capture.
    pub fn is_current(&self, session: &Session) -> bool {
        self.source.is_current(session)
    }
}

impl Session {
    /// Capture a read-only census for an explicit board target together with snapshot authority.
    pub fn snapshot_census(&self, target: BoardTarget) -> Result<SnapshotCensus, CommandError> {
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let view = snapshot.board_view(target).ok_or_else(|| CommandError::NotFound("unknown board target".into()))?;
        let effective = view.effective_rules();
        let census = view.census(self.revision())?;
        let source = Source {
            fill_authority: snapshot.fill_authority(),
            fill_slot_stamp: None,
            snapshot,
            session: self.clearance_identity.clone(),
            target,
            opening: self.history_root_revision(),
            revision: self.revision(),
            effective,
        };
        Ok(SnapshotCensus { source, census })
    }

    /// Execute the `pcb.census` read-only query without mutating project or history state.
    pub(crate) fn board_census(&self, params: &Value) -> Result<Census, CommandError> {
        let target = self.open_project()?.resolve_board(params.get("board").and_then(Value::as_str))?;
        self.snapshot_census(target).map(|captured| captured.census)
    }
}

impl BoardView<'_> {
    /// Count objects in the applicable buckets and hash the records listed in [`KindDigests`].
    /// Track and via nets use routed copper and pads only, independent of background fill.
    /// Refuses boards with circular arc tracks or via teardrops rather than silently omitting them.
    pub fn census(self, revision: u64) -> Result<Census, CommandError> {
        self.require_linear_copper().map_err(CommandError::Unavailable)?;
        self.capture_for_apply_gate(revision).map(|capture| capture.census)
    }

    /// Capture the full census plus circular-arc digest and per-object net memberships for the
    /// add-only routing apply gate. Refuses via teardrops; preserves circular arcs by digest.
    pub(super) fn capture_for_apply_gate(self, revision: u64) -> Result<BoardCensusCapture, CommandError> {
        self.require_no_teardrops().map_err(CommandError::Unavailable)?;
        // Resolve by membership, never by comparing display text with status strings. A real
        // label can spell either status, and accepted names must not follow pending edits.
        let project = self.project();
        let mut names: BTreeMap<_, _> = project.board.local_nets.names().collect();
        if let Some(baseline) = &project.board.baseline {
            for member in 0..baseline.nets.len() {
                if let Some(name) = baseline.resolved_net_name(member) {
                    names.insert(member, name);
                }
            }
        } else {
            let graph = project.borrowed_electrical_connectivity();
            for member in 0..graph.nets.len() {
                if let Some(name) = graph.borrowed_net_name(member) {
                    names.insert(member, name.to_owned());
                }
            }
        }
        let intent = project.accepted_net_memberships_with_aliases(|_, member, name, _| {
            if let Some(name) = name {
                names.insert(member, name.to_owned());
            }
        });
        let copper = self.copper_query_memberships(&intent).map_err(CommandError::Unavailable)?;
        let copper_layers: Vec<Uuid> = self
            .setup()
            .map(|setup| setup.layers().iter().filter(|layer| layer.purpose == LayerPurpose::Copper).map(|layer| layer.id).collect())
            .unwrap_or_default();

        let mut by_kind = KindCounts::default();
        let mut by_layer: BTreeMap<String, LayerCounts> = BTreeMap::new();
        let mut by_net = BTreeMap::new();
        let mut unresolved = NetCounts::default();
        let mut locked = LockedCounts::default();
        let mut pad_memberships = BTreeMap::new();

        for footprint in self.footprints() {
            by_kind.footprints += 1;
            if footprint.locked {
                locked.footprints += 1;
            }
            for pad in &footprint.pads {
                by_kind.pads += 1;
                pad_memberships.insert((footprint.id.clone(), pad.number.clone()), pad.net_membership);
                if let Some(CopperLayers::Resolved { layers, .. }) = &pad.copper_layers {
                    for layer in layers {
                        by_layer.entry(layer.to_string()).or_default().pads += 1;
                    }
                }
                net_counts(&mut by_net, &mut unresolved, pad.net_membership.and_then(|member| names.get(&member))).pads += 1;
            }
        }

        let tracks = self.tracks();
        let mut existing_track_ids = BTreeSet::new();
        for track in tracks {
            by_kind.tracks += 1;
            existing_track_ids.insert(track.id);
            if track.locked {
                locked.tracks += 1;
            }
            by_layer.entry(track.layer.to_string()).or_default().tracks += 1;
            net_counts(&mut by_net, &mut unresolved, copper.get(&track.id).and_then(|member| names.get(member))).tracks += 1;
        }

        let vias = self.vias();
        let mut existing_via_ids = BTreeSet::new();
        for via in vias {
            by_kind.vias += 1;
            existing_via_ids.insert(via.id);
            if via.locked {
                locked.vias += 1;
            }
            for layer in copper_layers.iter().filter(|layer| via.reaches(**layer)) {
                by_layer.entry(layer.to_string()).or_default().vias += 1;
            }
            net_counts(&mut by_net, &mut unresolved, copper.get(&via.id).and_then(|member| names.get(member))).vias += 1;
        }

        let drawings = self.drawings();
        for drawing in &drawings {
            by_kind.drawings += 1;
            by_layer.entry(drawing.layer.to_string()).or_default().drawings += 1;
        }

        let zones = self.zones();
        for zone in zones {
            by_kind.zones += 1;
            for layer in &zone.layers {
                by_layer.entry(layer.to_string()).or_default().zones += 1;
            }
            let net_key = intent.ids.get(&zone.net).and_then(|member| names.get(member));
            net_counts(&mut by_net, &mut unresolved, net_key).zones += 1;
        }

        locked.total = locked.footprints + locked.tracks + locked.vias;

        let arcs = self.arc_tracks();
        let existing_arc_ids: BTreeSet<Uuid> = arcs.iter().map(|arc| arc.id).collect();
        let arcs_digest = digest_arc_tracks(arcs);

        let digests = KindDigests {
            footprints: digest_footprints(self.project().board.footprints())?,
            tracks: digest_tracks(tracks),
            vias: digest_vias(vias)?,
            drawings: digest_drawings(&drawings)?,
            zones: digest_zones(zones),
        };

        let census = Census { board: self.target, revision, by_kind, by_layer, by_net, unresolved, locked, digests };
        Ok(BoardCensusCapture {
            census,
            arc_count: arcs.len(),
            arcs_digest,
            copper_layers,
            pad_memberships,
            copper_memberships: copper,
            existing_track_ids,
            existing_via_ids,
            existing_arc_ids,
        })
    }
}

fn net_counts<'a>(by_net: &'a mut BTreeMap<String, NetCounts>, unresolved: &'a mut NetCounts, name: Option<&String>) -> &'a mut NetCounts {
    match name {
        Some(name) => by_net.entry(name.clone()).or_default(),
        None => unresolved,
    }
}

/// Encode a completed SHA-256 digest as 64 lowercase hexadecimal characters.
fn finalize_hex(hasher: Sha256) -> String {
    let bytes = hasher.finalize();
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn hash_u64(hasher: &mut Sha256, value: u64) {
    hasher.update(value.to_le_bytes());
}

fn hash_i64(hasher: &mut Sha256, value: i64) {
    hasher.update(value.to_le_bytes());
}

fn hash_str(hasher: &mut Sha256, value: &str) {
    hash_u64(hasher, value.len() as u64);
    hasher.update(value.as_bytes());
}

/// Tag and hash an optional UTF-8 field so absent and empty strings stay distinct.
fn hash_opt_str(hasher: &mut Sha256, value: Option<&str>) {
    match value {
        Some(text) => {
            hasher.update([1]);
            hash_str(hasher, text);
        }
        None => hasher.update([0]),
    }
}

/// Tag and hash an optional signed 64-bit integer so absent and zero values stay distinct.
fn hash_opt_i64(hasher: &mut Sha256, value: Option<i64>) {
    match value {
        Some(number) => {
            hasher.update([1]);
            hash_i64(hasher, number);
        }
        None => hasher.update([0]),
    }
}

fn hash_point(hasher: &mut Sha256, point: Point) {
    hash_i64(hasher, point.x_nm);
    hash_i64(hasher, point.y_nm);
}

/// Serialize a structured auxiliary field into length-prefixed canonical JSON bytes.
fn hash_json<T: Serialize>(hasher: &mut Sha256, value: &T) -> Result<(), CommandError> {
    let encoded = serde_json::to_vec(value).map_err(|error| CommandError::Unavailable(format!("failed to encode census digest input: {error}")))?;
    hash_u64(hasher, encoded.len() as u64);
    hasher.update(&encoded);
    Ok(())
}

/// Hash all authored footprint placements in ascending ID order.
fn digest_footprints(footprints: &[Footprint]) -> Result<String, CommandError> {
    let mut sorted: Vec<&Footprint> = footprints.iter().collect();
    sorted.sort_by_key(|footprint| footprint.id);
    let mut hasher = Sha256::new();
    hasher.update(b"pcbcraft:census:footprints:v1\0");
    hash_u64(&mut hasher, sorted.len() as u64);
    for footprint in sorted {
        hash_u64(&mut hasher, footprint.id);
        hash_u64(&mut hasher, footprint.component);
        hash_opt_str(&mut hasher, footprint.board_reference.as_deref());
        hash_opt_str(&mut hasher, footprint.library.as_deref());
        hash_str(&mut hasher, &footprint.definition);
        hash_u64(&mut hasher, u64::from(footprint.definition_revision));
        hasher.update([footprint.pin_1_pad]);
        hash_i64(&mut hasher, footprint.x_nm);
        hash_i64(&mut hasher, footprint.y_nm);
        hasher.update(footprint.rotation.to_le_bytes());
        hasher.update([u8::from(footprint.bottom), u8::from(footprint.locked)]);
        match &footprint.mapping {
            Some(mapping) => {
                hasher.update([1]);
                hash_u64(&mut hasher, mapping.len() as u64);
                for (pin, pads) in mapping {
                    hash_str(&mut hasher, pin);
                    let list = pads.pads();
                    hash_u64(&mut hasher, list.len() as u64);
                    for pad in list {
                        hash_str(&mut hasher, pad);
                    }
                }
            }
            None => hasher.update([0]),
        }
        hash_u64(&mut hasher, footprint.unconnected_pads.len() as u64);
        for pad in &footprint.unconnected_pads {
            hash_str(&mut hasher, pad);
        }
        match footprint.reference_offset {
            Some(offset) => {
                hasher.update([1]);
                hash_point(&mut hasher, offset);
            }
            None => hasher.update([0]),
        }
        hash_json(&mut hasher, &footprint.reference_text)?;
        hash_u64(&mut hasher, footprint.test_points.len() as u64);
        for (pad, flags) in &footprint.test_points {
            hash_str(&mut hasher, pad);
            hash_json(&mut hasher, flags)?;
        }
        hash_u64(&mut hasher, footprint.pad_overrides.len() as u64);
        for (pad, override_pad) in &footprint.pad_overrides {
            hash_str(&mut hasher, pad);
            hash_json(&mut hasher, override_pad)?;
        }
    }
    Ok(finalize_hex(hasher))
}

/// Hash all authored track segments in ascending UUID order.
fn digest_tracks(tracks: &[Track]) -> String {
    digest_track_refs(tracks.iter().collect())
}

/// Hash a set of borrowed track records in ascending UUID order using the canonical track format.
fn digest_track_refs(mut sorted: Vec<&Track>) -> String {
    sorted.sort_by_key(|track| track.id);
    let mut hasher = Sha256::new();
    hasher.update(b"pcbcraft:census:tracks:v1\0");
    hash_u64(&mut hasher, sorted.len() as u64);
    for track in sorted {
        hasher.update(track.id.as_bytes());
        hasher.update([u8::from(track.locked)]);
        hasher.update(track.layer.as_bytes());
        hash_i64(&mut hasher, track.width_nm);
        hash_point(&mut hasher, track.start);
        hash_point(&mut hasher, track.end);
    }
    finalize_hex(hasher)
}

/// Hash all authored vias in ascending UUID order.
fn digest_vias(vias: &[Via]) -> Result<String, CommandError> {
    digest_via_refs(vias.iter().collect())
}

/// Hash a set of borrowed via records in ascending UUID order using the canonical via format.
fn digest_via_refs(mut sorted: Vec<&Via>) -> Result<String, CommandError> {
    sorted.sort_by_key(|via| via.id);
    let mut hasher = Sha256::new();
    hasher.update(b"pcbcraft:census:vias:v1\0");
    hash_u64(&mut hasher, sorted.len() as u64);
    for via in sorted {
        hasher.update(via.id.as_bytes());
        hasher.update([u8::from(via.locked)]);
        match via.stitch_group {
            Some(group) => {
                hasher.update([1]);
                hasher.update(group.as_bytes());
            }
            None => hasher.update([0]),
        }
        hash_json(&mut hasher, &via.protection)?;
        hash_point(&mut hasher, via.at);
        hash_i64(&mut hasher, via.diameter_nm);
        hash_i64(&mut hasher, via.drill_nm);
        hash_json(&mut hasher, &via.net_assignment)?;
        hash_json(&mut hasher, &via.test_points)?;
        // Boards with through vias only keep their digest.
        if let Some(span) = &via.span {
            hasher.update(b"span");
            hasher.update(span.start().as_bytes());
            hasher.update(span.end().as_bytes());
        }
    }
    Ok(finalize_hex(hasher))
}

/// Hash all authored circular arc tracks in ascending UUID order.
fn digest_arc_tracks(arcs: &[ArcTrack]) -> String {
    let mut sorted: Vec<&ArcTrack> = arcs.iter().collect();
    sorted.sort_by_key(|arc| arc.id);
    let mut hasher = Sha256::new();
    hasher.update(b"pcbcraft:census:arcs:v1\0");
    hash_u64(&mut hasher, sorted.len() as u64);
    for arc in sorted {
        hasher.update(arc.id.as_bytes());
        hasher.update(arc.layer.as_bytes());
        hash_i64(&mut hasher, arc.width_nm);
        hash_point(&mut hasher, arc.center);
        hash_point(&mut hasher, arc.start);
        hash_point(&mut hasher, arc.end);
        let direction = match arc.direction {
            Direction::Clockwise => 0u8,
            Direction::Counterclockwise => 1u8,
        };
        hasher.update([direction]);
    }
    finalize_hex(hasher)
}

/// Hash all board drawings in ascending UUID order.
fn digest_drawings(drawings: &[Drawing]) -> Result<String, CommandError> {
    let mut sorted: Vec<&Drawing> = drawings.iter().collect();
    sorted.sort_by_key(|drawing| drawing.id);
    let mut hasher = Sha256::new();
    hasher.update(b"pcbcraft:census:drawings:v1\0");
    hash_u64(&mut hasher, sorted.len() as u64);
    for drawing in sorted {
        hasher.update(drawing.id.as_bytes());
        hasher.update(drawing.layer.as_bytes());
        hasher.update([u8::from(drawing.closed), u8::from(drawing.filled)]);
        hash_opt_i64(&mut hasher, drawing.stroke_nm);
        hash_u64(&mut hasher, drawing.points.len() as u64);
        for point in &drawing.points {
            hash_point(&mut hasher, *point);
        }
        hash_json(&mut hasher, &drawing.arcs)?;
        hash_json(&mut hasher, &drawing.text)?;
        hash_json(&mut hasher, &drawing.code)?;
    }
    Ok(finalize_hex(hasher))
}

/// Hash all authored copper zones in ascending UUID order.
fn digest_zones(zones: &[Zone]) -> String {
    let mut sorted: Vec<&Zone> = zones.iter().collect();
    sorted.sort_by_key(|zone| zone.id);
    let mut hasher = Sha256::new();
    hasher.update(b"pcbcraft:census:zones:v2\0");
    hash_u64(&mut hasher, sorted.len() as u64);
    for zone in sorted {
        let Zone { id, layers, net, points, holes, options, outline_tie } = zone;
        hasher.update(id.as_bytes());
        hash_u64(&mut hasher, layers.len() as u64);
        for layer in layers {
            hasher.update(layer.as_bytes());
        }
        hasher.update(net.as_bytes());
        hash_u64(&mut hasher, points.len() as u64);
        for point in points {
            hash_point(&mut hasher, *point);
        }
        hash_u64(&mut hasher, holes.len() as u64);
        for hole in holes {
            hash_u64(&mut hasher, hole.len() as u64);
            for point in hole {
                hash_point(&mut hasher, *point);
            }
        }
        let ZoneOptions {
            priority,
            clearance_nm,
            thermal_gap_nm,
            spoke_width_nm,
            connection,
            min_island_area_nm2,
            remove_unconnected_islands,
            min_width_nm,
            min_unconnected_island_area_nm2,
            hatch,
        } = options;
        hasher.update(priority.to_le_bytes());
        hash_opt_i64(&mut hasher, *clearance_nm);
        hash_i64(&mut hasher, *thermal_gap_nm);
        hash_i64(&mut hasher, *spoke_width_nm);
        let connection = match connection {
            Connection::Thermal => 0u8,
            Connection::Solid => 1u8,
            Connection::None => 2u8,
        };
        hasher.update([connection]);
        hash_u64(&mut hasher, *min_island_area_nm2);
        hasher.update([u8::from(*remove_unconnected_islands)]);
        hash_i64(&mut hasher, *min_width_nm);
        hash_u64(&mut hasher, *min_unconnected_island_area_nm2);
        match hatch {
            Some(Hatch { line_width_nm, gap_nm, angle_mdeg }) => {
                hasher.update([1]);
                hash_i64(&mut hasher, *line_width_nm);
                hash_i64(&mut hasher, *gap_nm);
                hasher.update(angle_mdeg.to_le_bytes());
            }
            None => hasher.update([0]),
        }
        hash_opt_i64(&mut hasher, outline_tie.map(|tie| tie.pullback_nm));
    }
    finalize_hex(hasher)
}
