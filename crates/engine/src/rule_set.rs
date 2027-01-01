//! Rule sets: a portable document with the rules of one board, to reuse on another project.
//!
//! The document carries board limits, net classes and scoped design rules in the fields and
//! integer nanometres their own commands use, checked by the same functions. It leaves out
//! class memberships, differential pairs, matching groups,
//! zones, keepouts, decoupling and waivers, as well as fabrication profiles and the stackup.
//! A class's electrical intent, such as its working voltage, is left out too; an import keeps the
//! value the receiving project has. Net selectors retain the exact persistent net IDs.
//!
//! [`plan`] compares a document with a project without changing it, and [`commands`] publishes an
//! accepted comparison as one undo step.

use crate::{
    board::{
        fabrication_profile::{BoundedWriter, Keyed, check_json_shape, keyed, keyed_list, present_keyed},
        rules::{HoleSpacing, ParallelRun, Settings, SolderMask, Values},
        view::BoardView,
    },
    design_rules::{Draft, Enabled, MAX_RULES, Rule, Scope},
    net_classes::{self, Clearances, Definition, Property, Rules, Thermal},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, io::Write};
use uuid::Uuid;

mod commands;
mod csv;
mod diff;
mod merge;
mod plan;
mod template;
#[cfg(test)]
mod tests;

pub use csv::{CSV_FORMAT, CSV_HEADER, ClassMembership, RuleCsvDocument};
pub use diff::{DiffChange, DiffEntry, DiffMappedBy, DiffMapping, DiffMappingEntry, DiffSummary, FieldDiff, RuleSetDiff, diff};
pub use merge::{Change, Row, Section};
pub use plan::{MappedBy, Mapping, MappingEntry, Options, Unresolved};
pub use template::{RuleTemplate, TEMPLATE_FORMAT};

/// Rule sets without drill or slot extensions or net scopes.
pub const FORMAT: &str = "pcbcraft-rule-set/1";
/// Rule sets with board or class drill or slot limits but no net scopes.
pub const HOLE_FORMAT: &str = "pcbcraft-rule-set/2";
/// Rule sets with persistent net scopes, with or without drill or slot limits.
pub const NET_FORMAT: &str = "pcbcraft-rule-set/3";
/// Largest document in bytes, for input before parsing and for the canonical text.
pub const MAX_BYTES: usize = 1_048_576;
/// Return the rule set of one board without changing history.
pub const EXPORT: &str = "rules.export_set";
/// Export the rules with local slots instead of project identities.
pub const EXPORT_TEMPLATE: &str = "rules.export_template";
/// Compare a rule set with the open project without changing it.
pub const PREVIEW: &str = "rules.preview_set_import";
/// Apply a previewed rule set as one undo step.
pub const IMPORT: &str = "rules.import_set";
/// Compare two rule-set documents without editing anything.
pub const DIFF: &str = "rules.diff";
/// Export a board's rules and active class memberships as versioned CSV.
pub const EXPORT_CSV: &str = "rules.export_csv";
/// Compare a versioned rules CSV document with the open project without changing it.
pub const PREVIEW_CSV: &str = "rules.preview_csv_import";
/// Apply a previewed rules CSV document as one undo step.
pub const IMPORT_CSV: &str = "rules.import_csv";

/// Stands in for the board record's own ID while a document or a preview is checked. The ID is
/// never exported or reported, and an import replaces it.
const UNSAVED_RULE_ID: Uuid = Uuid::from_u128(1);

/// The complete board limits and preferences, without the board record's own ID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoardRules {
    /// Every board default, as `pcb.set_rules` takes them.
    #[serde(deserialize_with = "crate::board::rules::saved_values")]
    pub values: Values,
    /// Optional drill-spacing minimums; omitted when neither is set.
    #[serde(default, deserialize_with = "present_keyed", skip_serializing_if = "Option::is_none")]
    pub hole_spacing: Option<HoleSpacing>,
    /// Optional solder-mask minimums; omitted when none is set.
    #[serde(default, deserialize_with = "present_keyed", skip_serializing_if = "Option::is_none")]
    pub solder_mask: Option<SolderMask>,
    /// Limits on how long nets may run side by side. A null class means any net.
    #[serde(default, deserialize_with = "keyed_list", skip_serializing_if = "Vec::is_empty")]
    pub parallel_runs: Vec<ParallelRun>,
}

impl BoardRules {
    /// The portable part of a board's saved rules.
    fn of(settings: &Settings) -> Self {
        let Settings { format: _, id: _, values, hole_spacing, solder_mask, parallel_runs } = settings;
        Self { values: *values, hole_spacing: *hole_spacing, solder_mask: *solder_mask, parallel_runs: parallel_runs.clone() }
    }

    /// The board record that saves these rules under `id`.
    fn settings(&self, id: Uuid) -> Settings {
        Settings {
            format: self.values.saved_format().into(),
            id,
            values: self.values,
            hole_spacing: self.hole_spacing,
            solder_mask: self.solder_mask,
            parallel_runs: self.parallel_runs.clone(),
        }
    }

    /// Apply the checks of a saved board record.
    fn validate(&self) -> Result<(), String> {
        self.settings(UNSAVED_RULE_ID).validate()
    }
}

/// One net class, without its revision, its nets and its electrical intent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassRules {
    /// The class's ID in the project the file came from. Other records in the file use it.
    pub id: Uuid,
    /// Display name. Names need not be unique.
    pub name: String,
    /// The dimensions the class sets; an omitted one is not set by the class.
    #[serde(deserialize_with = "net_classes::unique_rules")]
    pub rules: Rules,
    /// Minimum copper spacing to other classes, keyed by their IDs.
    #[serde(default, skip_serializing_if = "Clearances::is_empty", deserialize_with = "net_classes::unique_clearances")]
    pub clearance_to: Clearances,
    /// How pads of the class's nets join zones.
    #[serde(default, skip_serializing_if = "Thermal::is_empty", deserialize_with = "keyed")]
    pub thermal: Thermal,
}

impl ClassRules {
    /// The portable part of a saved class.
    fn of(class: &Definition) -> Self {
        let Definition { id, revision: _, name, rules, authored_intent: _, clearance_to, thermal } = class;
        Self { id: *id, name: name.clone(), rules: rules.clone(), clearance_to: clearance_to.clone(), thermal: *thermal }
    }

    /// A new class record with these rules and no electrical intent.
    fn definition(&self) -> Definition {
        Definition {
            id: self.id,
            revision: 1,
            name: self.name.clone(),
            rules: self.rules.clone(),
            authored_intent: Default::default(),
            clearance_to: self.clearance_to.clone(),
            thermal: self.thermal,
        }
    }
}

/// One scoped design rule, without its revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScopedRule {
    /// Stable rule ID. An import finds the rule again by it.
    pub id: Uuid,
    /// Display name. Names need not be unique.
    pub name: String,
    /// The dimension the rule sets.
    #[serde(deserialize_with = "crate::design_rules::rule_kind")]
    pub kind: Property,
    /// Board and class IDs in this file, and persistent net IDs that must be active at import.
    pub scope: Scope,
    /// The value in integer nanometres.
    pub value_nm: i64,
    /// Larger wins among rules of equal specificity.
    pub priority: u32,
    /// Live and full-check enabling.
    pub enabled: Enabled,
}

impl ScopedRule {
    /// The portable part of a saved rule.
    ///
    /// # Errors
    ///
    /// Fails for a rule that borrows its value from a named set and for a class-pair cell, because
    /// the portable formats have no form for either.
    fn of(rule: &Rule) -> Result<Self, String> {
        let Rule { id, revision: _, name, kind, scope, value_nm, rule_set: _, priority, enabled } = rule;
        let value_nm = value_nm.ok_or_else(|| format!("Portable rule sets cannot represent the named set reference in \"{name}\"."))?;
        let rule = Self { id: *id, name: name.clone(), kind: *kind, scope: scope.clone(), value_nm, priority: *priority, enabled: *enabled };
        rule.check_scope()?;
        Ok(rule)
    }

    /// Portable formats do not map class-pair cells between projects.
    fn check_scope(&self) -> Result<(), String> {
        if self.scope.class_pair.is_some() {
            return Err(format!("Portable rule sets cannot represent the `class_pair` scope in \"{}\".", self.name));
        }
        Ok(())
    }

    /// The fields `rules.create` takes.
    fn draft(&self) -> Draft {
        Draft {
            name: self.name.clone(),
            kind: self.kind,
            scope: self.scope.clone(),
            value_nm: Some(self.value_nm),
            rule_set: None,
            priority: self.priority,
            enabled: self.enabled,
        }
    }
}

/// A portable, versioned rule set. An absent section says nothing about its rules, and an import
/// leaves them alone; an empty list says there are none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleSet {
    /// Versioned document format identifier.
    format: String,
    /// Display name of the rule set.
    pub name: String,
    /// The board the rules came from. In rule scopes it stands for the board imported into.
    pub source_board: Uuid,
    /// Board limits and preferences.
    #[serde(default, deserialize_with = "present_keyed", skip_serializing_if = "Option::is_none")]
    pub board: Option<BoardRules>,
    /// Net classes.
    #[serde(default, deserialize_with = "present_list", skip_serializing_if = "Option::is_none")]
    pub net_classes: Option<Vec<ClassRules>>,
    /// Scoped design rules.
    #[serde(default, deserialize_with = "present_list", skip_serializing_if = "Option::is_none")]
    pub scoped_rules: Option<Vec<ScopedRule>>,
}

/// An optional list may be omitted, but a present one must list keyed objects; null is refused.
fn present_list<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<Vec<T>>, D::Error> {
    keyed_list(deserializer).map(Some)
}

impl RuleSet {
    /// Read and check a document. Refuses more than 1 MiB, repeated keys, unknown fields, other
    /// format versions and any value the rules' own commands refuse. References between records
    /// are not checked here, because a class may exist only in the project imported into.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_BYTES {
            return Err("Rule set exceeds 1 MiB.".into());
        }
        check_json_shape(bytes)?;
        let Keyed(mut set) = serde_json::from_slice::<Keyed<Self>>(bytes).map_err(|error| error.to_string())?;
        for rule in set.scoped_rules.iter_mut().flatten() {
            rule.scope.normalize();
        }
        set.validate()?;
        Ok(set)
    }

    /// Read a document a command client gives. Refuses what [`Self::decode`] refuses.
    pub(crate) fn from_value(value: &Value) -> Result<Self, String> {
        Self::decode(&serde_json::to_vec(value).map_err(|error| error.to_string())?)
    }

    /// Write canonical pretty JSON with a trailing newline. Equal rule sets give equal bytes.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.validate_fields()?;
        self.write_bounded(Vec::new())
    }

    /// Check every record and that the canonical text stays within 1 MiB.
    pub fn validate(&self) -> Result<(), String> {
        self.validate_fields()?;
        self.write_bounded(std::io::sink()).map(|_| ())
    }

    /// Match the tag to the keys emitted by the scope, board and class serializers.
    fn required_format(&self) -> &'static str {
        if self.scoped_rules.iter().flatten().any(|rule| rule.scope.nets.is_some()) {
            return NET_FORMAT;
        }
        let board = self.board.as_ref().is_some_and(|board| board.values.has_hole_limits());
        let classes = self.net_classes.iter().flatten().any(|class| net_classes::has_hole_limits(&class.rules));
        if board || classes { HOLE_FORMAT } else { FORMAT }
    }

    /// Check the header and each record on its own with the validators of the saved records.
    fn validate_fields(&self) -> Result<(), String> {
        let required = self.required_format();
        if self.format != required {
            let reason = if required == NET_FORMAT { " for scope.nets" } else { "" };
            return Err(format!("Rule set format \"{}\" does not match the rules; expected {required}{reason}.", self.format));
        }
        if self.source_board.is_nil() {
            return Err("A rule set needs the ID of the board it came from.".into());
        }
        crate::named_catalog::validate_name("rule set", &self.name)?;
        if let Some(board) = &self.board {
            board.validate().map_err(|error| format!("board: {error}"))?;
        }
        if let Some(classes) = &self.net_classes {
            let definitions: Vec<_> = classes.iter().map(ClassRules::definition).collect();
            crate::named_catalog::validate(net_classes::FORMAT, net_classes::FORMAT, "net-class", "class", &definitions)?;
            for class in classes {
                validate_class(class).map_err(|error| format!("Net class \"{}\": {error}", class.name))?;
            }
        }
        self.scoped_rules.as_deref().map_or(Ok(()), validate_scoped_rules)
    }

    /// Write the canonical text, stopping once it passes 1 MiB.
    fn write_bounded<W: Write>(&self, inner: W) -> Result<W, String> {
        write_document(self, inner, "Rule set")
    }
}

/// Canonical text for a rule set or a template, including the final newline in the size limit.
fn write_document<W: Write>(document: &impl Serialize, inner: W, label: &str) -> Result<W, String> {
    let mut writer = BoundedWriter::new(inner, MAX_BYTES);
    let written = serde_json::to_writer_pretty(&mut writer, document).map_err(|error| error.to_string());
    let written = written.and_then(|()| writer.write_all(b"\n").map_err(|error| error.to_string()));
    if writer.exceeded {
        return Err(format!("{label} exceeds 1 MiB."));
    }
    written.map(|()| writer.inner)
}

/// Check one class's dimensions, thermal settings and spacing to other classes. Whether the other
/// classes exist is decided against a project.
fn validate_class(class: &ClassRules) -> Result<(), String> {
    net_classes::validate_rules(&class.rules)?;
    net_classes::validate_thermal(&class.thermal)?;
    if class.clearance_to.contains_key(&class.id) {
        return Err("Class-to-class clearances must name a different class.".into());
    }
    net_classes::validate_clearance_lengths(&class.clearance_to)
}

/// Check the number of rules, their IDs and each rule's own fields.
fn validate_scoped_rules(rules: &[ScopedRule]) -> Result<(), String> {
    if rules.len() > MAX_RULES {
        return Err(format!("A rule set holds at most {MAX_RULES} design rules."));
    }
    let mut ids = BTreeSet::new();
    for rule in rules {
        if rule.id.is_nil() || !ids.insert(rule.id) {
            return Err("Design rule IDs must be unique non-nil UUIDs.".into());
        }
        rule.check_scope()?;
        rule.draft().validate_fields().map_err(|error| format!("Design rule \"{}\": {error}", rule.name))?;
    }
    Ok(())
}

impl BoardView<'_> {
    /// Build and field-validate the rule set without enforcing the 1 MiB rule-set size limit.
    ///
    /// # Errors
    ///
    /// Fails when the project has any named set, even one no rule uses, or a class-pair cell,
    /// because leaving them out would lose rules. Also fails when a field is invalid.
    pub(super) fn build_rule_set(self, name: &str) -> Result<RuleSet, String> {
        let project = self.project();
        let mut classes: Vec<_> = project.net_classes().definitions.iter().map(ClassRules::of).collect();
        classes.sort_by_key(|class| class.id);
        if !project.rule_sets().is_empty() {
            return Err("Portable rule sets cannot represent named design rule sets.".into());
        }
        let mut rules: Vec<_> = project.design_rules().iter().map(|rule| ScopedRule::of(rule)).collect::<Result<_, _>>()?;
        rules.sort_by_key(|rule| rule.id);
        let mut set = RuleSet {
            format: String::new(),
            name: name.into(),
            source_board: self.target.board,
            board: self.authored_rules().map(BoardRules::of),
            net_classes: Some(classes),
            scoped_rules: Some(rules),
        };
        set.format = set.required_format().into();
        set.validate_fields()?;
        Ok(set)
    }

    /// The rules of this board and its project as a portable document called `name`. Classes and
    /// rules are listed in ascending ID order. A board without saved rules of its own omits the
    /// `board` section, because built-in defaults are not a choice made for it.
    pub fn rule_set(self, name: &str) -> Result<RuleSet, String> {
        let set = self.build_rule_set(name)?;
        set.write_bounded(std::io::sink())?;
        Ok(set)
    }
}

/// Describe the document for command clients; the decoder checks the rest of it.
pub(crate) fn document_schema() -> Value {
    json!({
        "type":"object", "required":["format","name","source_board"],
        "properties":{"format":{"type":"string","enum":[FORMAT, HOLE_FORMAT, NET_FORMAT]}},
        "description":format!("A complete {FORMAT} document, {HOLE_FORMAT} with drill or slot limits, or {NET_FORMAT} with net scopes")
    })
}
