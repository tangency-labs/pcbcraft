//! Resolve a single dimension for one board object without editing the project.
use super::{CommandError, Project, Property, Rule, Scope, Uuid, Value, json};
use serde::Deserialize;
use std::{cmp::Reverse, collections::BTreeSet};

/// Which enable flag participates in the lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Interactive checks.
    Live,
    /// Full design checks.
    Full,
}

impl Scope {
    fn matches(&self, board: Uuid, net: Option<Uuid>, classes: &BTreeSet<Uuid>) -> bool {
        self.boards.as_ref().is_none_or(|ids| ids.contains(&board))
            && self.nets.as_ref().is_none_or(|ids| net.is_some_and(|id| ids.contains(&id)))
            && self.net_classes.as_ref().is_none_or(|ids| ids.iter().any(|id| classes.contains(id)))
    }
}

/// A derived lower bound is not a saved rule: it has no editable identity or priority.
pub struct Resolution<'a> {
    /// Winner among explicitly authored design rules.
    pub winner: Option<&'a Rule>,
    /// Effective lower bound after current sizing; unknown if requested sizing was inconclusive.
    pub value_nm: Option<i64>,
    /// Calculation inputs and provenance, or the reason sizing was inconclusive.
    pub derived: Option<Value>,
}

impl Project {
    /// Select the most specific enabled rule for one kind. Class membership comes from the
    /// current persistent net, never a caller-supplied class list. An object without a net
    /// matches only board and project scopes. Equal priorities at one level favor the lowest UUID.
    pub fn resolve_design_rule(&self, board: Uuid, net: Option<Uuid>, kind: Property, mode: Mode) -> Result<Option<&Rule>, CommandError> {
        Ok(self.resolve_design_rule_on_layer(board, net, kind, mode, None)?.winner)
    }

    /// Resolve the authored winner and any layer-specific minimum width together.
    pub fn resolve_design_rule_on_layer(
        &self,
        board: Uuid,
        net: Option<Uuid>,
        kind: Property,
        mode: Mode,
        layer: Option<Uuid>,
    ) -> Result<Resolution<'_>, CommandError> {
        let view = self.boards().find(|view| view.target.board == board).ok_or_else(|| CommandError::NotFound(format!("Unknown board {board}.")))?;
        if let Some(layer) = layer {
            if kind != Property::MinTrackWidthNm || net.is_none() {
                return Err(CommandError::InvalidParams("A copper layer requires a net and min_track_width_nm.".into()));
            }
            if view.setup().and_then(|setup| setup.copper(layer)).is_none() {
                return Err(CommandError::NotFound(format!("Unknown copper layer {layer} on board {board}.")));
            }
        }
        let mut sizing = None;
        let mut classes = BTreeSet::new();
        if let Some(id) = net {
            let record = self.net_registry.canonical_record(id).ok_or_else(|| CommandError::NotFound(format!("Unknown net {id}.")))?;
            if !matches!(record.state, crate::nets::State::Active {}) {
                return Err(CommandError::Unavailable("Design rule resolution needs an active net.".into()));
            }
            classes.extend(record.class_bindings.iter().map(|binding| binding.class));
            if kind == Property::MinTrackWidthNm {
                sizing = self.width_target(record, &classes, view.setup(), layer);
            }
        }
        let winner = self
            .design_rules()
            .iter()
            .map(AsRef::as_ref)
            .filter(|rule: &&Rule| {
                let enabled = match mode {
                    Mode::Live => rule.enabled.live,
                    Mode::Full => rule.enabled.full,
                };
                enabled && rule.kind == kind && rule.scope.matches(board, net, &classes)
            })
            .max_by_key(|rule| (rule.scope.level(), rule.priority, Reverse(rule.id)));
        let authored = winner.map(|rule| rule.value_nm);
        let value_nm = match &sizing {
            Some((width, _)) => width.map(|w| authored.map_or(w, |a| a.max(w))),
            None => authored,
        };
        Ok(Resolution { winner, value_nm, derived: sizing.map(|(_, report)| report) })
    }

    /// Select one coherent owner's inputs. Equal class targets agree; conflicting
    /// targets need an explicit net declaration, not an arbitrary class tie-break. The
    /// current-neck report uses the same selection, so every consumer shares one owner rule.
    pub(crate) fn width_target(
        &self,
        record: &crate::nets::Record,
        classes: &BTreeSet<Uuid>,
        setup: Option<&crate::board::setup::BoardSetup>,
        layer: Option<Uuid>,
    ) -> Option<(Option<i64>, Value)> {
        let (source, inputs) = if let Some(inputs) = record.authored_intent.width_inputs() {
            let source = json!({"net":record.id});
            if record.authored_intent.needs_width_review(self, record.id) {
                return Some((None, json!({"source":source,"status":"needs_review"})));
            }
            (source, inputs)
        } else {
            let targets: Vec<_> = classes.iter().filter_map(|id| Some((*id, self.net_classes().get(*id)?.authored_intent.width_inputs()?))).collect();
            let inputs = targets.first()?.1;
            let source = json!({"net_classes":targets.iter().map(|t| t.0).collect::<Vec<_>>()});
            if targets.iter().any(|t| t.1 != inputs) {
                return Some((None, json!({"source":source,"status":"conflicting_classes"})));
            }
            (source, inputs)
        };
        let (Some(current), Some(rise)) = inputs else {
            return Some((None, json!({"source":source,"status":"incomplete_intent","current_a":inputs.0,"rise_k":inputs.1})));
        };
        let Some(layer) = layer else {
            return Some((None, json!({"source":source,"status":"layer_required","current_a":current,"rise_k":rise})));
        };
        let (width, mut report) = crate::board::power::width_estimate(setup, layer, current, rise);
        report["source"] = source;
        Some((width, report))
    }
}

pub(crate) struct Query {
    pub(super) board: Uuid,
    pub(super) net: Option<Uuid>,
    pub(super) layer: Option<Uuid>,
    pub(super) kind: Property,
    pub(super) mode: Mode,
}

pub(crate) fn parse_query(value: &Value) -> Result<Query, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Raw {
        board: Uuid,
        #[serde(default, deserialize_with = "crate::persistence::present")]
        net: Option<Uuid>,
        #[serde(default, deserialize_with = "crate::persistence::present")]
        layer: Option<Uuid>,
        #[serde(deserialize_with = "super::rule_kind")]
        kind: Property,
        mode: String,
    }
    let Raw { board, net, layer, kind, mode } = super::object(value).map_err(|error| error.to_string())?;
    let mode = match mode.as_str() {
        "live" => Mode::Live,
        "full" => Mode::Full,
        _ => return Err("Expected live or full.".into()),
    };
    Ok(Query { board, net, layer, kind, mode })
}

pub(crate) fn query_schema() -> Value {
    let kinds: Vec<_> = Property::ALL.iter().map(|kind| kind.as_str()).collect();
    json!({"type":"object","additionalProperties":false,"required":["board","kind","mode"],"properties":{
        "board":{"type":"string","format":"uuid"},"net":{"type":"string","format":"uuid"},"layer":{"type":"string","format":"uuid"},
        "kind":{"type":"string","enum":kinds},"mode":{"type":"string","enum":["live","full"]}
    }})
}
