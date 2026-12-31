//! Project-owned design rules: a typed kind, a structured scope, one value, an explicit priority and
//! separate enabling for live and full checks. Each rule keeps a stable UUID across edits. Rules
//! live beside the net-class catalog, so class rules can be authored before a board exists.
//!
//! Unary resolution ranks enabled matches by scope, priority and finally stable identity.
//! Applying the result to routing and checks is separate from inspecting the winner.
use crate::{CommandError, Project, Session, net_classes::Property};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

mod sets;
pub(crate) use sets::Catalog;
use sets::Definition;
pub use sets::{Cell, RuleSet};

/// Versioned vocabulary of the saved `design_rules` record.
pub const FORMAT: &str = "pcbcraft-design-rules/1";
/// The record vocabulary that adds the persistent-net `nets` scope term. It is written only when
/// a rule uses that term, so projects without net-scoped rules stay readable by builds that read `/1`.
pub const NET_FORMAT: &str = "pcbcraft-design-rules/2";
/// The record vocabulary that adds named rule sets, set references and symmetric class-pair
/// cells, and stores a `sets` array. It may also hold `nets` terms. It is written only when the
/// catalog holds a set or a cell, so other projects stay readable by builds that read `/1` or `/2`.
pub const SET_FORMAT: &str = "pcbcraft-design-rules/3";
/// Bound the saved list and the work of every later resolver independently of design size.
pub const MAX_RULES: usize = 1024;
/// Create a rule with a fresh stable identity.
pub const CREATE: &str = "rules.create";
/// Replace a rule's authored fields, keeping its identity.
pub const UPDATE: &str = "rules.update";
/// Remove one rule by identity.
pub const REMOVE: &str = "rules.remove";
/// Read the project's rules without changing history.
pub const INSPECT: &str = "rules.inspect";
/// Discover rule kinds and their authoritative records without evaluating a design.
pub const KINDS: &str = "rules.kinds";

mod kinds;
pub use kinds::catalogue;

/// The kinds a rule may set: the net-class properties of the `pcbcraft-design-rules/1` vocabulary,
/// in [`Property::ALL`] order. Plated drill and slot limits stay board and net-class rules until
/// a later rule format adds them, so builds that know only this format never meet them.
pub const RULE_KINDS: [Property; 11] = [
    Property::ClearanceNm,
    Property::MinTrackWidthNm,
    Property::EdgeClearanceNm,
    Property::MinAnnularRingNm,
    Property::MinViaDiameterNm,
    Property::MaxViaDiameterNm,
    Property::MinViaDrillNm,
    Property::MaxViaDrillNm,
    Property::PreferredTrackWidthNm,
    Property::PreferredViaDiameterNm,
    Property::PreferredViaDrillNm,
];

/// Decode a record only from a JSON object; derived Serde struct decoders also accept positional arrays.
pub(crate) fn object<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<T, D::Error> {
    struct MapOnly<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for MapOnly<T> {
        type Value = T;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("an object")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
            T::deserialize(serde::de::value::MapAccessDeserializer::new(map))
        }
    }
    deserializer.deserialize_map(MapOnly(std::marker::PhantomData))
}

/// Whether a rule takes part in checking while editing and in a full design check.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Enabled {
    /// Checked while editing.
    pub live: bool,
    /// Checked by a full design check.
    pub full: bool,
}

impl<'de> Deserialize<'de> for Enabled {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            live: bool,
            full: bool,
        }
        let Raw { live, full } = object(deserializer)?;
        Ok(Self { live, full })
    }
}

/// The most ids one scope term may list.
pub const MAX_SCOPE_IDS: usize = 256;

/// The objects a rule applies to: the AND of its present terms; each term is an OR of its ids. An
/// empty scope is the whole project. Later terms (layers, part groups, regions) are added
/// as further optional fields.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Scope {
    /// Objects on any of these boards, as ascending board UUIDs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub boards: Option<Vec<Uuid>>,
    /// Objects whose net belongs to any of these net classes, as ascending class UUIDs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_classes: Option<Vec<Uuid>>,
    /// Objects on any of these persistent project nets, as ascending UUIDs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nets: Option<Vec<Uuid>>,
    /// Symmetric clearance cell, optionally restricted to boards, never a unary match.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class_pair: Option<[Uuid; 2]>,
}

impl<'de> Deserialize<'de> for Scope {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            #[serde(default, deserialize_with = "crate::persistence::present")]
            boards: Option<Vec<Uuid>>,
            #[serde(default, deserialize_with = "crate::persistence::present")]
            net_classes: Option<Vec<Uuid>>,
            #[serde(default, deserialize_with = "crate::persistence::present")]
            nets: Option<Vec<Uuid>>,
            #[serde(default, deserialize_with = "crate::persistence::present")]
            class_pair: Option<[Uuid; 2]>,
        }
        let Raw { boards, net_classes, nets, class_pair } = object(deserializer)?;
        Ok(Self { boards, net_classes, nets, class_pair })
    }
}

/// How narrowly a scope selects objects, from least to most specific.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Every object in the project.
    Project,
    /// Objects on the selected boards.
    Board,
    /// Objects selected through a class set.
    Class,
    /// Objects selected by persistent net identity.
    Net,
}

impl Scope {
    /// The specificity level of this scope; a resolver compares levels before priorities.
    pub fn level(&self) -> Level {
        if self.nets.is_some() {
            Level::Net
        } else if self.net_classes.is_some() {
            Level::Class
        } else if self.boards.is_some() {
            Level::Board
        } else {
            Level::Project
        }
    }

    /// Whether this scope names the class, so the class cannot be removed silently.
    pub fn names_class(&self, class: Uuid) -> bool {
        self.net_classes.as_ref().is_some_and(|classes| classes.contains(&class)) || self.class_pair.is_some_and(|pair| pair.contains(&class))
    }

    /// Put set terms in canonical order; repeated ids are left for validation to refuse.
    pub(crate) fn normalize(&mut self) {
        if let Some(pair) = &mut self.class_pair {
            pair.sort();
        }
        for ids in [&mut self.boards, &mut self.net_classes, &mut self.nets].into_iter().flatten() {
            ids.sort();
        }
    }

    /// A present term is nonempty, bounded and ascending without repeats.
    fn validate_shape(&self) -> Result<(), String> {
        if let Some(pair) = self.class_pair
            && (self.net_classes.is_some() || self.nets.is_some() || pair[0].is_nil() || pair[0] >= pair[1])
        {
            return Err("A class pair needs two distinct ascending class IDs and only permits a board selector.".into());
        }
        if let Some(boards) = &self.boards {
            check_ids("board", boards)?;
        }
        if let Some(classes) = &self.net_classes {
            check_ids("net-class", classes)?;
        }
        if let Some(nets) = &self.nets {
            check_ids("net", nets)?;
        }
        Ok(())
    }

    /// A present term is nonempty, bounded, ascending without repeats and names existing objects.
    fn validate(&self, project: &Project) -> Result<(), String> {
        self.validate_shape()?;
        if let Some(nets) = &self.nets
            && let Some(missing) = nets.iter().find(|net| project.net_registry.canonical_record(**net).is_none())
        {
            return Err(format!("Rule scope names an unknown net {missing}."));
        }
        if let Some(boards) = &self.boards
            && let Some(missing) = boards.iter().find(|board| !project.boards().any(|view| view.target.board == **board))
        {
            return Err(format!("Rule scope names an unknown board {missing}."));
        }
        if let Some(missing) =
            self.net_classes.iter().flatten().chain(self.class_pair.iter().flatten()).find(|class| project.net_classes().get(**class).is_none())
        {
            return Err(format!("Rule scope names an unknown net class {missing}."));
        }
        Ok(())
    }
}

/// A scope term lists 1 to [`MAX_SCOPE_IDS`] ids, each once, in ascending order.
fn check_ids(noun: &str, ids: &[Uuid]) -> Result<(), String> {
    if ids.is_empty() || ids.len() > MAX_SCOPE_IDS {
        return Err(format!("A {noun} scope needs 1 to {MAX_SCOPE_IDS} ids; omit it to match every {noun}."));
    }
    if ids.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(format!("A {noun} scope must list each id once, in ascending order."));
    }
    Ok(())
}

/// The authored fields of a rule, as given to create and update.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Draft {
    /// Display name; identity is the rule UUID, so names need not be unique.
    pub name: String,
    /// The dimension this rule sets, from the shared integer-nanometre vocabulary.
    pub kind: Property,
    /// The objects this rule applies to.
    pub scope: Scope,
    /// Inline value, mutually exclusive with a set reference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value_nm: Option<i64>,
    /// Stable identity of the set supplying this kind.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule_set: Option<Uuid>,
    /// Larger wins among rules of equal specificity; it never beats a more specific scope.
    pub priority: u32,
    /// Live and full-check enabling, set independently.
    pub enabled: Enabled,
}

/// Read a kind by its name. The wire format is a string, not Serde's alternate externally tagged
/// unit-variant object.
pub(crate) fn rule_kind<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Property, D::Error> {
    let name = String::deserialize(deserializer)?;
    RULE_KINDS.into_iter().find(|kind| kind.as_str() == name).ok_or_else(|| serde::de::Error::custom("unknown design rule kind"))
}

impl<'de> Deserialize<'de> for Draft {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            name: String,
            #[serde(deserialize_with = "rule_kind")]
            kind: Property,
            scope: Scope,
            #[serde(default, deserialize_with = "crate::persistence::present")]
            value_nm: Option<i64>,
            #[serde(default, deserialize_with = "crate::persistence::present")]
            rule_set: Option<Uuid>,
            priority: u32,
            enabled: Enabled,
        }
        let Raw { name, kind, scope, value_nm, rule_set, priority, enabled } = object(deserializer)?;
        Ok(Self { name, kind, scope, value_nm, rule_set, priority, enabled })
    }
}

/// Ensure `kind` is one of the supported dimensional [`RULE_KINDS`].
fn validate_kind(kind: Property) -> Result<(), String> {
    if !RULE_KINDS.contains(&kind) {
        return Err(format!("{} is not a design rule kind.", kind.as_str()));
    }
    Ok(())
}

/// Validate that `kind` is a supported design-rule property and `value_nm` lies within its
/// allowed integer-nanometre range.
pub(crate) fn validate_value(kind: Property, value_nm: i64) -> Result<(), String> {
    validate_kind(kind)?;
    let (min, max) = kind.range();
    if !(min..=max).contains(&value_nm) {
        return Err(format!("{} rule value must be integer nanometres from {min} to {max}.", kind.as_str()));
    }
    Ok(())
}

impl Draft {
    /// Validate fields that do not depend on the open project's board and class catalogs.
    pub(crate) fn validate_fields(&self) -> Result<(), String> {
        crate::named_catalog::validate_name("design rule", &self.name)?;
        match (self.value_nm, self.rule_set) {
            (Some(value), None) => validate_value(self.kind, value)?,
            (None, Some(id)) if !id.is_nil() => validate_kind(self.kind)?,
            _ => return Err("Provide either a non-nil rule set ID or one inline value.".into()),
        }
        if self.scope.class_pair.is_some() && (self.kind != Property::ClearanceNm || !self.enabled.live || !self.enabled.full) {
            return Err("Class pairs require clearance enabled for both modes.".into());
        }
        self.scope.validate_shape()
    }
}

/// One saved rule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Rule {
    /// Stable identity, kept across every edit.
    pub id: Uuid,
    /// 1 on creation, increased by each update that changes a field.
    pub revision: u32,
    /// Display name.
    pub name: String,
    /// The dimension this rule sets.
    pub kind: Property,
    /// The objects this rule applies to.
    pub scope: Scope,
    /// The inline value in integer nanometres, absent for a set reference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value_nm: Option<i64>,
    /// Named source for this dimension, absent for an inline value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule_set: Option<Uuid>,
    /// Larger wins among rules of equal specificity.
    pub priority: u32,
    /// Live and full-check enabling.
    pub enabled: Enabled,
}

impl<'de> Deserialize<'de> for Rule {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            id: Uuid,
            revision: u32,
            name: String,
            #[serde(deserialize_with = "rule_kind")]
            kind: Property,
            scope: Scope,
            #[serde(default, deserialize_with = "crate::persistence::present")]
            value_nm: Option<i64>,
            #[serde(default, deserialize_with = "crate::persistence::present")]
            rule_set: Option<Uuid>,
            priority: u32,
            enabled: Enabled,
        }
        let Raw { id, revision, name, kind, scope, value_nm, rule_set, priority, enabled } = object(deserializer)?;
        Ok(Self { id, revision, name, kind, scope, value_nm, rule_set, priority, enabled })
    }
}

impl Rule {
    /// Build a rule from its identity, revision and authored fields.
    pub(crate) fn from_draft(id: Uuid, revision: u32, draft: Draft) -> Self {
        Self {
            id,
            revision,
            name: draft.name,
            kind: draft.kind,
            scope: draft.scope,
            value_nm: draft.value_nm,
            rule_set: draft.rule_set,
            priority: draft.priority,
            enabled: draft.enabled,
        }
    }

    /// The authored fields, for comparison with a requested replacement.
    pub(crate) fn draft(&self) -> Draft {
        Draft {
            name: self.name.clone(),
            kind: self.kind,
            scope: self.scope.clone(),
            value_nm: self.value_nm,
            rule_set: self.rule_set,
            priority: self.priority,
            enabled: self.enabled,
        }
    }

    /// Refuse a nil identity, an unusable name, an out-of-range value or an invalid scope.
    fn validate(&self, project: &Project) -> Result<(), String> {
        if self.id.is_nil() || self.revision == 0 {
            return Err("A design rule needs a non-nil identity and a positive revision.".into());
        }
        self.draft().validate_fields()?;
        self.scope.validate(project)
    }
}

/// The saved `design_rules` record of a project. A project omits it only when it has neither
/// rules nor named sets; a record that holds sets may have no rules.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Record {
    /// The oldest supported vocabulary that expresses the catalog: [`FORMAT`], [`NET_FORMAT`] or [`SET_FORMAT`].
    pub format: String,
    /// Rules in ascending identity order.
    pub rules: Vec<Arc<Rule>>,
    /// Named sets in ascending identity order; present exactly in [`SET_FORMAT`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sets: Option<Vec<Arc<RuleSet>>>,
}

impl<'de> Deserialize<'de> for Record {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            format: String,
            rules: Vec<Arc<Rule>>,
            #[serde(default, deserialize_with = "crate::persistence::present")]
            sets: Option<Vec<Arc<RuleSet>>>,
        }
        let Raw { format, rules, sets } = object(deserializer)?;
        Ok(Self { format, rules, sets })
    }
}

impl Record {
    /// The oldest vocabulary that expresses this record's rules and sets, or `None` when empty.
    pub(crate) fn content_format(&self) -> Option<&'static str> {
        let has_sets = self.sets.as_ref().is_some_and(|sets| !sets.is_empty());
        if self.rules.is_empty() && !has_sets {
            None
        } else if has_sets {
            Some(SET_FORMAT)
        } else {
            Some(content_format(&self.rules))
        }
    }
}

/// Validate a complete rule list against the project's catalogs before it is saved or published.
pub(crate) fn validate(project: &Project, catalog: &Catalog) -> Result<(), String> {
    let rules = &catalog.rules;
    if rules.len() + catalog.sets.len() > MAX_RULES {
        return Err(format!("A project holds at most {MAX_RULES} design rules."));
    }
    if rules.windows(2).any(|pair| pair[0].id >= pair[1].id) {
        return Err("Design rules must have unique identities in ascending order.".into());
    }
    catalog.validate_sets()?;
    rules.iter().try_for_each(|rule| rule.validate(project))
}

/// The oldest vocabulary for these rules alone. Set references and class-pair cells need
/// [`SET_FORMAT`], even with a `nets` term that would otherwise need only [`NET_FORMAT`].
/// Unreferenced sets are not visible here and also require [`SET_FORMAT`] when saving a catalog.
pub fn content_format(rules: &[Arc<Rule>]) -> &'static str {
    if rules.iter().any(|rule| rule.rule_set.is_some() || rule.scope.class_pair.is_some()) {
        return SET_FORMAT;
    }
    if rules.iter().any(|rule| rule.scope.nets.is_some()) { NET_FORMAT } else { FORMAT }
}

/// Decode a saved record; the caller validates it once the project's catalogs are loaded.
/// The stored vocabulary must match its content, as for the net-class catalog, and only
/// [`SET_FORMAT`] stores the `sets` array.
pub(crate) fn decode(record: Record) -> Result<Catalog, String> {
    let has_sets = record.sets.is_some();
    let catalog = Catalog { rules: record.rules, sets: record.sets.unwrap_or_default() };
    if ![FORMAT, NET_FORMAT, SET_FORMAT].contains(&record.format.as_str()) || catalog.is_empty() || has_sets != (record.format == SET_FORMAT) {
        return Err("Unsupported design-rule format, or an empty rule list.".into());
    }
    let required = catalog.format();
    if record.format != required {
        return Err(match required {
            SET_FORMAT => format!("Named rule sets and class-pair cells require {SET_FORMAT}."),
            NET_FORMAT if record.format == FORMAT => format!("A nets rule scope requires {NET_FORMAT}."),
            _ if record.format == SET_FORMAT => format!("Unsupported design-rule format: {SET_FORMAT} requires a named rule set or class-pair cell."),
            _ => format!("Unsupported design-rule format: {NET_FORMAT} requires a nets rule scope."),
        });
    }
    Ok(catalog)
}

/// Encode a nonempty list as one JSON value, one rule per line, for diffable saves.
pub(crate) fn encode(catalog: &Catalog) -> Result<String, String> {
    let rules = &catalog.rules;
    let format = catalog.format();
    let mut text = format!("{{\"format\":\"{format}\",\"rules\":[\n");
    for (index, rule) in rules.iter().enumerate() {
        text.push_str("    ");
        text.push_str(&serde_json::to_string(rule).map_err(|error| error.to_string())?);
        text.push_str(if index + 1 == rules.len() { "\n" } else { ",\n" });
    }
    text.push_str("  ]");
    if format == SET_FORMAT {
        text.push_str(",\"sets\":");
        text.push_str(&serde_json::to_string(&catalog.sets).map_err(|error| error.to_string())?);
    }
    text.push('}');
    Ok(text)
}

/// The ids of the project's rules whose scope names the class, in ascending order.
pub fn referencing(project: &Project, class: Uuid) -> Vec<Uuid> {
    project.design_rules().iter().filter(|rule| rule.scope.names_class(class)).map(|rule| rule.id).collect()
}

/// A scope term lists 1 to [`MAX_SCOPE_IDS`] unique UUIDs.
fn scope_set_schema() -> Value {
    json!({"type":"array","minItems":1,"maxItems":MAX_SCOPE_IDS,"uniqueItems":true,"items":{"type":"string","format":"uuid"}})
}

/// Shared property, dimension and conditional per-property bounds for rule commands.
pub(crate) fn dimension_schema(field: &str) -> (Value, Value, Vec<Value>) {
    let kinds: Vec<_> = RULE_KINDS.iter().map(|property| property.as_str()).collect();
    let min_value = RULE_KINDS.iter().map(|property| property.range().0).min().unwrap_or(0);
    let max_value = RULE_KINDS.iter().map(|property| property.range().1).max().unwrap_or(0);
    let kind_ranges: Vec<_> = RULE_KINDS
        .iter()
        .map(|property| {
            let (min, max) = property.range();
            json!({
                "if":{"required":[field],"properties":{(field):{"const":property.as_str()}}},
                "then":{"properties":{"value_nm":{"minimum":min,"maximum":max}}}
            })
        })
        .collect();
    (json!({"type":"string","enum":kinds}), json!({"type":"integer","minimum":min_value,"maximum":max_value}), kind_ranges)
}

/// The command-catalog schema of a definition, with the same bounds as native validation.
///
/// `oneOf` separates a named set, an inline rule and a rule that borrows from a set. It lists only
/// required names, and the added conditions apply only to definitions that name `values` or
/// `class_pair`, so every rule that was valid before named sets still matches exactly one form.
pub(crate) fn draft_schema() -> Value {
    let (kind, dimension, mut conditions) = dimension_schema("kind");
    conditions.push(json!({
        "if":{"required":["values"]},
        "then":{"properties":{"kind":false,"scope":false,"value_nm":false,"rule_set":false,"priority":false,"enabled":false}}
    }));
    conditions.push(json!({
        "if":{"required":["scope"],"properties":{"scope":{"required":["class_pair"]}}},
        "then":{"properties":{
            "kind":{"const":Property::ClearanceNm.as_str()},
            "enabled":{"const":{"live":true,"full":true}}
        }}
    }));
    let mut values = crate::net_classes::rules_schema();
    if let Some(fields) = values["properties"].as_object_mut() {
        fields.retain(|name, _| RULE_KINDS.iter().any(|kind| kind.as_str() == name));
    }
    values["minProperties"] = json!(1);
    json!({
        "type":"object",
        "properties":{
            "values":values,
            "rule_set":crate::non_nil_uuid_schema(),
            "name":{"type":"string","minLength":1,"maxLength":200},
            "kind":kind,
            "scope":{"type":"object","properties":{
                "boards":scope_set_schema(),"net_classes":scope_set_schema(),"nets":scope_set_schema(),
                "class_pair":{"type":"array","items":crate::non_nil_uuid_schema(),"uniqueItems":true,"minItems":2,"maxItems":2}
            },"additionalProperties":false,"if":{"required":["class_pair"]},"then":{"not":{"anyOf":[{"required":["nets"]},{"required":["net_classes"]}]}}},
            "value_nm":dimension,
            "priority":{"type":"integer","minimum":0,"maximum":u32::MAX},
            "enabled":{"type":"object","properties":{"live":{"type":"boolean"},"full":{"type":"boolean"}},"required":["live","full"],"additionalProperties":false}
        },
        "required":["name"],
        "oneOf":[
            {"required":["values"]},
            {"required":["kind","scope","priority","enabled","value_nm"]},
            {"required":["kind","scope","priority","enabled","rule_set"]}
        ],
        "additionalProperties":false,
        "allOf":conditions
    })
}

/// Parse and validate a draft parameter without catalog checks, which need the open project.
pub(crate) fn parse_draft(value: &Value) -> Result<Definition, String> {
    if value.get("values").is_some() {
        return sets::parse_set(value);
    }
    let mut draft: Draft = serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
    draft.scope.normalize();
    draft.validate_fields()?;
    Ok(Definition::Rule(draft))
}

mod resolve;
pub use resolve::{Conflict, Contributor, Mode, Resolution};
pub(crate) use resolve::{parse_query, query_schema};

impl Project {
    /// The project's rules in ascending identity order.
    pub fn design_rules(&self) -> &[Arc<Rule>] {
        &self.design_rules.rules
    }
}

impl Session {
    /// Create, update or remove one rule as one revision-checked undo step. An update that
    /// changes nothing publishes nothing; refused requests leave the project unchanged.
    pub(crate) fn edit_design_rule(&mut self, command: &str, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        // Only pointers are copied; an edit allocates just the rule it adds or replaces.
        let mut catalog = (*project.design_rules).clone();
        let rule_id = || -> Result<Uuid, CommandError> {
            serde_json::from_value(params["rule"].clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))
        };
        let draft = || parse_draft(&params["definition"]).map_err(CommandError::InvalidParams);
        match command {
            CREATE => {
                if catalog.rules.len() + catalog.sets.len() >= MAX_RULES {
                    return Err(CommandError::CapExceeded(format!("A project holds at most {MAX_RULES} design rules.")));
                }
                catalog.insert(crate::fresh_id()?, 1, draft()?);
            }
            UPDATE => {
                let id = rule_id()?;
                let draft = draft()?;
                if !catalog.update(id, draft)? {
                    return Ok(());
                }
            }
            REMOVE => {
                let id = rule_id()?;
                let before = catalog.rules.len() + catalog.sets.len();
                catalog.rules.retain(|rule| rule.id != id);
                catalog.sets.retain(|set| set.id != id);
                if catalog.rules.len() + catalog.sets.len() == before {
                    return Err(CommandError::NotFound("Unknown design rule.".into()));
                }
            }
            _ => return Err(CommandError::Unknown(command.to_owned())),
        }
        catalog.rules.sort_by_key(|rule| rule.id);
        catalog.sets.sort_by_key(|set| set.id);
        let mut candidate = project.clone();
        // Saved rules need adopted storage, so the edit adopts it as class and lock edits do.
        if !catalog.is_empty() {
            candidate.prepare_storage_metadata().map_err(CommandError::InvalidParams)?;
        }
        validate(&candidate, &catalog).map_err(CommandError::InvalidParams)?;
        candidate.design_rules = Arc::new(catalog);
        let prepared = self.prepare_change(candidate)?;
        if command != REMOVE {
            crate::persistence::check_documents_size(prepared.snapshot.clone()).map_err(CommandError::InvalidParams)?;
        }
        self.publish(prepared);
        Ok(())
    }

    /// Read the project's rules without changing history.
    ///
    /// Without `resolve`, return `{revision, rules, sets}` with each list in ascending id order.
    /// With `resolve` (`board`, `kind`, `mode`, optional `net` and `layer`), return
    /// `{revision, winner, level, contributors, conflicts}` from [`Project::resolve_design_rule_on_layer`].
    /// Net minimum-width queries also include `value_nm` (null if unresolved) and `derived`
    /// (sizing inputs and status, or null without sizing targets).
    /// No match gives null winner and level; an unresolved match retains its level and conflicts.
    /// A winner borrowing a dimension includes the effective `value_nm` and returns its source
    /// as the top-level `rule_set`.
    ///
    /// Errors: `Unavailable` when no project is open or the net is not active; `InvalidParams`
    /// for malformed `resolve` or a layer without a net and minimum-width kind; `NotFound`
    /// for an unknown board, net or copper layer.
    pub(crate) fn design_rule_query(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        if let Some(value) = params.get("resolve") {
            let query = parse_query(value).map_err(CommandError::InvalidParams)?;
            let resolution = project.resolve_design_rule_on_layer(query.board, query.net, query.kind, query.mode, query.layer)?;
            let mut result = json!(resolution);
            result["revision"] = json!(self.revision());
            if let Some(set) = resolution.rule_set {
                result["winner"]["value_nm"] = json!(set.values.get(&query.kind));
            }
            // Preserve the existing response for objects without a net or for unrelated dimensions.
            if query.kind == Property::MinTrackWidthNm && query.net.is_some() {
                result["value_nm"] = json!(resolution.value_nm);
                result["derived"] = json!(resolution.derived);
            }
            return Ok(result);
        }
        Ok(json!({"revision":self.revision(),"rules":project.design_rules(),"sets":project.rule_sets()}))
    }
}

#[cfg(test)]
pub(crate) mod tests;
