//! Resolve a single dimension for one board object without editing the project.
use super::{CommandError, Level, Project, Property, Rule, Scope, Uuid, Value, json};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Which enable flag participates in the lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Interactive checks.
    Live,
    /// Full design checks.
    Full,
}

impl Scope {
    /// Whether a unary lookup for an object on `board` selects this scope. Every present term must
    /// match, and an absent term matches everything: `nets` needs the object's `net`, and
    /// `net_classes` needs any one of its `classes`. A class-pair cell never matches, because it
    /// applies between two objects.
    fn matches(&self, board: Uuid, net: Option<Uuid>, classes: &BTreeSet<Uuid>) -> bool {
        self.class_pair.is_none()
            && self.boards.as_ref().is_none_or(|ids| ids.contains(&board))
            && self.nets.as_ref().is_none_or(|ids| net.is_some_and(|id| ids.contains(&id)))
            && self.net_classes.as_ref().is_none_or(|ids| ids.iter().any(|id| classes.contains(id)))
    }
}

/// A top-ranked input, without duplicating potentially large scope lists.
#[derive(Debug, Serialize)]
pub struct Contributor {
    pub id: Uuid,
    pub revision: u32,
    pub kind: Property,
    pub value_nm: i64,
}

/// Incompatible dimensions or equally ranked preferences that disagree.
#[derive(Debug, Serialize)]
pub struct Conflict {
    pub properties: Vec<Property>,
    pub message: &'static str,
}

/// One requested dimension and the sources of its value or conflicts.
#[derive(Debug, Default, Serialize)]
pub struct Resolution<'a> {
    pub level: Option<Level>,
    /// Representative of the tightest bound or agreed preference; absent if unresolved.
    pub winner: Option<&'a Rule>,
    /// Shared source of the winning dimension, if it was not authored inline.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule_set: Option<&'a super::RuleSet>,
    pub contributors: Vec<Contributor>,
    pub conflicts: Vec<Conflict>,
    /// Effective value after current sizing; unknown if requested sizing was inconclusive.
    #[serde(skip)]
    pub value_nm: Option<i64>,
    /// Calculation inputs and provenance, or the reason sizing was inconclusive.
    #[serde(skip)]
    pub derived: Option<Value>,
}

#[derive(Clone, Copy)]
struct Input<'a> {
    rule: &'a Rule,
    value_nm: i64,
    source: Option<&'a super::RuleSet>,
}

/// Keep the tightest bound, or require agreement for preferences. Rules arrive in UUID
/// order, so the first equivalent representative is stable without ranking values by ID.
fn combine<'a>(rules: &[Input<'a>]) -> Option<Input<'a>> {
    let mut best = *rules.first()?;
    for &input in &rules[1..] {
        if input.value_nm == best.value_nm {
            continue;
        }
        if input.rule.kind.is_preference() {
            return None;
        }
        let tighter = if input.rule.kind.is_maximum() { input.value_nm < best.value_nm } else { input.value_nm > best.value_nm };
        if tighter {
            best = input;
        }
    }
    Some(best)
}

impl Project {
    /// Resolve enabled rules for one object using its current class bindings. Without a net
    /// only board and project scopes match. Rank each kind by level then priority before
    /// combining ties and checking related dimensions. A kind outside [`super::RULE_KINDS`]
    /// returns `InvalidParams`; a supported kind with no matching rule gives an empty result.
    pub fn resolve_design_rule(&self, board: Uuid, net: Option<Uuid>, kind: Property, mode: Mode) -> Result<Resolution<'_>, CommandError> {
        self.resolve_design_rule_on_layer(board, net, kind, mode, None)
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
        super::validate_kind(kind).map_err(CommandError::InvalidParams)?;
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
        let mut groups: BTreeMap<Property, Vec<Input<'_>>> = BTreeMap::new();
        let rank = |rule: &Rule| (rule.scope.level(), rule.priority);
        for rule in self.design_rules() {
            let enabled = match mode {
                Mode::Live => rule.enabled.live,
                Mode::Full => rule.enabled.full,
            };
            if !enabled || !rule.scope.matches(board, net, &classes) {
                continue;
            }
            let group = groups.entry(rule.kind).or_default();
            if let Some(first) = group.first() {
                match rank(rule).cmp(&rank(first.rule)) {
                    std::cmp::Ordering::Less => continue,
                    std::cmp::Ordering::Greater => group.clear(),
                    std::cmp::Ordering::Equal => {}
                }
            }
            let (value_nm, source) = self.design_rules.dimension(rule)?;
            group.push(Input { rule, value_nm, source: source.map(AsRef::as_ref) });
        }
        let mut result = resolve_groups(&groups, kind, sizing.as_ref().and_then(|(width, _)| *width));
        let authored = result.value_nm;
        result.value_nm = match &sizing {
            Some((width, _)) => width.map(|w| authored.map_or(w, |a| a.max(w))),
            None => authored,
        };
        result.derived = sizing.map(|(_, report)| report);
        Ok(result)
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

/// Check the same dimensional relationships as net classes, but only report conflicts
/// involving the requested property. A bad preference cannot invalidate a hard limit.
fn resolve_groups<'a>(groups: &BTreeMap<Property, Vec<Input<'a>>>, kind: Property, floor: Option<i64>) -> Resolution<'a> {
    let requested = groups.get(&kind).map_or(&[][..], Vec::as_slice);
    if requested.is_empty() && floor.is_none() {
        return Resolution::default();
    }
    let mut winner = combine(requested);
    let mut conflicts = Vec::new();
    let mut sources = BTreeSet::from([kind]);
    if winner.is_none() && !requested.is_empty() {
        conflicts.push(Conflict { properties: vec![kind], message: "Equally ranked preferences disagree." });
    } else {
        let mut values: BTreeMap<_, _> =
            groups.iter().filter_map(|(&property, rules)| combine(rules).map(|input| (property, input.value_nm))).collect();
        if let Some(width) = floor {
            values.entry(Property::MinTrackWidthNm).and_modify(|min| *min = (*min).max(width)).or_insert(width);
        }
        for (properties, message) in crate::net_classes::relationships(&values) {
            if properties.contains(&kind) {
                if kind.is_preference() || !properties.iter().any(|property| property.is_preference()) {
                    winner = None;
                }
                sources.extend(properties.iter().copied());
                conflicts.push(Conflict { properties, message });
            }
        }
    }
    let contributors = sources
        .iter()
        .filter_map(|property| groups.get(property))
        .flatten()
        .map(|input| Contributor { id: input.rule.id, revision: input.rule.revision, kind: input.rule.kind, value_nm: input.value_nm })
        .collect();
    Resolution {
        level: requested.first().map(|input| input.rule.scope.level()),
        winner: winner.map(|input| input.rule),
        rule_set: winner.and_then(|input| input.source),
        contributors,
        conflicts,
        value_nm: winner.map(|input| input.value_nm),
        derived: None,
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
    // Inspection accepts the same rule vocabulary as authoring, not every net-class property.
    let kind = super::draft_schema()["properties"]["kind"].take();
    json!({"type":"object","additionalProperties":false,"required":["board","kind","mode"],"properties":{
        "board":{"type":"string","format":"uuid"},"net":{"type":"string","format":"uuid"},"layer":{"type":"string","format":"uuid"},
        "kind":kind,"mode":{"type":"string","enum":["live","full"]}
    }})
}
