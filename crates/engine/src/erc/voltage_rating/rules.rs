//! The project's voltage rating rules: one per part category.

use super::is_voltage;
use crate::{
    CommandError, Project, Session,
    library::{check_id, parts::field_id},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Deref,
    sync::Arc,
};

/// Replace the project's voltage rating rules, in one undo step.
pub const SET: &str = "schematic.set_rating_rules";
/// Read the rules and the part categories they can apply to, without editing.
pub const INSPECT: &str = "schematic.inspect_rating_rules";
/// The most rules a project holds.
pub const MAX_RULES: usize = 256;

/// A part category in any of its revisions, so a rule stays when the category is revised.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CategoryKey {
    pub library: String,
    pub id: String,
}

/// Where the parts of one category record their voltage rating, and how much of it may be used.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub category: CategoryKey,
    /// The category field that holds the rating, such as `capacitors:voltage-rating`.
    pub field: String,
    /// The usable percentage of the rating: 50 for 50 % derating, 100 for the full rating.
    pub percent: u8,
}

/// All rating rules of a project, in category order with one per category.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Rules(Vec<Rule>);

impl Deref for Rules {
    type Target = [Rule];
    fn deref(&self) -> &[Rule] {
        &self.0
    }
}

impl Rules {
    /// The rule of one category.
    pub fn rule(&self, library: &str, id: &str) -> Option<&Rule> {
        let found = self.0.binary_search_by(|rule| (rule.category.library.as_str(), rule.category.id.as_str()).cmp(&(library, id)));
        found.ok().and_then(|index| self.0.get(index))
    }

    /// Check stored or edited rules: in category order with one per category, valid identities and
    /// a percentage from 1 to 100.
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.0.len() > MAX_RULES {
            return Err(format!("a project has at most {MAX_RULES} voltage rating rules"));
        }
        if !self.0.is_sorted_by(|a, b| a.category < b.category) {
            return Err("voltage rating rules must be in category order, one per category".into());
        }
        for Rule { category, field, percent } in &self.0 {
            let name = format!("the voltage rating rule of {}/{}", category.library, category.id);
            check_id(&category.library).and_then(|()| check_id(&category.id)).map_err(|error| format!("{name}: {error}"))?;
            if !field_id(field) {
                return Err(format!("{name} must name a category field, such as capacitors:voltage-rating"));
            }
            if !(1..=100).contains(percent) {
                return Err(format!("{name} must allow 1 to 100 percent of the rating"));
            }
        }
        Ok(())
    }
}

/// The command schema of the whole rule list.
pub(crate) fn rules_schema() -> Value {
    let text = json!({"type":"string","minLength":1});
    json!({"type":"array","maxItems":MAX_RULES,"items":{"type":"object","additionalProperties":false,"required":["category","field","percent"],
        "properties":{"category":{"type":"object","additionalProperties":false,"required":["library","id"],"properties":{"library":text,"id":text}},
            "field":text,"percent":{"type":"integer","minimum":1,"maximum":100}}}})
}

/// Accept a list in the shape of [`rules_schema`]; [`Session::set_rating_rules`] checks what it names.
pub(crate) fn valid_rules(value: &Value) -> bool {
    value.as_array().is_some_and(|rows| rows.len() <= MAX_RULES)
        && Vec::<Rule>::deserialize(value).is_ok_and(|rules| rules.iter().all(|rule| (1..=100).contains(&rule.percent)))
}

/// A part category used in the project that has a voltage field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Category {
    pub category: CategoryKey,
    pub name: String,
    /// Parts of the project in this category.
    pub parts: usize,
    /// Its voltage fields by ID, with their names.
    pub fields: BTreeMap<String, String>,
}

impl Project {
    /// The voltage rating rules, in category order.
    pub fn rating_rules(&self) -> &Rules {
        &self.rating_rules
    }

    /// The part categories of the project that have a voltage field, in category order. Parts pinned
    /// to different revisions of a category are counted together, with the fields of all of them,
    /// also a part whose own revision has no voltage field, since a rule applies to it as well.
    pub fn rated_categories(&self) -> Vec<Category> {
        let mut found: BTreeMap<CategoryKey, Category> = BTreeMap::new();
        for definition in self.components().filter_map(|part| part.part.as_ref()?.resolved.category.as_deref()) {
            let key = CategoryKey { library: definition.library.clone(), id: definition.id.clone() };
            let entry = found.entry(key.clone()).or_insert_with(|| Category {
                category: key,
                name: definition.name.clone(),
                parts: 0,
                fields: BTreeMap::new(),
            });
            entry.parts += 1;
            let fields = definition.fields.iter().filter(|(_, field)| is_voltage(&field.value_type));
            entry.fields.extend(fields.map(|(id, field)| (id.clone(), field.name.clone())));
        }
        found.into_values().filter(|category| !category.fields.is_empty()).collect()
    }

    fn rating_rules_report(&self) -> Value {
        json!({"rules":self.rating_rules,"categories":self.rated_categories()})
    }
}

impl Session {
    /// Apply [`SET`]. The whole list is refused, naming the row, when a category is listed twice,
    /// when no part of the project is in a newly named category, or when the field is not a voltage
    /// field of the category. A rule kept unchanged stays valid after its last part is gone. An
    /// unchanged list and a dry run add no history.
    pub(crate) fn set_rating_rules(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.check_revision(params)?;
        let invalid = |message: String| CommandError::InvalidParams(message);
        let before = self.open_project()?;
        if !before.supports_pin_function_storage() {
            return Err(invalid("Voltage rating rules require current project storage. Save the project to adopt it, then try again. A browser download does not change the open project, so open the downloaded copy before trying again.".into()));
        }
        let mut rules = Vec::<Rule>::deserialize(&params["rules"]).map_err(|error| invalid(format!("rules: {error}")))?;
        let used = before.rated_categories();
        let mut seen = BTreeSet::new();
        for (index, rule) in rules.iter().enumerate() {
            let CategoryKey { library, id } = &rule.category;
            if !seen.insert(&rule.category) {
                return Err(invalid(format!("rules[{index}]: {library}/{id} is listed twice")));
            }
            if before.rating_rules.contains(rule) {
                continue;
            }
            let Some(category) = used.iter().find(|entry| entry.category == rule.category) else {
                return Err(invalid(format!("rules[{index}]: no part of the project is in a category {library}/{id} with a voltage field")));
            };
            if !category.fields.contains_key(&rule.field) {
                let fields = category.fields.keys().map(String::as_str).collect::<Vec<_>>().join(", ");
                return Err(invalid(format!("rules[{index}]: {} is not a voltage field of {library}/{id}, which has {fields}", rule.field)));
            }
        }
        rules.sort_by(|a, b| a.category.cmp(&b.category));
        let rules = Rules(rules);
        rules.validate().map_err(invalid)?;
        let changed = rules != *before.rating_rules;
        let dry_run = params.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
        let mut project = before.clone();
        project.rating_rules = Arc::new(rules);
        let mut report = project.rating_rules_report();
        if changed {
            // As for other project records, a dry run refuses what could not be saved.
            let project = Arc::new(project);
            crate::persistence::encode_documents(project.clone()).map_err(CommandError::InvalidParams)?;
            if !dry_run {
                self.publish_change(project, self.revision);
            }
        }
        report["dry_run"] = json!(dry_run);
        report["changed"] = json!(changed);
        Ok(json!({"revision":self.revision(),"rating_rules":report}))
    }

    /// Answer [`INSPECT`].
    pub(crate) fn rating_rules_query(&self, _params: &Value) -> Result<Value, CommandError> {
        Ok(json!({"revision":self.revision(),"rating_rules":self.open_project()?.rating_rules_report()}))
    }
}
