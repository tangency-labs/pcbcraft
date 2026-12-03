//! Authored layer/net selections on one physical board, independent of stack construction and fill.

#[cfg(test)]
mod tests;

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
    #[serde(default, deserialize_with = "setup::present", skip_serializing_if = "Option::is_none")]
    pub above: Option<ReferenceTarget>,
    #[serde(default, deserialize_with = "setup::present", skip_serializing_if = "Option::is_none")]
    pub below: Option<ReferenceTarget>,
}

/// Reusable reference choices with an independent board-local identity. Neither the label
/// nor this record's existence assigns it to a signal or an electrical policy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceProfile {
    pub id: Uuid,
    pub name: String,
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
    #[serde(default)]
    plane_defaults: Vec<PlaneDefault>,
    #[serde(default)]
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
                for (target, retained, above) in [(row.above, old.and_then(|old| old.above), true), (row.below, old.and_then(|old| old.below), false)]
                {
                    let Some(target) = target else { continue };
                    let side = if above { "above" } else { "below" };
                    let reference = position(target.layer).map_err(|e| format!("{} ({side}): {e}", context()))?;
                    if reference == signal || (reference < signal) != above {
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

/// Require exact canonical identity, never follow a renamed label, ambiguity branch, or successor.
fn validate_net(registry: &Registry, net: Uuid, allow_historical: bool) -> Result<(), String> {
    let record = registry.records.binary_search_by_key(&net, |record| record.id).ok().map(|i| &registry.records[i]);
    match record {
        Some(record) if allow_historical || matches!(record.state, State::Active {}) => Ok(()),
        Some(_) => Err(format!("net {net} needs review; select an active registered net for a new or changed binding")),
        None => Err(format!("net {net} is not registered on this board")),
    }
}

impl<'a> BoardView<'a> {
    /// Borrow authored intent for this board, without inferring connections or promoting a net.
    pub fn reference_intent(self) -> &'a ReferenceIntent {
        &self.project().board.reference_intent
    }
}
