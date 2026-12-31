//! Discovery only. A kind identifies one authoritative record family, not a second
//! storage location or an assertion that a particular design meets a target.
use super::{CREATE, Property, RULE_KINDS};
use crate::{board::matching_groups, nets::intent};
use serde_json::{Value, json};

/// Stable vocabulary in property order followed by specialist and reserved kinds.
/// A null authoring command means there is no writer for that kind in this build.
/// Only [`RULE_KINDS`] are design-rule dimensions: plated drill and slot limits are board rules
/// and net-class overrides that `rules.create` refuses, so they are not listed as rule kinds.
pub fn catalogue() -> Value {
    let mut kinds: Vec<_> = RULE_KINDS.into_iter().map(dimension).collect();
    for (kind, unit) in [("working_voltage", "V"), ("maximum_continuous_current", "A"), ("allowed_temperature_rise", "K")] {
        kinds.push(json!({
            "kind":kind, "owner":"electrical_intent", "targets":["net","net_class"],
            "unit":unit, "authoring_command":intent::SET
        }));
    }
    for (kind, maximum) in [("tolerance", matching_groups::MAX_TOLERANCE_NM), ("max_pair_skew_nm", matching_groups::MAX_PAIR_SKEW_NM)] {
        kinds.push(json!({
            "kind":kind, "owner":"matching_group", "targets":["board_matching_group"],
            "unit":"nm", "minimum":1, "maximum":maximum, "authoring_command":matching_groups::CREATE
        }));
    }
    for (kind, owner, target, unit) in [
        ("allowed_layers", "routing_policy", "net", None),
        ("allowed_vias", "routing_policy", "net", None),
        ("reference_net", "routing_policy", "net", None),
        ("impedance_target", "electrical_intent", "net", Some("ohm")),
        ("impedance_tolerance", "electrical_intent", "net", Some("ohm")),
        ("max_length_nm", "electrical_intent", "net", Some("nm")),
        ("max_delay_ps", "electrical_intent", "net", Some("ps")),
        ("pair_gap_nm", "pair_class", "differential_pair", Some("nm")),
        ("pair_width_nm", "pair_class", "differential_pair", Some("nm")),
        ("max_uncoupled_length_nm", "pair_class", "differential_pair", Some("nm")),
        ("max_skew_nm", "pair_class", "differential_pair", Some("nm")),
    ] {
        kinds.push(json!({"kind":kind, "owner":owner, "targets":[target], "unit":unit, "authoring_command":null}));
    }
    json!({"format":"pcbcraft-rule-kinds/1", "evaluation":"not_evaluated", "kinds":kinds})
}

/// Describe one kind that scoped rules can author. The role is `preference`, `maximum` or
/// `minimum`, in that order of precedence, and only clearance can also target a class pair.
fn dimension(property: Property) -> Value {
    let (minimum, maximum) = property.range();
    let role = if property.is_preference() {
        "preference"
    } else if property.is_maximum() {
        "maximum"
    } else {
        "minimum"
    };
    let targets: &[&str] = if property == Property::ClearanceNm {
        &["project", "board", "net_class", "net", "class_pair"]
    } else {
        &["project", "board", "net_class", "net"]
    };
    json!({
        "kind":property, "owner":"design_rule", "targets":targets,
        "unit":"nm", "minimum":minimum, "maximum":maximum, "role":role, "authoring_command":CREATE
    })
}
