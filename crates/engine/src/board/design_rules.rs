//! Board-owned design rules: a typed kind, a structured scope, one value, an explicit priority and
//! separate enabling for live and full checks. Each rule keeps a stable UUID across edits.
//!
//! This module stores and edits rules only. Choosing a winner among matching rules, explaining the
//! choice and reporting rule ids on check results are separate resolver and checker concerns.
use super::view::BoardView;
use crate::{CommandError, Project, Session, net_classes::Property};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

/// Versioned vocabulary of the saved `design_rules` record.
pub const FORMAT: &str = "pcbcraft-design-rules/1";
/// Bound the saved list and the work of every later resolver independently of board size.
pub const MAX_RULES: usize = 1024;
/// Create a rule with a fresh stable identity on the addressed board.
pub const CREATE: &str = "rules.create";
/// Replace a rule's authored fields, keeping its identity.
pub const UPDATE: &str = "rules.update";
/// Remove one rule by identity.
pub const REMOVE: &str = "rules.remove";
/// Read the addressed board's rules without changing history.
pub const INSPECT: &str = "rules.inspect";

/// Whether a rule takes part in checking while editing and in a full design check.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Enabled {
    /// Checked while editing.
    pub live: bool,
    /// Checked by a full design check.
    pub full: bool,
}

/// The objects a rule applies to: the AND of its present terms. An empty scope is the whole
/// board. Later terms (layers, nets, part groups, regions) are added as further optional fields.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    /// Objects whose net belongs to any of these net classes, as ascending class UUIDs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_classes: Option<Vec<Uuid>>,
}

/// How narrowly a scope selects objects, from least to most specific.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Every object on the board.
    Board,
    /// Objects selected through a class set.
    Class,
}

impl Scope {
    /// The specificity level of this scope; a resolver compares levels before priorities.
    pub fn level(&self) -> Level {
        if self.net_classes.is_some() { Level::Class } else { Level::Board }
    }

    /// Whether this scope names the class, so the class cannot be removed silently.
    pub fn names_class(&self, class: Uuid) -> bool {
        self.net_classes.as_ref().is_some_and(|classes| classes.contains(&class))
    }

    /// Put set terms in canonical order; repeated ids are left for validation to refuse.
    fn normalize(&mut self) {
        if let Some(classes) = &mut self.net_classes {
            classes.sort();
        }
    }

    /// A present set is nonempty, bounded, ascending without repeats and names existing classes.
    fn validate(&self, project: &Project) -> Result<(), String> {
        if let Some(classes) = &self.net_classes {
            if classes.is_empty() || classes.len() > crate::net_classes::MAX_CLASSES {
                return Err("A net-class scope needs 1 to 256 classes; omit it for the whole board.".into());
            }
            if classes.windows(2).any(|pair| pair[0] >= pair[1]) {
                return Err("A net-class scope must list each class once, in ascending order.".into());
            }
            if let Some(missing) = classes.iter().find(|class| project.net_classes().get(**class).is_none()) {
                return Err(format!("Rule scope names an unknown net class {missing}."));
            }
        }
        Ok(())
    }
}

/// The authored fields of a rule, as given to create and update.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    /// Display name; identity is the rule UUID, so names need not be unique.
    pub name: String,
    /// The dimension this rule sets, from the shared integer-nanometre vocabulary.
    pub kind: Property,
    /// The objects this rule applies to.
    pub scope: Scope,
    /// The value in integer nanometres, within the kind's supported range.
    pub value_nm: i64,
    /// Larger wins among rules of equal specificity; it never beats a more specific scope.
    pub priority: u32,
    /// Live and full-check enabling, set independently.
    pub enabled: Enabled,
}

/// One saved rule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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
    /// The value in integer nanometres.
    pub value_nm: i64,
    /// Larger wins among rules of equal specificity.
    pub priority: u32,
    /// Live and full-check enabling.
    pub enabled: Enabled,
}

impl Rule {
    /// Build a rule from its identity, revision and authored fields.
    fn from_draft(id: Uuid, revision: u32, draft: Draft) -> Self {
        Self {
            id,
            revision,
            name: draft.name,
            kind: draft.kind,
            scope: draft.scope,
            value_nm: draft.value_nm,
            priority: draft.priority,
            enabled: draft.enabled,
        }
    }

    /// The authored fields, for comparison with a requested replacement.
    fn draft(&self) -> Draft {
        Draft {
            name: self.name.clone(),
            kind: self.kind,
            scope: self.scope.clone(),
            value_nm: self.value_nm,
            priority: self.priority,
            enabled: self.enabled,
        }
    }

    /// Refuse a nil identity, an unusable name, an out-of-range value or an invalid scope.
    fn validate(&self, project: &Project) -> Result<(), String> {
        if self.id.is_nil() || self.revision == 0 {
            return Err("A design rule needs a non-nil identity and a positive revision.".into());
        }
        crate::named_catalog::validate_name("design rule", &self.name)?;
        let (min, max) = self.kind.range();
        if !(min..=max).contains(&self.value_nm) {
            return Err(format!("{} rule value must be integer nanometres from {min} to {max}.", self.kind.as_str()));
        }
        self.scope.validate(project)
    }
}

/// The saved `design_rules` record of a board. A board without rules omits it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    /// Supported vocabulary, currently `pcbcraft-design-rules/1`.
    pub format: String,
    /// Rules in ascending identity order.
    pub rules: Vec<Rule>,
}

/// Validate a complete rule list against the project's catalogs before it is saved or published.
pub(crate) fn validate(project: &Project, rules: &[Rule]) -> Result<(), String> {
    if rules.len() > MAX_RULES {
        return Err(format!("A board holds at most {MAX_RULES} design rules."));
    }
    if rules.windows(2).any(|pair| pair[0].id >= pair[1].id) {
        return Err("Design rules must have unique identities in ascending order.".into());
    }
    rules.iter().try_for_each(|rule| rule.validate(project))
}

/// Decode a saved record; the caller validates it once the project's catalogs are loaded.
pub(crate) fn decode(record: Record) -> Result<Vec<Rule>, String> {
    if record.format != FORMAT || record.rules.is_empty() {
        return Err("Unsupported design-rule format, or an empty rule list.".into());
    }
    Ok(record.rules)
}

/// Encode a nonempty list as one JSON value, one rule per line, for diffable saves.
pub(crate) fn encode(rules: &[Rule]) -> Result<String, String> {
    let mut text = format!("{{\"format\":\"{FORMAT}\",\"rules\":[\n");
    for (index, rule) in rules.iter().enumerate() {
        text.push_str("    ");
        text.push_str(&serde_json::to_string(rule).map_err(|error| error.to_string())?);
        text.push_str(if index + 1 == rules.len() { "\n" } else { ",\n" });
    }
    text.push_str("  ]}");
    Ok(text)
}

/// The ids of the board's rules whose scope names the class, in ascending order.
pub fn referencing(project: &Project, class: Uuid) -> Vec<Uuid> {
    project.board.design_rules.iter().filter(|rule| rule.scope.names_class(class)).map(|rule| rule.id).collect()
}

/// The command-catalog schema of a draft, with the same bounds as native validation.
pub(crate) fn draft_schema() -> Value {
    let kinds: Vec<_> = Property::ALL.iter().map(|property| property.as_str()).collect();
    json!({
        "type":"object",
        "properties":{
            "name":{"type":"string","minLength":1,"maxLength":200},
            "kind":{"type":"string","enum":kinds},
            "scope":{"type":"object","properties":{"net_classes":crate::net_classes::set_schema()},"additionalProperties":false},
            "value_nm":{"type":"integer"},
            "priority":{"type":"integer","minimum":0,"maximum":u32::MAX},
            "enabled":{"type":"object","properties":{"live":{"type":"boolean"},"full":{"type":"boolean"}},"required":["live","full"],"additionalProperties":false}
        },
        "required":["name","kind","scope","value_nm","priority","enabled"],
        "additionalProperties":false
    })
}

/// Parse a draft parameter without catalog checks, which need the open project.
pub(crate) fn parse_draft(value: &Value) -> Result<Draft, String> {
    serde_json::from_value(value.clone()).map_err(|error| error.to_string())
}

impl<'a> BoardView<'a> {
    /// The board's rules in ascending identity order.
    pub fn design_rules(self) -> &'a [Rule] {
        &self.project().board.design_rules
    }
}

impl Session {
    /// Create, update or remove one rule as one revision-checked undo step. An update that
    /// changes nothing publishes nothing; refused requests leave the project unchanged.
    pub(crate) fn edit_design_rule(&mut self, command: &str, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let mut rules = project.board.design_rules.clone();
        let rule_id = || -> Result<Uuid, CommandError> {
            serde_json::from_value(params["rule"].clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))
        };
        let draft = || -> Result<Draft, CommandError> {
            let mut draft = parse_draft(&params["definition"]).map_err(CommandError::InvalidParams)?;
            draft.scope.normalize();
            Ok(draft)
        };
        match command {
            CREATE => {
                if rules.len() >= MAX_RULES {
                    return Err(CommandError::CapExceeded(format!("A board holds at most {MAX_RULES} design rules.")));
                }
                let draft = draft()?;
                rules.push(Rule::from_draft(crate::fresh_id()?, 1, draft));
            }
            UPDATE => {
                let id = rule_id()?;
                let draft = draft()?;
                let rule = rules.iter_mut().find(|rule| rule.id == id).ok_or_else(|| CommandError::NotFound("Unknown design rule.".into()))?;
                if rule.draft() == draft {
                    return Ok(());
                }
                let revision = rule.revision.checked_add(1).ok_or_else(|| CommandError::CapExceeded("Design rule revision exhausted.".into()))?;
                *rule = Rule::from_draft(id, revision, draft);
            }
            REMOVE => {
                let id = rule_id()?;
                let before = rules.len();
                rules.retain(|rule| rule.id != id);
                if rules.len() == before {
                    return Err(CommandError::NotFound("Unknown design rule.".into()));
                }
            }
            _ => return Err(CommandError::Unknown(command.to_owned())),
        }
        rules.sort_by_key(|rule| rule.id);
        validate(project, &rules).map_err(CommandError::InvalidParams)?;
        let mut candidate = project.clone();
        Arc::make_mut(&mut candidate.board).design_rules = rules;
        self.change(candidate)
    }

    /// Return the addressed board's rules and the current revision, without changing history.
    pub(crate) fn design_rule_query(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let board = project.board_view(target).ok_or_else(|| CommandError::NotFound("unknown board ID".into()))?;
        Ok(json!({"revision":self.revision(),"board":target.board,"rules":board.design_rules()}))
    }
}

#[cfg(test)]
mod tests;
