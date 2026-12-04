//! Authored layer/net selections on one physical board, independent of stack construction and fill.

#[cfg(test)]
mod tests;

use super::{
    setup::{self, BoardSetup},
    view::BoardView,
};
use crate::{
    board::update::SourceCapture,
    nets::{Record, Registry, Retirement, State},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Weak},
};
use uuid::Uuid;

/// A whole-layer plane-net expectation. Changing it never creates or retargets copper.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlaneDefault {
    pub layer: Uuid,
    pub net: Uuid,
}

/// One explicitly selected reference copper layer and exact persistent net UUID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceTarget {
    pub layer: Uuid,
    pub net: Uuid,
}

/// One signal layer's selected reference(s). Above is toward front; below is toward back.
/// These directions impose no adjacency or copper-role requirement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignalReferences {
    pub signal_layer: Uuid,
    #[serde(default, deserialize_with = "crate::nets::intent::present_named", skip_serializing_if = "Option::is_none")]
    pub above: Option<ReferenceTarget>,
    #[serde(default, deserialize_with = "crate::nets::intent::present_named", skip_serializing_if = "Option::is_none")]
    pub below: Option<ReferenceTarget>,
}

/// Reusable reference choices with an independent board-local identity. Neither the label
/// nor this record's existence assigns it to a signal or an electrical policy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceProfile {
    pub id: Uuid,
    pub name: String,
    #[serde(deserialize_with = "crate::nets::intent::named_rows")]
    pub signals: Vec<SignalReferences>,
}

impl ReferenceProfile {
    /// Allocate an identity for an unapplied named draft. Supply mappings before adopting it.
    pub fn new_draft(name: String) -> Result<Self, crate::CommandError> {
        setup::valid_text("reference profile name", &name).map_err(crate::CommandError::InvalidParams)?;
        Ok(Self { id: crate::fresh_id()?, name, signals: Vec::new() })
    }

    /// Find a mapping by exact signal layer ID; no fallback to adjacent layers or board defaults.
    pub fn signal(&self, layer: Uuid) -> Option<&SignalReferences> {
        self.signals.iter().find(|row| row.signal_layer == layer)
    }
}

/// A reference layer's direction in physical copper order.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceSide {
    Above,
    Below,
}

impl ReferenceSide {
    /// The reference must be strictly on this side of the signal, not on the same layer.
    pub(super) fn includes(self, signal_position: usize, reference_position: usize) -> bool {
        match self {
            Self::Above => reference_position < signal_position,
            Self::Below => reference_position > signal_position,
        }
    }

    /// Stable direction spelling used by authoring and inspection.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Above => "above",
            Self::Below => "below",
        }
    }
}

/// Address one authored reference binding, not every use of its net.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReferenceBinding {
    PlaneDefault { layer: Uuid },
    ProfileSide { profile: Uuid, signal_layer: Uuid, side: ReferenceSide },
}

impl ReferenceBinding {
    /// Bound selector and native baseline rows by the maximum possible authored bindings.
    const MAX_BINDINGS: usize = setup::MAX_COPPER + ReferenceIntent::MAX_PROFILES * (2 * setup::MAX_COPPER - 2);

    /// Describe the optional Setup Preview/Apply selector list; the engine derives lineage itself.
    pub(crate) fn review_schema() -> Value {
        let id = crate::non_nil_uuid_schema();
        json!({"type":"array","maxItems":Self::MAX_BINDINGS,"uniqueItems":true,
            "description":"Explicitly reaffirm the current net lineage of these unchanged saved reference bindings. New or changed bindings attest their selected active net automatically. Omit to preserve the prior review of every unchanged binding.",
            "items":{"oneOf":[
                {"type":"object","additionalProperties":false,"required":["kind","layer"],"properties":{"kind":{"const":"plane_default"},"layer":id}},
                {"type":"object","additionalProperties":false,"required":["kind","profile","signal_layer","side"],"properties":{
                    "kind":{"const":"profile_side"},"profile":id,"signal_layer":id,"side":{"enum":["above","below"]}}}
            ]}
        })
    }

    /// Validate and canonicalize the selector list without consulting a live board.
    pub(crate) fn parse_reviews(value: &Value) -> Result<Vec<Self>, String> {
        let values =
            value.as_array().filter(|values| values.len() <= Self::MAX_BINDINGS).ok_or("Expected a bounded list of reference bindings to review.")?;
        let mut bindings = values.iter().map(crate::nets::intent::named).collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())?;
        if bindings.iter().any(|binding| match *binding {
            Self::PlaneDefault { layer } => layer.is_nil(),
            Self::ProfileSide { profile, signal_layer, .. } => profile.is_nil() || signal_layer.is_nil(),
        }) {
            return Err("Reference binding IDs must be non-nil.".into());
        }
        bindings.sort_unstable();
        if bindings.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err("A reference binding may only be reaffirmed once per request.".into());
        }
        Ok(bindings)
    }
}

/// Current authority of one saved reference choice. `Split` requires explicit review even if
/// the UUID still resolves to an active branch; inactive nets must be replaced or cleared.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReferenceBindingState {
    Ready,
    Split,
    Ambiguous,
    Retired,
    Missing,
}

impl ReferenceBindingState {
    /// Stable single-word reason for tools and command diagnostics.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Split => "split",
            Self::Ambiguous => "ambiguous",
            Self::Retired => "retired",
            Self::Missing => "missing",
        }
    }
}

/// Canonical physical-board intent. No profile is selected implicitly, and none of these
/// records represent a zone, physical connection, or result of analysis.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "IntentRecords")]
pub struct ReferenceIntent {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    plane_defaults: Vec<PlaneDefault>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    profiles: Vec<ReferenceProfile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IntentRecords {
    #[serde(default, deserialize_with = "crate::nets::intent::named_rows")]
    plane_defaults: Vec<PlaneDefault>,
    #[serde(default, deserialize_with = "crate::nets::intent::named_rows")]
    profiles: Vec<ReferenceProfile>,
}

impl TryFrom<IntentRecords> for ReferenceIntent {
    type Error = String;

    /// Validate local record shape before board addressing, then sort by stable UUID only.
    fn try_from(records: IntentRecords) -> Result<Self, String> {
        Self::new(records.plane_defaults, records.profiles)
    }
}

impl ReferenceIntent {
    /// Maximum number of named profiles in a board's intent catalog.
    pub const MAX_PROFILES: usize = 128;

    /// Create canonical records without binding them to a board. Apply still validates layer
    /// directions and net authority against the addressed board's candidate stack.
    pub fn new(plane_defaults: Vec<PlaneDefault>, profiles: Vec<ReferenceProfile>) -> Result<Self, String> {
        let mut records = IntentRecords { plane_defaults, profiles };
        if records.plane_defaults.len() > setup::MAX_COPPER || records.profiles.len() > Self::MAX_PROFILES {
            return Err(format!("reference intent supports at most {} plane defaults and {} profiles", setup::MAX_COPPER, Self::MAX_PROFILES));
        }
        records.plane_defaults.sort_unstable_by_key(|row| row.layer);
        if records.plane_defaults.windows(2).any(|rows| rows[0].layer == rows[1].layer) {
            return Err("only one plane default may be assigned to each copper layer".into());
        }
        records.profiles.sort_unstable_by_key(|profile| profile.id);
        let mut names = BTreeSet::new();
        for profile in &mut records.profiles {
            setup::valid_text("reference profile name", &profile.name)?;
            if profile.id.is_nil() {
                return Err("reference profile ID must be non-nil".into());
            }
            if !names.insert(profile.name.to_lowercase()) {
                return Err(format!("duplicate reference profile name: {}", profile.name));
            }
            if !(1..=setup::MAX_COPPER).contains(&profile.signals.len()) {
                return Err(format!("reference profile {} needs 1 to {} signal-layer mappings", profile.id, setup::MAX_COPPER));
            }
            profile.signals.sort_unstable_by_key(|row| row.signal_layer);
            if profile.signals.windows(2).any(|rows| rows[0].signal_layer == rows[1].signal_layer) {
                return Err(format!("reference profile {} maps a signal layer more than once", profile.id));
            }
            if profile.signals.iter().any(|row| row.above.is_none() && row.below.is_none()) {
                return Err(format!("reference profile {} needs at least one reference per signal layer", profile.id));
            }
        }
        if records.profiles.windows(2).any(|rows| rows[0].id == rows[1].id) {
            return Err("duplicate reference profile ID".into());
        }
        Ok(Self { plane_defaults: records.plane_defaults, profiles: records.profiles })
    }

    /// Whether saving can omit both the intent field and its version gate.
    pub fn is_empty(&self) -> bool {
        self.plane_defaults.is_empty() && self.profiles.is_empty()
    }

    /// Whole-layer expectations ordered by stable layer UUID, not physical position.
    pub fn plane_defaults(&self) -> &[PlaneDefault] {
        &self.plane_defaults
    }

    /// Reusable profiles ordered by stable profile UUID, not by name.
    pub fn profiles(&self) -> &[ReferenceProfile] {
        &self.profiles
    }

    /// Look up the exact authored net, including a saved identity that may now need review.
    pub fn plane_default(&self, layer: Uuid) -> Option<Uuid> {
        self.plane_defaults.binary_search_by_key(&layer, |row| row.layer).ok().map(|i| self.plane_defaults[i].net)
    }

    /// Look up an explicitly selected profile; no default profile is inferred.
    pub fn profile(&self, id: Uuid) -> Option<&ReferenceProfile> {
        self.profiles.binary_search_by_key(&id, |row| row.id).ok().map(|i| &self.profiles[i])
    }

    /// Return the exact target of a board-local binding, without resolving or substituting nets.
    pub fn binding_target(&self, binding: ReferenceBinding) -> Option<ReferenceTarget> {
        match binding {
            ReferenceBinding::PlaneDefault { layer } => self.plane_default(layer).map(|net| ReferenceTarget { layer, net }),
            ReferenceBinding::ProfileSide { profile, signal_layer, side } => {
                let mapping = self.profile(profile)?.signal(signal_layer)?;
                match side {
                    ReferenceSide::Above => mapping.above,
                    ReferenceSide::Below => mapping.below,
                }
            }
        }
    }

    /// Enumerate authored binding addresses and targets, in the same order as their native keys.
    fn bindings(&self) -> impl Iterator<Item = (ReferenceBinding, ReferenceTarget)> + '_ {
        self.plane_defaults
            .iter()
            .map(|&PlaneDefault { layer, net }| (ReferenceBinding::PlaneDefault { layer }, ReferenceTarget { layer, net }))
            .chain(self.profiles.iter().flat_map(|profile| {
                profile.signals.iter().flat_map(|mapping| {
                    [(ReferenceSide::Above, mapping.above), (ReferenceSide::Below, mapping.below)].into_iter().filter_map(|(side, target)| {
                        Some((ReferenceBinding::ProfileSide { profile: profile.id, signal_layer: mapping.signal_layer, side }, target?))
                    })
                })
            }))
    }

    /// Check exact layer membership and physical side against the candidate stack. Read/save
    /// pass no prior intent and permit reserved historical nets; edits pass prior intent and
    /// permit inactive identities only in the exact same default or profile/signal/side binding.
    pub(crate) fn validate(&self, setup: Option<&BoardSetup>, registry: &Registry, previous: Option<&Self>) -> Result<(), String> {
        if self.is_empty() {
            return Ok(());
        }
        let setup = setup.ok_or("reference intent requires a configured board stackup")?;
        let positions: BTreeMap<_, _> = setup.copper_stack().enumerate().map(|(index, copper)| (copper.layer, index)).collect();
        let position = |layer| positions.get(&layer).copied().ok_or_else(|| format!("reference intent names an absent or non-copper layer {layer}"));
        for row in &self.plane_defaults {
            position(row.layer)?;
            let unchanged = previous.is_none_or(|before| before.plane_default(row.layer) == Some(row.net));
            validate_net(registry, row.net, unchanged).map_err(|error| format!("plane default on layer {}: {error}", row.layer))?;
        }
        for profile in &self.profiles {
            let before = previous.and_then(|intent| intent.profile(profile.id));
            for row in &profile.signals {
                let context = || format!("reference profile {} for signal layer {}", profile.id, row.signal_layer);
                let signal = position(row.signal_layer).map_err(|e| format!("{}: {e}", context()))?;
                let old = before.and_then(|profile| profile.signal(row.signal_layer));
                for (target, retained, direction) in [
                    (row.above, old.and_then(|old| old.above), ReferenceSide::Above),
                    (row.below, old.and_then(|old| old.below), ReferenceSide::Below),
                ] {
                    let Some(target) = target else { continue };
                    let side = direction.as_str();
                    let reference = position(target.layer).map_err(|e| format!("{} ({side}): {e}", context()))?;
                    if !direction.includes(signal, reference) {
                        return Err(format!("{}: reference layer {} must be {side} its signal layer", context(), target.layer));
                    }
                    let unchanged = previous.is_none() || Some(target) == retained;
                    validate_net(registry, target.net, unchanged).map_err(|error| format!("{} ({side}): {error}", context()))?;
                }
            }
        }
        Ok(())
    }

    /// Describe the complete optional Board Setup candidate; omission preserves, `{}` clears.
    /// Cross-record and physical constraints are checked by the addressed board transaction.
    pub(crate) fn schema() -> Value {
        let id = crate::non_nil_uuid_schema();
        let target = json!({"type":"object","additionalProperties":false,"required":["layer","net"],"properties":{"layer":id,"net":id}});
        let signal = json!({"type":"object","additionalProperties":false,"required":["signal_layer"],"anyOf":[{"required":["above"]},{"required":["below"]}],"properties":{
            "signal_layer":id,"above":target,"below":target
        }});
        let profile = json!({"type":"object","additionalProperties":false,"required":["id","name","signals"],"properties":{
            "id":id,"name":{"type":"string","minLength":1,"maxLength":setup::MAX_NAME},"signals":{"type":"array","minItems":1,"maxItems":setup::MAX_COPPER,"items":signal}
        }});
        json!({"type":"object","additionalProperties":false,
            "description":"Complete board-local reference intent. Omit to preserve; send an empty object to clear. Reference layers are named explicitly: above toward the front, below toward the back. Newly selected nets must have an active registered UUID on this board.",
            "properties":{
                "plane_defaults":{"type":"array","maxItems":setup::MAX_COPPER,"items":target},
                "profiles":{"type":"array","maxItems":Self::MAX_PROFILES,"items":profile}
            }
        })
    }
}

/// Native-only per-binding review. Historical counts remain readable but do not identify
/// which branches the user reviewed; only an exact fingerprint can authorize a split binding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReviewedLineage {
    #[serde(deserialize_with = "crate::nets::intent::named")]
    binding: ReferenceBinding,
    #[serde(default, deserialize_with = "setup::present", skip_serializing_if = "Option::is_none")]
    splits_seen: Option<u32>,
    #[serde(default, deserialize_with = "setup::present", skip_serializing_if = "Option::is_none")]
    branch_fingerprint: Option<String>,
}

impl ReviewedLineage {
    /// A row has one proof representation, never both, and no empty or unbounded payload.
    fn valid(&self) -> bool {
        match (&self.splits_seen, &self.branch_fingerprint) {
            (Some(count), None) => (1..=crate::nets::MAX_RECORDS as u32).contains(count),
            (None, Some(digest)) => digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
            _ => false,
        }
    }
}

/// The board snapshot owns last-reviewed lineage next to the editable choices. Only the latter
/// are exposed to Setup editors; updates attest from the addressed registry, not caller claims.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StoredReferenceIntent {
    intent: ReferenceIntent,
    reviewed_lineage: Vec<ReviewedLineage>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredIntentRecords {
    #[serde(default, deserialize_with = "crate::nets::intent::named_rows")]
    plane_defaults: Vec<PlaneDefault>,
    #[serde(default, deserialize_with = "crate::nets::intent::named_rows")]
    profiles: Vec<ReferenceProfile>,
    #[serde(default, deserialize_with = "crate::nets::intent::named_rows")]
    reviewed_lineage: Vec<ReviewedLineage>,
}

impl<'de> Deserialize<'de> for StoredReferenceIntent {
    /// Native intent is a named object; reject positional encodings and keep duplicate-key checks.
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        let fields = crate::nets::intent::named::<_, StoredIntentRecords>(de)?;
        Self::try_from(fields).map_err(serde::de::Error::custom)
    }
}

impl TryFrom<StoredIntentRecords> for StoredReferenceIntent {
    type Error = String;

    /// Canonicalize the saved rows; their registry bounds are checked after loading the board.
    fn try_from(records: StoredIntentRecords) -> Result<Self, String> {
        let intent = ReferenceIntent::new(records.plane_defaults, records.profiles)?;
        let mut reviewed_lineage = records.reviewed_lineage;
        if reviewed_lineage.len() > ReferenceBinding::MAX_BINDINGS || reviewed_lineage.iter().any(|row| !row.valid()) {
            return Err("Saved reference lineage must have only bounded, well-formed review rows.".into());
        }
        reviewed_lineage.sort_unstable_by_key(|row| row.binding);
        if reviewed_lineage.windows(2).any(|pair| pair[0].binding == pair[1].binding) {
            return Err("Saved reference lineage has duplicate binding rows.".into());
        }
        Ok(Self { intent, reviewed_lineage })
    }
}

impl StoredReferenceIntent {
    /// Return the authoring DTO, without stored lineage attestations.
    pub(crate) fn intent(&self) -> &ReferenceIntent {
        &self.intent
    }

    /// A native format gate is only required by a nonempty authoring DTO.
    pub(crate) fn is_empty(&self) -> bool {
        self.intent.is_empty()
    }

    /// Canonical sparse attestations for per-row native encoding.
    pub(crate) fn reviewed_lineage(&self) -> &[ReviewedLineage] {
        &self.reviewed_lineage
    }

    /// Old count-only boards keep their original file header until an exact review is authored.
    pub(crate) fn has_exact_lineage(&self) -> bool {
        self.reviewed_lineage.iter().any(|row| row.branch_fingerprint.is_some())
    }

    /// A valid but stale fingerprint remains readable after an alternate history or file merge.
    /// Structural binding errors still fail load; authority is determined by the live comparison.
    pub(crate) fn validate(&self, setup: Option<&BoardSetup>, registry: &Registry) -> Result<(), String> {
        self.intent.validate(setup, registry, None)?;
        if self.reviewed_lineage.iter().any(|row| self.intent.binding_target(row.binding).is_none()) {
            return Err("Saved reference lineage names an absent binding.".into());
        }
        Ok(())
    }

    /// Prepare an atomic Setup edit. Only changed sites or explicitly reaffirmed sites take a
    /// new baseline. Unchanged historical selections remain readable but cannot be reaffirmed.
    pub(super) fn edit(
        &self,
        intent: &ReferenceIntent,
        reviews: &[ReferenceBinding],
        setup: &BoardSetup,
        registry: &Registry,
    ) -> Result<Self, String> {
        intent.validate(Some(setup), registry, Some(&self.intent))?;
        for binding in reviews {
            let target = intent
                .binding_target(*binding)
                .filter(|target| self.intent.binding_target(*binding) == Some(*target))
                .ok_or_else(|| format!("Only an unchanged saved reference binding can be reaffirmed: {binding:?}."))?;
            validate_net(registry, target.net, false)?;
        }
        let fingerprints = branch_fingerprints(registry);
        let reviewed_lineage = intent
            .bindings()
            .filter_map(|(binding, target)| {
                let reaffirm = reviews.binary_search(&binding).is_ok();
                let unchanged = self.intent.binding_target(binding) == Some(target);
                if unchanged && !reaffirm {
                    self.lineage_review(binding).cloned()
                } else {
                    let fingerprint = fingerprints.get(&target.net)?.clone();
                    Some(ReviewedLineage { binding, splits_seen: None, branch_fingerprint: Some(fingerprint) })
                }
            })
            .collect();
        Ok(Self { intent: intent.clone(), reviewed_lineage })
    }

    /// Find one saved review without crossing the binding's default/profile/physical-side key.
    fn lineage_review(&self, binding: ReferenceBinding) -> Option<&ReviewedLineage> {
        self.reviewed_lineage.binary_search_by_key(&binding, |row| row.binding).ok().map(|i| &self.reviewed_lineage[i])
    }

    /// A missing review authorizes only an unsplit binding; a count-only review never authorizes.
    fn lineage_matches(&self, binding: ReferenceBinding, current: Option<&str>) -> bool {
        match self.lineage_review(binding) {
            Some(row) => row.branch_fingerprint.as_deref().is_some_and(|saved| Some(saved) == current),
            None => current.is_none(),
        }
    }

    /// Evaluate a binding against a caller-provided lineage lookup. Inactive states take
    /// precedence; neither a split nor a historical state can silently choose another net.
    fn state(&self, binding: ReferenceBinding, registry: &Registry, lineage_matches: impl FnOnce(Uuid) -> bool) -> Option<ReferenceBindingState> {
        let target = self.intent.binding_target(binding)?;
        Some(match net_state(registry, target.net) {
            Some(State::Active {}) if !lineage_matches(target.net) => ReferenceBindingState::Split,
            Some(State::Active {}) => ReferenceBindingState::Ready,
            Some(State::Ambiguous { .. }) => ReferenceBindingState::Ambiguous,
            Some(State::Retired { .. }) => ReferenceBindingState::Retired,
            None => ReferenceBindingState::Missing,
        })
    }
}

/// Read only canonical registry identity; never follow an ambiguity branch or successor.
fn net_state(registry: &Registry, net: Uuid) -> Option<&State> {
    registry.records.binary_search_by_key(&net, |record| record.id).ok().map(|i| &registry.records[i].state)
}

/// Require exact registered identity, and current authority when authoring or reaffirming a binding.
fn validate_net(registry: &Registry, net: Uuid, allow_historical: bool) -> Result<(), String> {
    match net_state(registry, net) {
        Some(state) if allow_historical || matches!(state, State::Active {}) => Ok(()),
        Some(_) => Err(format!("net {net} needs review; select an active registered net for a new or changed binding")),
        None => Err(format!("net {net} is not registered on this board")),
    }
}

/// Process-local cache basis for active reference net names and lineage. It retains neither a
/// project snapshot nor a graph and cannot be used as electrical authority or serialized.
#[derive(Debug)]
pub struct ReferenceNetBasis {
    board: super::view::BoardTarget,
    registry: Weak<Registry>,
    components: Weak<BTreeMap<u64, crate::PartInstance>>,
    sheets: Weak<Vec<crate::sheets::SchematicSheet>>,
}

impl ReferenceNetBasis {
    /// Compare authored inputs, not the disposable graph caches (which a board-only edit can
    /// invalidate in a project with named nets). An expired old input is conservatively different.
    pub fn is_current(&self, board: BoardView<'_>) -> bool {
        let project = board.project();
        self.board == board.target
            && self.registry.as_ptr() == Arc::as_ptr(&project.net_registry)
            && self.components.as_ptr() == Arc::as_ptr(&project.components)
            && (self.sheets.as_ptr() == Arc::as_ptr(&project.sheets)
                || self.sheets.upgrade().is_some_and(|previous| {
                    previous.len() == project.sheets.len()
                        && previous.iter().zip(project.sheets.iter()).all(|(old, new)| {
                            old.sheet_id == new.sheet_id
                                && old.sheet_name == new.sheet_name
                                && old.occurrence_id == new.occurrence_id
                                && Arc::ptr_eq(&old.symbols, &new.symbols)
                                && Arc::ptr_eq(&old.wires, &new.wires)
                                && Arc::ptr_eq(&old.junctions, &new.junctions)
                                && Arc::ptr_eq(&old.labels, &new.labels)
                                && Arc::ptr_eq(&old.net_labels, &new.net_labels)
                                && Arc::ptr_eq(&old.subsheets, &new.subsheets)
                        })
                }))
    }
}

/// The current display name of an eligible registered net, not a derived or historical target.
#[derive(Clone, Copy, Debug)]
pub struct ReferenceNetName<'a> {
    pub id: Uuid,
    pub name: &'a str,
}

/// A manual reference net choice attested against the current branch identities. This belongs
/// to the view, not the board's saved per-binding reviews.
#[derive(Debug)]
pub struct ManualReferenceNet {
    id: Uuid,
    registry: Weak<Registry>,
    branches: Vec<Uuid>,
    resolution: Option<[u8; 32]>,
}

impl ManualReferenceNet {
    /// The exact chosen UUID, never a followed successor.
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// Capture an active selection without resolving or following any historical UUID.
    pub fn choose(board: BoardView<'_>, id: Uuid) -> Option<Self> {
        let registry = &board.project().net_registry;
        matches!(net_state(registry, id), Some(State::Active {})).then(|| {
            let (branches, resolution) = manual_branch_evidence(registry, id);
            Self { id, registry: Arc::downgrade(registry), branches, resolution }
        })
    }

    /// Retain an active choice only if its resolution is unchanged and no new meaningful branch
    /// appeared. Undo can remove branches; advance the local attestation so redo needs a new choice.
    pub fn retain(&mut self, board: BoardView<'_>) -> bool {
        let registry = &board.project().net_registry;
        if self.registry.as_ptr() == Arc::as_ptr(registry) {
            return true;
        }
        if !matches!(net_state(registry, self.id), Some(State::Active {})) {
            return false;
        }
        let (branches, resolution) = manual_branch_evidence(registry, self.id);
        if resolution != self.resolution || branches.iter().any(|id| self.branches.binary_search(id).is_err()) {
            return false;
        }
        self.branches = branches;
        self.registry = Arc::downgrade(registry);
        true
    }
}

/// Explicit resolution retires the chosen branch in favor of the revived UUID. The branch can
/// itself be a merge result, so do not require it to be a direct descendant of that UUID.
fn resolution(record: &Record) -> Option<(&SourceCapture, &[Uuid])> {
    match &record.state {
        State::Retired { snapshot, reason: Retirement::Resolution, successors } => Some((snapshot, successors)),
        _ => None,
    }
}

/// Visit exact direct branches and reverse resolution edges in canonical source UUID order.
fn net_history(registry: &Registry, net: Uuid) -> impl Iterator<Item = (Uuid, bool, Option<&SourceCapture>)> + '_ {
    registry.records.iter().filter_map(move |record| {
        let branch = record.lineage.iter().any(|parent| parent.net == Some(net));
        let chosen = resolution(record).filter(|(_, targets)| targets.binary_search(&net).is_ok()).map(|(capture, _)| capture);
        (branch || chosen.is_some()).then_some((record.id, branch, chosen))
    })
}

/// Add the chosen branch and its immutable capture, not today's anchors or graph membership.
/// All fields have fixed widths (UUID, UUID, 64 lowercase digest bytes).
fn add_resolution(digest: &mut Option<Sha256>, parent: Uuid, branch: Uuid, capture: &SourceCapture) {
    let digest = digest.get_or_insert_with(|| {
        let mut digest = Sha256::new();
        digest.update(b"pcbcraft:reference-resolutions:1\0");
        digest.update(parent.as_bytes());
        digest
    });
    digest.update(branch.as_bytes());
    digest.update(capture.capture_id.as_bytes());
    digest.update(capture.content_digest.as_bytes());
}

/// Keep manual choices across disappearing direct branches as before, but not across resolution
/// changes skipped between observations. Storage and transient selection use the same records.
fn manual_branch_evidence(registry: &Registry, parent: Uuid) -> (Vec<Uuid>, Option<[u8; 32]>) {
    let mut branches = Vec::new();
    let mut resolutions = None;
    for (id, branch, chosen) in net_history(registry, parent) {
        if branch {
            branches.push(id);
        }
        if let Some(capture) = chosen {
            add_resolution(&mut resolutions, parent, id, capture);
        }
    }
    (branches, resolutions.map(|digest| digest.finalize().into()))
}

/// Collect branch and resolution evidence without keeping all registry edges or rebuilding a graph.
struct BranchFingerprint {
    parent: Uuid,
    branches: Option<(Uuid, Sha256)>,
    resolutions: Option<Sha256>,
}

impl BranchFingerprint {
    /// Keep the original domain for descendant-only reviews to avoid unnecessary re-review.
    fn new(parent: Uuid) -> Self {
        Self { parent, branches: None, resolutions: None }
    }

    /// Multiple provenance entries from the same child to the same parent are one branch.
    fn branch(&mut self, id: Uuid) {
        let (last, digest) = self.branches.get_or_insert_with(|| {
            let mut digest = Sha256::new();
            digest.update(b"pcbcraft:reference-branches:1\0");
            digest.update(self.parent.as_bytes());
            (Uuid::nil(), digest)
        });
        if *last != id {
            digest.update(id.as_bytes());
            *last = id;
        }
    }

    /// Add an immutable explicit resolution in source UUID order.
    fn resolution(&mut self, id: Uuid, capture: &SourceCapture) {
        add_resolution(&mut self.resolutions, self.parent, id, capture);
    }

    /// Resolved histories cannot match old descendant-only attestations. Keep their on-disk
    /// shape and syntax unchanged: only a deliberate review replaces an obsolete digest.
    fn finish(self) -> Option<String> {
        let branches = self.branches.map(|(_, digest)| digest.finalize());
        if let Some(resolutions) = self.resolutions {
            let mut digest = Sha256::new();
            digest.update(b"pcbcraft:reference-branches:2\0");
            digest.update([u8::from(branches.is_some())]);
            if let Some(branches) = branches {
                digest.update(branches);
            }
            digest.update(resolutions.finalize());
            Some(format!("{:x}", digest.finalize()))
        } else {
            branches.map(|hash| format!("{hash:x}"))
        }
    }
}

/// Fingerprint one selected net without building all board review rows.
fn branch_fingerprint(registry: &Registry, parent: Uuid) -> Option<String> {
    let mut digest = BranchFingerprint::new(parent);
    for (id, branch, chosen) in net_history(registry, parent) {
        if branch {
            digest.branch(id);
        }
        if let Some(capture) = chosen {
            digest.resolution(id, capture);
        }
    }
    digest.finish()
}

/// Bulk query for setup forms, hashing the same evidence in the same registry order once.
fn branch_fingerprints(registry: &Registry) -> BTreeMap<Uuid, String> {
    let mut digests = BTreeMap::new();
    for record in &registry.records {
        for parent in record.lineage.iter().filter_map(|source| source.net) {
            digests.entry(parent).or_insert_with(|| BranchFingerprint::new(parent)).branch(record.id);
        }
        if let Some((capture, targets)) = resolution(record) {
            for &parent in targets {
                digests.entry(parent).or_insert_with(|| BranchFingerprint::new(parent)).resolution(record.id, capture);
            }
        }
    }
    digests.into_iter().filter_map(|(parent, digest)| digest.finish().map(|hash| (parent, hash))).collect()
}

/// Project one active registry record through the same shared schematic display graph.
fn reference_record_name<'a>(project: &'a crate::Project, record: &Record) -> Option<&'a str> {
    let electrical = project.borrowed_electrical_connectivity();
    record
        .anchors()
        .filter_map(|anchor| project.anchor_endpoint(anchor))
        .find_map(|endpoint| electrical.overview_net_index(endpoint))
        .and_then(|index| electrical.borrowed_net_name(index))
}

impl<'a> BoardView<'a> {
    /// Capture the source of active names without walking a graph or retaining its snapshot.
    pub fn reference_net_basis(self) -> ReferenceNetBasis {
        let project = self.project();
        ReferenceNetBasis {
            board: self.target,
            registry: Arc::downgrade(&project.net_registry),
            components: Arc::downgrade(&project.components),
            sheets: Arc::downgrade(&project.sheets),
        }
    }

    /// Enumerate active, exact reference nets. Names use the shared electrical display cache;
    /// even a missing display label cannot hide a registered net or make it ineligible.
    pub fn reference_net_names(self) -> impl Iterator<Item = ReferenceNetName<'a>> + 'a {
        let project = self.project();
        project
            .net_registry
            .records
            .iter()
            .filter(|record| matches!(record.state, State::Active {}))
            .map(move |record| ReferenceNetName { id: record.id, name: reference_record_name(project, record).unwrap_or("Unresolved net") })
    }

    /// Resolve a reported UUID without walking the registry. The shared graph and its lookup
    /// caches may initialize, so snapshot report workers use this rather than painted controls.
    pub(super) fn reference_net_name(self, net: Uuid) -> Option<&'a str> {
        let project = self.project();
        let records = &project.net_registry.records;
        let record = &records[records.binary_search_by_key(&net, |record| record.id).ok()?];
        matches!(record.state, State::Active {}).then(|| reference_record_name(project, record)).flatten()
    }

    /// Borrow authored intent for this board, without inferring connections or promoting a net.
    pub fn reference_intent(self) -> &'a ReferenceIntent {
        self.project().board.reference_intent.intent()
    }

    /// List authored zones on the target layer whose exact net UUID differs from the
    /// supplied default. This advisory does not inspect fill, geometry, or net authority.
    pub fn plane_default_zone_differences(self, target: ReferenceTarget) -> impl Iterator<Item = &'a super::zones::Zone> + 'a {
        self.zones().iter().filter(move |zone| zone.layer == target.layer && zone.net != target.net)
    }

    /// Check the exact saved binding against the current registry; `None` means no such binding.
    pub fn reference_binding_state(self, binding: ReferenceBinding) -> Option<ReferenceBindingState> {
        let project = self.project();
        let stored = &project.board.reference_intent;
        stored.state(binding, &project.net_registry, |net| stored.lineage_matches(binding, branch_fingerprint(&project.net_registry, net).as_deref()))
    }

    /// Capture all non-ready binding states in one registry pass for authoring forms.
    pub fn reference_bindings_needing_review(self) -> impl Iterator<Item = (ReferenceBinding, ReferenceBindingState)> + 'a {
        let project = self.project();
        let stored = &project.board.reference_intent;
        let fingerprints = if stored.is_empty() { BTreeMap::new() } else { branch_fingerprints(&project.net_registry) };
        stored.intent.bindings().filter_map(move |(binding, _)| {
            let state =
                stored.state(binding, &project.net_registry, |net| stored.lineage_matches(binding, fingerprints.get(&net).map(String::as_str)))?;
            (state != ReferenceBindingState::Ready).then_some((binding, state))
        })
    }
}
