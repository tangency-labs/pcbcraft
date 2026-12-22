//! Problems in the BOM of one build that would stop someone from ordering it: no manufacturer
//! part number, one number used for different parts, a board footprint other than the assigned one,
//! and empty required fields. Nothing is edited.
//!
//! Only fitted parts count, so do-not-populate parts and parts kept off the BOM or the board are
//! not checked themselves. BOM-only parts attached to a fitted component are checked, except for
//! their footprint, and reported under that component, even when it is kept off the BOM or the
//! board. Parts that share a line of the grouped BOM share their findings.
use super::{
    super::{Part, reference_order},
    Tables, VARIANT,
};
use crate::{
    Command, CommandError, Param, ParamKind, Project, Session,
    board::{assignment::Assignment, definition::Key},
    schematic::PartInstance,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

/// List the problems in the BOM of Base or one variant.
pub const CHECK_BOM: &str = "project.check_bom";
/// The most required fields one check takes, and the longest name of one.
pub const MAX_REQUIRED: usize = 64;
const MAX_NAME: usize = 128;
/// Where the cells of a table part hold its value, footprint, manufacturer and part number.
const VALUE: usize = 0;
const FOOTPRINT: usize = 1;
const MANUFACTURER: usize = 2;
const NUMBER: usize = 3;
/// Columns the BOM fills for every part, in lower case. Table parts have no cell for them.
const ALWAYS_FILLED: [&str; 4] = ["reference", "references", "component id", "quantity"];

pub(crate) const COMMAND: Command = Command {
    id: CHECK_BOM,
    title: "Check BOM",
    summary: "List the parts of a build that cannot be ordered as the BOM states. Rules and their default severities: part_number.missing (warning) is a part without a manufacturer part number; part_number.conflict (error) is one number used with different values, footprints or manufacturers; package.mismatch (error) is a part whose footprint on the board is another one than the footprint assigned to it, because the board was not updated after the choice changed; field.required (error) is an empty cell in a column named by required_fields. severity replaces a rule's default, and off skips the rule. Do-not-populate parts and parts excluded from the BOM or the board are left out. BOM-only parts attached to a component are checked by every rule but package.mismatch and reported under its reference and component ID, even when the component is excluded from the BOM or the board; those of a component the build does not fit are left out. Each finding has its rule, severity, message, and the references and component IDs of its parts; parts that share a grouped BOM line share their findings. unknown counts the fitted parts whose footprints could not be compared because the part has no assigned footprint or is not placed on the board. Edits nothing.",
    params: &[
        VARIANT,
        Param {
            name: "required_fields",
            required: false,
            summary: "BOM column names that every part must fill, such as Datasheet or a custom field; a name that no part uses is reported for all parts",
            kind: ParamKind::BomFieldNames,
        },
        Param { name: "severity", required: false, summary: "error, warning or off per rule", kind: ParamKind::BomSeverities },
    ],
};

/// One kind of problem.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rule {
    MissingNumber,
    NumberConflict,
    PackageMismatch,
    RequiredField,
}

impl Rule {
    pub const ALL: [Self; 4] = [Self::MissingNumber, Self::NumberConflict, Self::PackageMismatch, Self::RequiredField];

    /// The rule's name in commands.
    pub const fn id(self) -> &'static str {
        match self {
            Self::MissingNumber => "part_number.missing",
            Self::NumberConflict => "part_number.conflict",
            Self::PackageMismatch => "package.mismatch",
            Self::RequiredField => "field.required",
        }
    }

    /// The rule's level unless a check sets another.
    pub const fn default_level(self) -> Level {
        match self {
            Self::MissingNumber => Level::Warning,
            _ => Level::Error,
        }
    }
}

/// How serious the findings of a rule are; [`Level::Off`] gives none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error,
    Warning,
    Off,
}

impl Level {
    pub const ALL: [Self; 3] = [Self::Error, Self::Warning, Self::Off];

    /// The level's name in commands.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Off => "off",
        }
    }
}

/// One problem with the parts that have it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub rule: Rule,
    pub level: Level,
    /// Designators in natural order, and the component ID of each.
    pub references: Vec<String>,
    pub components: Vec<String>,
    pub message: String,
}

/// The findings of one check, errors first and then in the order of their designators.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub findings: Vec<Finding>,
    /// Fitted parts with no assigned footprint or none on the board, so that they cannot be compared.
    pub unknown_packages: usize,
}

impl Report {
    /// How many findings have `level`.
    pub fn count(&self, level: Level) -> usize {
        self.findings.iter().filter(|finding| finding.level == level).count()
    }
}

/// The `severity` parameter: a level for any of the rules.
pub(crate) fn severity_schema() -> Value {
    let levels = Level::ALL.map(Level::id);
    let properties: serde_json::Map<_, _> = Rule::ALL.iter().map(|rule| (rule.id().to_owned(), json!({"type":"string","enum":levels}))).collect();
    json!({"type":"object","properties":properties,"additionalProperties":false})
}

/// Whether `value` fits [`severity_schema`].
pub(crate) fn is_severity(value: &Value) -> bool {
    let known = |(rule, level): (&String, &Value)| {
        Rule::ALL.iter().any(|known| known.id() == rule) && level.as_str().is_some_and(|level| Level::ALL.iter().any(|known| known.id() == level))
    };
    value.as_object().is_some_and(|rules| rules.iter().all(known))
}

/// The `required_fields` parameter: distinct column names.
pub(crate) fn names_schema() -> Value {
    json!({"type":"array","maxItems":MAX_REQUIRED,"uniqueItems":true,"items":{"type":"string","minLength":1,"maxLength":MAX_NAME}})
}

/// Whether `value` fits [`names_schema`].
pub(crate) fn is_names(value: &Value) -> bool {
    let name = |name: &Value| name.as_str().is_some_and(|name| !name.is_empty() && name.chars().count() <= MAX_NAME);
    let distinct = |names: &[Value]| names.iter().filter_map(Value::as_str).collect::<BTreeSet<_>>().len() == names.len();
    value.as_array().is_some_and(|names| names.len() <= MAX_REQUIRED && names.iter().all(name) && distinct(names))
}

/// One grouped BOM line: the fitted parts with these cells.
struct Line<'a> {
    cells: &'a [String],
    parts: Vec<&'a PartInstance>,
    bom_only: bool,
}

/// How the footprint a part has on the board differs from the one assigned to it, if it does. It
/// does when the choice changed after the part was placed and the board is not updated yet.
/// `None` when the part has no assigned footprint or none on the board.
fn package_mismatch(project: &Project, assigned: &BTreeMap<u64, Assignment>, part: &PartInstance) -> Option<Option<String>> {
    let assigned = assigned.get(&part.ordinal)?.key();
    let placed = project.board.by_component.get(&part.ordinal).and_then(|index| project.board.footprints().get(*index))?.key()?;
    // Another revision of the same footprint is still the same package.
    if (&assigned.0, &assigned.1) == (&placed.0, &placed.1) {
        return Some(None);
    }
    let name = |key: &Key| project.assignment_definition(key).map_or_else(|| key.1.clone(), |footprint| footprint.name.clone());
    let (wanted, actual) = (name(&assigned), name(&placed));
    // Two libraries can use one name; say which is meant then.
    let (wanted, actual) =
        if wanted == actual { (format!("{wanted} of {}", assigned.0), format!("{actual} of {}", placed.0)) } else { (wanted, actual) };
    Some(Some(format!("The board has footprint {actual}, but {wanted} is assigned. Run Update PCB.")))
}

/// Check the fitted parts of `tables` at the given levels.
fn check(project: &Project, tables: &Tables, required: &[&str], level: impl Fn(Rule) -> Level) -> Report {
    let listed: Vec<Part> = tables.listed_rows(true);
    let mut lines: Vec<Line> = Vec::new();
    let mut index = BTreeMap::<&[String], usize>::new();
    for Part { part, cells, bom_only, .. } in &listed {
        match index.entry(cells) {
            Entry::Occupied(entry) => {
                let line = &mut lines[*entry.get()];
                if line.parts.last().copied() != Some(*part) {
                    line.parts.push(*part);
                }
            }
            Entry::Vacant(entry) => {
                entry.insert(lines.len());
                lines.push(Line { cells, parts: vec![*part], bom_only: *bom_only });
            }
        }
    }
    let mut findings = Vec::new();
    let mut report = |rule, parts: &[&PartInstance], message| {
        let mut parts = parts.to_vec();
        parts.sort_by(|a, b| reference_order(a.reference(), b.reference()).then(a.ordinal.cmp(&b.ordinal)));
        // A number conflict can span several BOM lines belonging to one component.
        parts.dedup_by_key(|part| part.ordinal);
        findings.push(Finding {
            rule,
            level: level(rule),
            references: parts.iter().map(|part| part.reference().to_owned()).collect(),
            components: parts.iter().map(|part| part.id()).collect(),
            message,
        });
    };
    let runs = |rule| level(rule) != Level::Off;

    if runs(Rule::MissingNumber) {
        for line in lines.iter().filter(|line| line.cells[NUMBER].trim().is_empty()) {
            report(Rule::MissingNumber, &line.parts, "No manufacturer part number.".to_owned());
        }
    }
    if runs(Rule::NumberConflict) {
        let mut numbers = BTreeMap::<String, Vec<&Line>>::new();
        for line in lines.iter().filter(|line| !line.cells[NUMBER].trim().is_empty()) {
            numbers.entry(line.cells[NUMBER].trim().to_lowercase()).or_default().push(line);
        }
        for lines in numbers.values() {
            // A blank cell is unknown, not different. Makers' names differ in case between libraries.
            let differing: Vec<_> = [("values", VALUE), ("footprints", FOOTPRINT), ("manufacturers", MANUFACTURER)]
                .into_iter()
                .filter_map(|(name, column)| {
                    let mut seen = BTreeSet::new();
                    let key = |text: &str| if column == MANUFACTURER { text.to_lowercase() } else { text.to_owned() };
                    let cells = lines.iter().map(|line| line.cells[column].trim());
                    let texts: Vec<_> = cells.filter(|text| !text.is_empty() && seen.insert(key(text))).collect();
                    (texts.len() > 1).then(|| format!("{name} {}", texts.join(", ")))
                })
                .collect();
            if !differing.is_empty() {
                let parts: Vec<_> = lines.iter().flat_map(|line| line.parts.iter().copied()).collect();
                let message = format!("Part number {} is used with different {}.", lines[0].cells[NUMBER].trim(), differing.join("; "));
                report(Rule::NumberConflict, &parts, message);
            }
        }
    }
    let mut unknown_packages = 0;
    if runs(Rule::PackageMismatch) {
        let assigned = project.effective_package_assignments();
        for line in lines.iter().filter(|line| !line.bom_only) {
            let mut groups = BTreeMap::<String, Vec<&PartInstance>>::new();
            for part in &line.parts {
                match package_mismatch(project, &assigned, part) {
                    Some(Some(message)) => groups.entry(message).or_default().push(part),
                    Some(None) => {}
                    None => unknown_packages += 1,
                }
            }
            for (message, parts) in groups {
                report(Rule::PackageMismatch, &parts, message);
            }
        }
    }
    if runs(Rule::RequiredField) {
        let columns: Vec<_> = tables.columns().map(str::to_lowercase).collect();
        let mut seen = BTreeSet::new();
        for name in required {
            let key = name.trim().to_lowercase();
            if ALWAYS_FILLED.contains(&key.as_str()) || !seen.insert(key.clone()) {
                continue;
            }
            let column = columns.iter().position(|column| *column == key);
            for line in lines.iter().filter(|line| column.is_none_or(|column| line.cells[column].trim().is_empty())) {
                report(Rule::RequiredField, &line.parts, format!("{} is empty.", name.trim()));
            }
        }
    }
    let first = |finding: &Finding| finding.references.first().cloned().unwrap_or_default();
    findings.sort_by(|a, b| a.level.cmp(&b.level).then_with(|| reference_order(&first(a), &first(b))).then(a.rule.cmp(&b.rule)));
    Report { findings, unknown_packages }
}

impl Session {
    /// Check the BOM of the build `params["variant"]` names with the command's
    /// `required_fields` and `severity`. Fails when no project is open, the variant is unknown or
    /// has stale choices, or the names or levels are not ones the command takes.
    pub fn check_bom(&self, params: &Value) -> Result<Report, CommandError> {
        let allowed = |name: &str, fits: fn(&Value) -> bool| params.get(name).is_none_or(|value| value.is_null() || fits(value));
        if !allowed("required_fields", is_names) {
            let limits = format!("Required fields are at most {MAX_REQUIRED} different names of at most {MAX_NAME} characters.");
            return Err(CommandError::InvalidParams(limits));
        }
        if !allowed("severity", is_severity) {
            return Err(CommandError::InvalidParams("Set the severity of a known rule to error, warning or off.".into()));
        }
        let project = self.open_project()?;
        let tables = Tables::new(project, project.selected_variant(params)?)?;
        let required: Vec<_> = params["required_fields"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        Ok(check(project, &tables, &required, |rule| {
            let chosen = params["severity"][rule.id()].as_str();
            Level::ALL.into_iter().find(|level| Some(level.id()) == chosen).unwrap_or(rule.default_level())
        }))
    }

    /// Answer [`CHECK_BOM`].
    pub(crate) fn bom_findings(&self, params: &Value) -> Result<Value, CommandError> {
        let report = self.check_bom(params)?;
        let findings: Vec<_> = report
            .findings
            .iter()
            .map(|finding| {
                json!({"rule": finding.rule.id(), "severity": finding.level.id(), "message": finding.message,
                    "references": finding.references, "components": finding.components})
            })
            .collect();
        Ok(json!({"revision": self.revision, "findings": findings,
            "counts": {"error": report.count(Level::Error), "warning": report.count(Level::Warning)},
            "unknown": {Rule::PackageMismatch.id(): report.unknown_packages}}))
    }
}

#[cfg(test)]
mod tests;
