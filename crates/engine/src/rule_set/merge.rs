//! Combine the rules of a file with the rules a project has, one record at a time.
//!
//! File records arrive here with their references already translated to the project's IDs. Each
//! function returns the combined record and lists every difference. A limit the file would loosen
//! stays as it is unless the import asks for looser limits. Preferred sizes are not limits.

use super::{BoardRules, ClassRules, ScopedRule};
use crate::{
    board::rules::{Field, HOLE_FIELDS, MASK_FIELDS, ParallelRun, Settings, Values},
    design_rules::{Enabled, Rule, Scope},
    net_classes::{Definition, Property},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

/// The part of the rule set a row belongs to, spelled as in the document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Section {
    /// Board limits and preferences.
    Board,
    /// Net classes.
    NetClasses,
    /// Scoped design rules.
    ScopedRules,
    /// Active net-to-class memberships.
    ClassMemberships,
}

/// What an import does to a record or to one of its fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    /// The project gets a new record or parallel run limit.
    Added,
    /// The project's value is replaced.
    Changed,
    /// The record or parallel run limit is removed.
    Removed,
    /// The project keeps its limit because the file would loosen it.
    Kept,
}

/// One difference between the file and the project.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Row {
    /// Where the record belongs.
    pub section: Section,
    /// The record's name; null for the board.
    pub name: Option<String>,
    /// The record's ID in the project, or the board's ID.
    pub id: Uuid,
    /// What happens to it.
    pub change: Change,
    /// The field, or null when the row is about the whole record.
    pub field: Option<String>,
    /// The project's value now; null when there is none.
    pub before: Value,
    /// The project's value after the import; null when there is none.
    pub after: Value,
    /// Why a limit stays or gets looser, or another note a person needs.
    pub reason: Option<String>,
}

/// Collects the rows about one record.
pub(super) struct Recorder<'a> {
    pub rows: &'a mut Vec<Row>,
    pub section: Section,
    pub name: Option<&'a str>,
    pub id: Uuid,
    /// Whether looser limits are applied instead of kept.
    pub loosen: bool,
}

impl Recorder<'_> {
    /// Add one row about this record.
    pub fn push(&mut self, change: Change, field: Option<&str>, before: Value, after: Value, reason: Option<String>) {
        self.rows.push(Row {
            section: self.section,
            name: self.name.map(str::to_owned),
            id: self.id,
            change,
            field: field.map(str::to_owned),
            before,
            after,
            reason,
        });
    }

    /// List a field that is not a limit if its value changes.
    fn field<T: PartialEq + Serialize>(&mut self, field: &str, before: &T, after: &T) {
        if before != after {
            self.push(Change::Changed, Some(field), json!(before), json!(after), None);
        }
    }

    /// The limit the project ends up with. A saved one stays when the file leaves it out, lowers
    /// a minimum or raises a maximum, unless looser limits are applied. Either row says why.
    fn limit(&mut self, field: &str, maximum: bool, before: Option<i64>, after: Option<i64>) -> Option<i64> {
        if before == after {
            return before;
        }
        let looser = before.is_some_and(|limit| after.is_none_or(|value| if maximum { value > limit } else { value < limit }));
        let reason =
            looser.then(|| after.map_or_else(|| "The file does not set this limit.".to_owned(), |value| format!("The file's {value} nm is looser.")));
        if looser && !self.loosen {
            self.push(Change::Kept, Some(field), json!(before), json!(before), reason);
            return before;
        }
        self.push(Change::Changed, Some(field), json!(before), json!(after), reason);
        after
    }
}

/// Whether `after` is less strict than `before` as a limit on `property`.
fn is_looser(property: Field, before: i64, after: i64) -> bool {
    if property.is_maximum() { after > before } else { after < before }
}

/// Combine the board's rules with the file's. A board without saved rules takes all of the file's,
/// because the built-in defaults it used so far are not limits anyone chose. Each limit that gets
/// looser than its default is still listed on its own.
pub(super) fn board(mut record: Recorder, current: Option<&Settings>, file: &BoardRules) -> BoardRules {
    let Some(current) = current else {
        record.push(Change::Added, None, Value::Null, json!(file), Some("The board used the built-in defaults.".into()));
        let defaults = Values::default();
        for property in Field::ALL.into_iter().filter(|property| !property.is_preference()) {
            let (before, after) = (property.value(&defaults), property.value(&file.values));
            if is_looser(property, before, after) {
                let reason = Some("Looser than the built-in default.".into());
                record.push(Change::Changed, Some(property.as_str()), json!(before), json!(after), reason);
            }
        }
        return file.clone();
    };
    let mut values = file.values;
    for property in Field::ALL {
        let (before, after) = (property.value(&current.values), property.value(&file.values));
        if property.is_preference() {
            record.field(property.as_str(), &before, &after);
        } else if let Some(limit) = record.limit(property.as_str(), property.is_maximum(), Some(before), Some(after)) {
            property.set_value(&mut values, limit);
        }
    }
    let (saved, proposed) = (current.hole_spacing.unwrap_or_default(), file.hole_spacing.unwrap_or_default());
    let mut holes = proposed;
    for field in HOLE_FIELDS {
        holes.set(field, record.limit(field, false, saved.get(field), proposed.get(field)));
    }
    let (saved, proposed) = (current.solder_mask.unwrap_or_default(), file.solder_mask.unwrap_or_default());
    let mut mask = proposed;
    for field in MASK_FIELDS {
        mask.set(field, record.limit(field, false, saved.get(field), proposed.get(field)));
    }
    let parallel_runs = parallel_runs(&mut record, &current.parallel_runs, &file.parallel_runs);
    BoardRules { values, hole_spacing: (!holes.is_empty()).then_some(holes), solder_mask: (!mask.is_empty()).then_some(mask), parallel_runs }
}

/// Whether both limits compare the same two classes, in either order, on the same layers.
fn same_pair(left: &ParallelRun, right: &ParallelRun) -> bool {
    let [first, second] = right.classes;
    left.layers == right.layers && (left.classes == right.classes || left.classes == [second, first])
}

/// Whether everything `looser` reports is also reported by `stricter`: it compares at least the
/// same nets, from at least the same distance, and allows no more length.
fn covers(stricter: &ParallelRun, looser: &ParallelRun) -> bool {
    let includes = |[first, second]: [Option<Uuid>; 2]| {
        let [one, other] = stricter.classes;
        (one.is_none() || one == first) && (other.is_none() || other == second)
    };
    let [first, second] = looser.classes;
    stricter.layers == looser.layers
        && stricter.gap_nm >= looser.gap_nm
        && stricter.length_nm <= looser.length_nm
        && (includes([first, second]) || includes([second, first]))
}

/// Combine parallel run limits. A saved limit stays unless the file repeats it or has one that
/// covers it. A limit of the file for the same classes and layers is left out when a saved limit
/// that stays covers it. Saved limits keep their order, with new ones after them.
fn parallel_runs(record: &mut Recorder, current: &[ParallelRun], file: &[ParallelRun]) -> Vec<ParallelRun> {
    const FIELD: Option<&str> = Some("parallel_runs");
    let loosened = || "No limit in the file is as strict.".to_owned();
    let mut result = Vec::with_capacity(current.len().max(file.len()));
    let (mut kept, mut replaced) = (Vec::new(), Vec::new());
    for run in current {
        if file.iter().any(|new| new.repeats(run)) {
            result.push(*run);
        } else if record.loosen || file.iter().any(|new| covers(new, run)) {
            replaced.push(*run);
        } else {
            record.push(Change::Kept, FIELD, json!(run), json!(run), Some(loosened()));
            result.push(*run);
            kept.push(*run);
        }
    }
    for new in file {
        if result.iter().any(|run| run.repeats(new)) || kept.iter().any(|run| same_pair(run, new) && covers(run, new)) {
            continue;
        }
        match replaced.iter().position(|run| same_pair(run, new)) {
            Some(index) => {
                let before = replaced.remove(index);
                let reason = (!file.iter().any(|new| covers(new, &before))).then(loosened);
                record.push(Change::Changed, FIELD, json!(before), json!(new), reason);
            }
            None => record.push(Change::Added, FIELD, Value::Null, json!(new), None),
        }
        result.push(*new);
    }
    for run in replaced {
        let reason = if file.iter().any(|new| covers(new, &run)) { "A limit in the file covers it.".to_owned() } else { loosened() };
        record.push(Change::Removed, FIELD, json!(run), Value::Null, Some(reason));
    }
    result
}

/// Combine one class with the file's version of it. Limits and spacing to other classes are kept
/// like board limits. The electrical intent, which the file does not carry, always stays.
///
/// # Errors
///
/// Fails when the class has used up its revision numbers.
pub(super) fn class(mut record: Recorder, current: &Definition, file: &ClassRules) -> Result<Definition, String> {
    record.field("name", &current.name, &file.name);
    let mut rules = file.rules.clone();
    for property in Property::ALL {
        let (before, after) = (current.rules.get(&property).copied(), file.rules.get(&property).copied());
        if property.is_preference() {
            record.field(property.as_str(), &before, &after);
        } else if let Some(limit) = record.limit(property.as_str(), property.is_maximum(), before, after) {
            rules.insert(property, limit);
        }
    }
    let mut clearance_to = file.clearance_to.clone();
    let others: BTreeSet<Uuid> = current.clearance_to.keys().chain(file.clearance_to.keys()).copied().collect();
    for other in others {
        let (before, after) = (current.clearance_to.get(&other).copied(), file.clearance_to.get(&other).copied());
        if let Some(limit) = record.limit(&format!("clearance_to.{other}"), false, before, after) {
            clearance_to.insert(other, limit);
        }
    }
    record.field("thermal", &current.thermal, &file.thermal);
    let mut next = Definition { name: file.name.clone(), rules, clearance_to, thermal: file.thermal, ..current.clone() };
    if next != *current {
        next.revision = current.revision.checked_add(1).ok_or_else(|| format!("Net class \"{}\" has no revisions left.", current.name))?;
    }
    Ok(next)
}

/// Whether a scoped rule limits anything: preferred sizes and switched-off rules do not.
fn is_limit(rule: &Rule) -> bool {
    !rule.kind.is_preference() && (rule.enabled.live || rule.enabled.full)
}

/// Whether `wider` selects every ID `narrower` does. A missing term selects all of them.
fn covers_ids(wider: Option<&Vec<Uuid>>, narrower: Option<&Vec<Uuid>>) -> bool {
    match (wider, narrower) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(wider), Some(narrower)) => narrower.iter().all(|id| wider.contains(id)),
    }
}

/// Whether `wider` applies to every object `narrower` applies to.
fn covers_scope(wider: &Scope, narrower: &Scope) -> bool {
    covers_ids(wider.boards.as_ref(), narrower.boards.as_ref())
        && covers_ids(wider.net_classes.as_ref(), narrower.net_classes.as_ref())
        && covers_ids(wider.nets.as_ref(), narrower.nets.as_ref())
}

/// Combine one scoped rule with the file's version of it, listing each changed field. A rule that
/// limits something keeps its kind, and the value, scope and checks the file would loosen, unless
/// looser limits are applied; then the row of each such change says what gets looser. A `kept` row
/// for the checks ends at the checks that will be on, which can include one the file adds. Each rule is compared with its own earlier version only, so a new
/// priority or another rule can still change which rule an object gets.
///
/// # Errors
///
/// Fails when the current rule borrows its value from a named set or is a class-pair cell, because
/// the file cannot describe either, and when a changed rule has used up its revision numbers.
pub(super) fn rule(mut record: Recorder, current: &Rule, file: &ScopedRule) -> Result<Rule, String> {
    let limits = is_limit(current);
    let keep = limits && !record.loosen;
    let before = ScopedRule::of(current)?.value_nm;
    let mut draft = file.draft();
    let other_kind = (limits && current.kind != file.kind).then(|| format!("The file's rule sets {} instead.", file.kind.as_str()));
    if keep && other_kind.is_some() {
        // The file's value and scope belong to another limit, so none of it fits this rule.
        record.push(Change::Kept, Some("kind"), json!(current.kind), json!(current.kind), other_kind);
        return Ok(current.clone());
    }
    record.field("name", &current.name, &file.name);
    let same_kind = current.kind == file.kind;
    if !same_kind {
        record.push(Change::Changed, Some("kind"), json!(current.kind), json!(file.kind), other_kind);
    }
    if limits && !covers_scope(&file.scope, &current.scope) {
        let reason = Some("The file's rule does not apply to everything this one does.".to_owned());
        if keep {
            record.push(Change::Kept, Some("scope"), json!(current.scope), json!(current.scope), reason);
            draft.scope = current.scope.clone();
        } else {
            record.push(Change::Changed, Some("scope"), json!(current.scope), json!(file.scope), reason);
        }
    } else {
        record.field("scope", &current.scope, &file.scope);
    }
    if limits && same_kind {
        draft.value_nm = record.limit("value_nm", file.kind.is_maximum(), Some(before), Some(file.value_nm));
    } else {
        record.field("value_nm", &before, &file.value_nm);
    }
    record.field("priority", &current.priority, &file.priority);
    let checks = Enabled { live: current.enabled.live || file.enabled.live, full: current.enabled.full || file.enabled.full };
    if limits && checks != file.enabled {
        let reason = Some("The file switches off a check of this rule.".to_owned());
        if keep {
            record.field("enabled", &current.enabled, &checks);
            record.push(Change::Kept, Some("enabled"), json!(current.enabled), json!(checks), reason);
            draft.enabled = checks;
        } else {
            record.push(Change::Changed, Some("enabled"), json!(current.enabled), json!(file.enabled), reason);
        }
    } else {
        record.field("enabled", &current.enabled, &file.enabled);
    }
    if current.draft() == draft {
        return Ok(current.clone());
    }
    let revision = current.revision.checked_add(1).ok_or_else(|| format!("Design rule \"{}\" has no revisions left.", current.name))?;
    Ok(Rule::from_draft(current.id, revision, draft))
}

/// Decide about a scoped rule the file does not have, when missing rules are to be removed.
/// Returns whether it stays: one that limits something does, unless looser limits are applied. Only
/// the row of a rule that limits something gives a reason.
///
/// # Errors
///
/// Fails, whether or not the rule would stay, when it borrows its value from a named set or is a
/// class-pair cell, because its row cannot describe either.
pub(super) fn keep_missing_rule(mut record: Recorder, current: &Rule) -> Result<bool, String> {
    let rule = json!(ScopedRule::of(current)?);
    let keep = is_limit(current) && !record.loosen;
    if keep {
        record.push(Change::Kept, None, rule.clone(), rule, Some("The file does not have this rule.".into()));
    } else {
        let reason = is_limit(current).then(|| "The file does not have this rule.".to_owned());
        record.push(Change::Removed, None, rule, Value::Null, reason);
    }
    Ok(keep)
}
