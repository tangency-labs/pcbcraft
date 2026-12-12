//! Authored layer/net selections on one physical board, independent of stack construction and fill.

#[cfg(test)]
mod tests;

use super::reference_check::nets::{branch_fingerprint, branch_fingerprints, net_state};
use super::{
    setup::{self, BoardSetup},
    view::BoardView,
};
use crate::nets::{Registry, State};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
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
            "description":"Explicitly reaffirm the current net lineage of these unchanged saved reference bindings. New bindings and newly selected nets attest automatically; a move that only changes the reference layer while keeping the net UUID deliberately retains the prior review, so the binding stays pending. Omit to preserve the prior review of every unchanged binding.",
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
        let positions = framing_positions(setup)?;
        for index in 0..self.plane_defaults.len() {
            self.validate_plane_default_row(index, &positions, registry, previous)?;
        }
        for profile in 0..self.profiles.len() {
            for signal in 0..self.profiles[profile].signals.len() {
                self.validate_signal_row(profile, signal, &positions, registry, previous)?;
            }
        }
        Ok(())
    }

    /// Validate one plane-default row against the shared copper positions. An unchanged
    /// selection keeps reading a net that has since retired; `previous` from an edit supplies
    /// that comparison, and the decoder passes `None` so every saved row stays readable.
    pub(crate) fn validate_plane_default_row(
        &self,
        index: usize,
        positions: &BTreeMap<uuid::Uuid, usize>,
        registry: &Registry,
        previous: Option<&Self>,
    ) -> Result<(), String> {
        let row = &self.plane_defaults[index];
        let position = row_position(positions, row.layer)?;
        let _ = position;
        let unchanged = previous.is_none_or(|before| before.plane_default(row.layer) == Some(row.net));
        validate_net(registry, row.net, unchanged).map_err(|error| format!("plane default on layer {}: {error}", row.layer))
    }

    /// Map a flat signal cursor to its (profile, signal) pair, or `None` past the last row.
    /// Walking the profiles needs no allocation, so the step machine can resume anywhere.
    pub(crate) fn signal_at(&self, flat: usize) -> Option<(usize, usize)> {
        let mut remaining = flat;
        for (profile, row) in self.profiles.iter().enumerate() {
            if remaining < row.signals.len() {
                return Some((profile, remaining));
            }
            remaining -= row.signals.len();
        }
        None
    }

    /// The total signal rows across profiles; the step machine's stopping point.
    pub(crate) fn signal_count(&self) -> usize {
        self.profiles.iter().map(|profile| profile.signals.len()).sum()
    }

    /// Validate one profile signal row and its optional sides against the shared positions.
    /// Each side's layer must sit on its side of the signal layer, and a changed selection
    /// must name an active registered net; unchanged sides keep historical nets readable.
    pub(crate) fn validate_signal_row(
        &self,
        profile: usize,
        signal: usize,
        positions: &BTreeMap<uuid::Uuid, usize>,
        registry: &Registry,
        previous: Option<&Self>,
    ) -> Result<(), String> {
        let profile = &self.profiles[profile];
        let row = &profile.signals[signal];
        let context = || format!("reference profile {} for signal layer {}", profile.id, row.signal_layer);
        let signal_position = row_position(positions, row.signal_layer).map_err(|e| format!("{}: {e}", context()))?;
        let before = previous.and_then(|intent| intent.profile(profile.id)).and_then(|profile| profile.signal(row.signal_layer));
        for (target, retained, direction) in
            [(row.above, before.and_then(|old| old.above), ReferenceSide::Above), (row.below, before.and_then(|old| old.below), ReferenceSide::Below)]
        {
            let Some(target) = target else { continue };
            let side = direction.as_str();
            let reference = row_position(positions, target.layer).map_err(|e| format!("{} ({side}): {e}", context()))?;
            if !direction.includes(signal_position, reference) {
                return Err(format!("{}: reference layer {} must be {side} its signal layer", context(), target.layer));
            }
            let unchanged = previous.is_none() || Some(target) == retained;
            validate_net(registry, target.net, unchanged).map_err(|error| format!("{} ({side}): {error}", context()))?;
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
        for index in 0..self.reviewed_lineage.len() {
            self.validate_review_row(index)?;
        }
        Ok(())
    }

    /// Validate one saved review row: it must still name a binding the intent carries.
    /// The decoder steps this one row at a time so large catalogs stay resumable.
    pub(crate) fn validate_review_row(&self, index: usize) -> Result<(), String> {
        let row = &self.reviewed_lineage[index];
        if self.intent.binding_target(row.binding).is_none() {
            return Err("Saved reference lineage names an absent binding.".into());
        }
        Ok(())
    }

    /// Map a flat signal cursor to its (profile, signal) pair, or `None` past the last row.
    /// Walking the profiles needs no allocation, so the step machine can resume anywhere.
    pub(crate) fn signal_at(&self, flat: usize) -> Option<(usize, usize)> {
        self.intent.signal_at(flat)
    }

    /// The total signal rows across profiles; the step machine's stopping point.
    pub(crate) fn signal_count(&self) -> usize {
        self.intent.signal_count()
    }

    /// One plane-default row per decoder step.
    pub(crate) fn plane_default_count(&self) -> usize {
        self.intent.plane_defaults.len()
    }

    /// The row index for a decoder step cursor, or `None` past the last plane default.
    pub(crate) fn plane_default_row(&self, cursor: usize) -> Option<usize> {
        (cursor < self.intent.plane_defaults.len()).then_some(cursor)
    }

    /// One plane-default row, delegating to the shared row check.
    pub(crate) fn validate_plane_default_row(
        &self,
        index: usize,
        positions: &BTreeMap<uuid::Uuid, usize>,
        registry: &Registry,
        previous: Option<&ReferenceIntent>,
    ) -> Result<(), String> {
        self.intent.validate_plane_default_row(index, positions, registry, previous)
    }

    /// One profile signal row, delegating to the shared row check.
    pub(crate) fn validate_signal_row(
        &self,
        profile: usize,
        signal: usize,
        positions: &BTreeMap<uuid::Uuid, usize>,
        registry: &Registry,
        previous: Option<&ReferenceIntent>,
    ) -> Result<(), String> {
        self.intent.validate_signal_row(profile, signal, positions, registry, previous)
    }

    /// One saved review row per decoder step.
    pub(crate) fn review_count(&self) -> usize {
        self.reviewed_lineage.len()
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
                } else if !unchanged && self.intent.binding_target(binding).is_some_and(|prior| prior.net == target.net) && !reaffirm {
                    // Only the reference layer moved while the binding keeps its net UUID:
                    // the previously reviewed fingerprint still attests this net's branch, and
                    // an unreviewed layer move must not silently reaffirm a split binding.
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

/// The copper stackup positions shared by every reference-intent row check. Nonempty intent
/// requires a configured stackup; each row then resolves its layers through this map.
pub(crate) fn framing_positions(setup: Option<&BoardSetup>) -> Result<BTreeMap<uuid::Uuid, usize>, String> {
    let setup = setup.ok_or("reference intent requires a configured board stackup")?;
    Ok(setup.copper_stack().enumerate().map(|(index, copper)| (copper.layer, index)).collect())
}

/// Resolve one layer through the shared positions; reference intent only names copper layers.
fn row_position(positions: &BTreeMap<uuid::Uuid, usize>, layer: uuid::Uuid) -> Result<usize, String> {
    positions.get(&layer).copied().ok_or_else(|| format!("reference intent names an absent or non-copper layer {layer}"))
}

/// Read only canonical registry identity; never follow an ambiguity branch or successor.
/// Require exact registered identity, and current authority when authoring or reaffirming a binding.
fn validate_net(registry: &Registry, net: Uuid, allow_historical: bool) -> Result<(), String> {
    match net_state(registry, net) {
        Some(state) if allow_historical || matches!(state, State::Active {}) => Ok(()),
        Some(_) => Err(format!("net {net} needs review; select an active registered net for a new or changed binding")),
        None => Err(format!("net {net} is not registered on this board")),
    }
}

impl<'a> BoardView<'a> {
    /// Borrow authored intent for this board, without inferring connections or promoting a net.
    pub fn reference_intent(self) -> &'a ReferenceIntent {
        self.project().board.reference_intent.intent()
    }

    /// List authored zones on the target layer whose exact net UUID differs from the
    /// supplied default. This advisory does not inspect fill, geometry, or net authority.
    pub fn plane_default_zone_differences(self, target: ReferenceTarget) -> impl Iterator<Item = &'a super::zones::Zone> + 'a {
        self.zones().iter().filter(move |zone| zone.layers.contains(&target.layer) && zone.net != target.net)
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
