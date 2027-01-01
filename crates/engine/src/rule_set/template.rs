//! A template carries dimensions and selector relationships, but no project identities. Use a
//! separate wire type so new name or ID fields on a rule set cannot silently enter a template.

use super::{
    BoardRules, BoardView, Draft, Enabled, HoleSpacing, Keyed, MAX_BYTES, MAX_RULES, ParallelRun, Property, Rules, Scope, SolderMask, Thermal,
    Values, check_json_shape, keyed, keyed_list, net_classes, present_keyed, write_document,
};
use crate::{board::rules::ParallelLayers, persistence::present};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Independent of rule-set and saved-board versions. References here are zero-based slots.
pub const TEMPLATE_FORMAT: &str = "pcbcraft-rule-template/1";

/// A reusable board rule template. The order of classes and rules defines their local slots.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleTemplate {
    pub(super) format: String,
    #[serde(default, deserialize_with = "present_keyed", skip_serializing_if = "Option::is_none")]
    pub(super) board: Option<Board>,
    #[serde(deserialize_with = "keyed_list")]
    pub(super) net_classes: Vec<Class>,
    #[serde(deserialize_with = "keyed_list")]
    pub(super) scoped_rules: Vec<Scoped>,
}

/// Portable board limits and preferences inside a [`RuleTemplate`], using class slots for
/// parallel-run limits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Board {
    #[serde(deserialize_with = "crate::board::rules::saved_values")]
    pub(super) values: Values,
    #[serde(default, deserialize_with = "present_keyed", skip_serializing_if = "Option::is_none")]
    pub(super) hole_spacing: Option<HoleSpacing>,
    #[serde(default, deserialize_with = "present_keyed", skip_serializing_if = "Option::is_none")]
    pub(super) solder_mask: Option<SolderMask>,
    #[serde(default, deserialize_with = "keyed_list", skip_serializing_if = "Vec::is_empty")]
    pub(super) parallel_runs: Vec<Run>,
}

/// One board parallel-run limit referencing net classes by zero-based template slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Run {
    pub(super) classes: [Option<usize>; 2],
    #[serde(deserialize_with = "string_enum")]
    pub(super) layers: ParallelLayers,
    pub(super) gap_nm: i64,
    pub(super) length_nm: i64,
}

/// Templates use variant names, not Serde's alternate singleton objects. The shared enums
/// still define the valid names and retain their own decoding rules outside templates.
fn string_enum<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<T, D::Error> {
    let name = String::deserialize(deserializer)?;
    T::deserialize(serde::de::value::StringDeserializer::<D::Error>::new(name))
}

fn present_string_enum<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    string_enum(deserializer).map(Some)
}

/// Keep the sparse thermal fields keyed and non-null while narrowing just the connection syntax.
fn template_thermal<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Thermal, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Fields {
        #[serde(default, deserialize_with = "present_string_enum")]
        connection: Option<crate::board::zones::Connection>,
        #[serde(default, deserialize_with = "present")]
        thermal_gap_nm: Option<i64>,
        #[serde(default, deserialize_with = "present")]
        spoke_width_nm: Option<i64>,
    }
    let Fields { connection, thermal_gap_nm, spoke_width_nm } = keyed(deserializer)?;
    Ok(Thermal { connection, thermal_gap_nm, spoke_width_nm })
}

/// Reject non-canonical slot spellings (such as `"01"` or `"+1"`) and duplicate parsed slots.
fn unique_slot_clearances<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<usize, i64>, D::Error> {
    struct Visitor;
    impl<'de> serde::de::Visitor<'de> for Visitor {
        type Value = BTreeMap<usize, i64>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("distinct canonical zero-based class slots")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut result = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<String, i64>()? {
                let slot = key.parse::<usize>().map_err(|_| serde::de::Error::custom(format!("Invalid template class slot \"{key}\".")))?;
                if key != slot.to_string() {
                    return Err(serde::de::Error::custom(format!("Template class slot \"{key}\" must be a canonical zero-based integer.")));
                }
                if result.insert(slot, value).is_some() {
                    return Err(serde::de::Error::custom("Duplicate template class-to-class clearance."));
                }
            }
            Ok(result)
        }
    }
    deserializer.deserialize_map(Visitor)
}

/// One net-class entry in a [`RuleTemplate`], without display name or project UUID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Class {
    #[serde(deserialize_with = "net_classes::unique_rules")]
    pub(super) rules: Rules,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "unique_slot_clearances")]
    pub(super) clearance_to: BTreeMap<usize, i64>,
    #[serde(default, skip_serializing_if = "Thermal::is_empty", deserialize_with = "template_thermal")]
    pub(super) thermal: Thermal,
}

/// One scoped design rule in a [`RuleTemplate`], without display name or project UUID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Scoped {
    #[serde(deserialize_with = "crate::design_rules::rule_kind")]
    pub(super) kind: Property,
    #[serde(deserialize_with = "keyed")]
    pub(super) scope: Selectors,
    pub(super) value_nm: i64,
    pub(super) priority: u32,
    pub(super) enabled: Enabled,
}

/// Slot-based selectors inside a [`Scoped`] template rule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selectors {
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub(super) boards: Option<Vec<usize>>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub(super) net_classes: Option<Vec<usize>>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub(super) nets: Option<Vec<usize>>,
}

/// Boards and nets have no definition list. Give them slots on first use across the whole file.
fn selectors(ids: Option<Vec<Uuid>>, slots: &mut BTreeMap<Uuid, usize>) -> Option<Vec<usize>> {
    let mut result = Vec::new();
    for id in ids? {
        let next = slots.len();
        result.push(*slots.entry(id).or_insert(next));
    }
    result.sort_unstable();
    Some(result)
}

impl BoardView<'_> {
    /// Export the same engineering rules as [`Self::rule_set`], replacing references with slots.
    /// Slot zero in a board selector stands for this board, not for a wildcard.
    pub fn rule_template(self) -> Result<RuleTemplate, String> {
        let set = self.build_rule_set("Template")?;
        let classes = set.net_classes.unwrap_or_default();
        let slots: BTreeMap<_, _> = classes.iter().enumerate().map(|(slot, class)| (class.id, slot)).collect();
        let class_slot = |id| slots.get(&id).copied().ok_or_else(|| "Template references an unlisted net class.".to_owned());
        let board = if let Some(board) = set.board {
            let mut parallel_runs = Vec::new();
            for ParallelRun { classes: [a, b], layers, gap_nm, length_nm } in board.parallel_runs {
                let classes = [a.map(class_slot).transpose()?, b.map(class_slot).transpose()?];
                parallel_runs.push(Run { classes, layers, gap_nm, length_nm });
            }
            Some(Board { values: board.values, hole_spacing: board.hole_spacing, solder_mask: board.solder_mask, parallel_runs })
        } else {
            None
        };
        let mut net_classes = Vec::new();
        for class in classes {
            let mut clearance_to = BTreeMap::new();
            for (other, value) in class.clearance_to {
                clearance_to.insert(class_slot(other)?, value);
            }
            net_classes.push(Class { rules: class.rules, clearance_to, thermal: class.thermal });
        }
        let mut boards = BTreeMap::from([(set.source_board, 0)]);
        let mut nets = BTreeMap::new();
        let mut scoped_rules = Vec::new();
        for rule in set.scoped_rules.unwrap_or_default() {
            let Scope { boards: board_ids, net_classes, nets: net_ids } = rule.scope;
            let scope = Selectors {
                boards: selectors(board_ids, &mut boards),
                net_classes: net_classes.map(|ids| ids.into_iter().map(class_slot).collect::<Result<_, _>>()).transpose()?,
                nets: selectors(net_ids, &mut nets),
            };
            scoped_rules.push(Scoped { kind: rule.kind, scope, value_nm: rule.value_nm, priority: rule.priority, enabled: rule.enabled });
        }
        let template = RuleTemplate { format: TEMPLATE_FORMAT.into(), board, net_classes, scoped_rules };
        write_document(&template, std::io::sink(), "Rule template")?;
        Ok(template)
    }
}

/// Reuse the board validators with distinct, non-nil stand-ins. These never enter a document or
/// a project, and no allocation depends on the numeric value of a supplied slot.
fn stand_in(slot: usize) -> Uuid {
    Uuid::from_u128(slot as u128 + 1)
}

fn term(slots: &Option<Vec<usize>>) -> Option<Vec<Uuid>> {
    slots.as_ref().map(|slots| slots.iter().copied().map(stand_in).collect())
}

impl RuleTemplate {
    /// Read and validate a template, including reference integrity, without a destination project.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_BYTES {
            return Err("Rule template exceeds 1 MiB.".into());
        }
        check_json_shape(bytes)?;
        let Keyed(template) = serde_json::from_slice::<Keyed<Self>>(bytes).map_err(|error| error.to_string())?;
        template.validate_fields()?;
        write_document(&template, std::io::sink(), "Rule template")?;
        Ok(template)
    }

    /// Read and validate a template supplied as a JSON command parameter.
    pub(crate) fn from_value(value: &serde_json::Value) -> Result<Self, String> {
        Self::decode(&serde_json::to_vec(value).map_err(|error| error.to_string())?)
    }

    /// Checked, canonical pretty JSON with a trailing newline.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.validate_fields()?;
        write_document(self, Vec::new(), "Rule template")
    }

    fn validate_fields(&self) -> Result<(), String> {
        if self.format != TEMPLATE_FORMAT {
            return Err(format!("Expected {TEMPLATE_FORMAT}."));
        }
        if self.net_classes.len() > net_classes::MAX_CLASSES || self.scoped_rules.len() > MAX_RULES {
            return Err("Too many net classes or design rules in the template.".into());
        }
        let check_class = |slot: &usize| {
            if *slot < self.net_classes.len() { Ok(()) } else { Err(format!("Unknown template class slot {slot}.")) }
        };
        if let Some(board) = &self.board {
            let mut parallel_runs = Vec::new();
            for run in &board.parallel_runs {
                run.classes.iter().flatten().try_for_each(check_class)?;
                let classes = run.classes.map(|slot| slot.map(stand_in));
                parallel_runs.push(ParallelRun { classes, layers: run.layers, gap_nm: run.gap_nm, length_nm: run.length_nm });
            }
            BoardRules { values: board.values, hole_spacing: board.hole_spacing, solder_mask: board.solder_mask, parallel_runs }.validate()?;
        }
        for (slot, class) in self.net_classes.iter().enumerate() {
            net_classes::validate_rules(&class.rules)?;
            net_classes::validate_thermal(&class.thermal)?;
            class.clearance_to.keys().try_for_each(check_class)?;
            if class.clearance_to.contains_key(&slot) {
                return Err("A clearance must reference another class slot.".into());
            }
            let clearances = class.clearance_to.iter().map(|(&other, &nm)| (stand_in(other), nm)).collect();
            net_classes::validate_clearance_lengths(&clearances)?;
        }
        let mut boards = BTreeSet::from([0]);
        let mut nets = BTreeSet::new();
        for rule in &self.scoped_rules {
            let Selectors { boards: board_slots, net_classes, nets: net_slots } = &rule.scope;
            net_classes.iter().flatten().try_for_each(check_class)?;
            let scope = Scope { boards: term(board_slots), net_classes: term(net_classes), nets: term(net_slots) };
            let draft =
                Draft { name: "Template".into(), kind: rule.kind, scope, value_nm: rule.value_nm, priority: rule.priority, enabled: rule.enabled };
            draft.validate_fields()?;
            boards.extend(board_slots.iter().flatten().copied());
            nets.extend(net_slots.iter().flatten().copied());
        }
        for slots in [boards, nets] {
            if slots.last().is_some_and(|&last| last >= slots.len()) {
                return Err("Board and net slots must start at zero and have no gaps.".into());
            }
        }
        Ok(())
    }
}
