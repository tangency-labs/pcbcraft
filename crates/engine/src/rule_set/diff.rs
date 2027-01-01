//! Compare two rule-set documents without touching any project.
//!
//! Each changed record (the board rules, one net class, or one scoped design rule) appears at most
//! once in the diff, with its changed fields listed inside the entry. `before.source_board` stands
//! for `after.source_board` in rule scopes, and net classes match by ID first and then by unique
//! name across both documents so exporting a board's rules, importing them into another board and
//! exporting again produces an empty diff.

use super::{ClassRules, RuleSet, ScopedRule, merge::Section};
use crate::{
    board::rules::{Field, HOLE_FIELDS, MASK_FIELDS, ParallelRun},
    design_rules::Scope,
    net_classes::Property,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Whether a record or field was added, changed, or removed between `before` and `after`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffChange {
    /// Present only in `after`.
    Added,
    /// Present in both documents with different values.
    Changed,
    /// Present only in `before`.
    Removed,
}

/// How a record in one document matched a record in the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffMappedBy {
    /// `before.source_board` stands for `after.source_board`.
    Board,
    /// Both documents have a record with this ID.
    Id,
    /// The only class with this name in each document.
    Name,
    /// Present only in `after`.
    Added,
    /// Present only in `before`.
    Removed,
}

/// Correspondence between one record ID in `before` and one in `after`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DiffMappingEntry {
    /// Display name of the record, or `None` for the board.
    pub name: Option<String>,
    /// ID in `before`, or `None` when added.
    pub before: Option<Uuid>,
    /// ID in `after`, or `None` when removed.
    pub after: Option<Uuid>,
    /// How the two sides were paired.
    pub by: DiffMappedBy,
}

/// Complete ID correspondence across the two documents.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DiffMapping {
    /// The source boards of the two documents.
    pub board: DiffMappingEntry,
    /// Net class pairings (`after` classes in document order, followed by `before`-only classes).
    pub net_classes: Vec<DiffMappingEntry>,
    /// Scoped rule pairings (`after` rules in document order, followed by `before`-only rules).
    pub scoped_rules: Vec<DiffMappingEntry>,
}

/// One changed field within a modified record.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FieldDiff {
    /// Field name (for example `clearance_nm`, `clearance_to.<uuid>`, `parallel_runs`, `value_nm`).
    pub field: String,
    /// Whether the field was added, changed, or removed.
    pub change: DiffChange,
    /// Value in `before`, or `null` when added.
    pub before: Value,
    /// Value in `after`, or `null` when removed.
    pub after: Value,
}

/// One changed rule or record in the diff. Each changed board, net class, or scoped design rule
/// appears at most once.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DiffEntry {
    /// Section of the rule set this entry belongs to.
    pub section: Section,
    /// Record name (`None` for the board; `before` name for changed/removed, `after` name for added).
    pub name: Option<String>,
    /// Canonical record ID (`before` ID for matched/removed, `after` ID for added).
    pub id: Uuid,
    /// Whether the record was added, changed, or removed.
    pub change: DiffChange,
    /// Full record in `before`, or `null` when added.
    pub before: Value,
    /// Full record in `after`, or `null` when removed.
    pub after: Value,
    /// Individual field differences when `change == DiffChange::Changed`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<FieldDiff>,
}

/// Count of added, changed, and removed entries in a [`RuleSetDiff`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct DiffSummary {
    /// Entries present only in `after`.
    pub added: usize,
    /// Entries present in both documents with differences.
    pub changed: usize,
    /// Entries present only in `before`.
    pub removed: usize,
}

/// Structured diff between two validated [`RuleSet`] documents.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RuleSetDiff {
    /// How board, net-class, and scoped-rule IDs correspond across the two documents.
    pub mapping: DiffMapping,
    /// Every added, changed, or removed record, each listed once in deterministic section/ID order.
    pub entries: Vec<DiffEntry>,
    /// Counts by change kind.
    pub summary: DiffSummary,
}

impl RuleSetDiff {
    /// Whether the two documents have no rule differences.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Compare two validated rule-set documents and list each changed rule once.
pub fn diff(before: &RuleSet, after: &RuleSet) -> RuleSetDiff {
    let before_classes = before.net_classes.as_deref().unwrap_or_default();
    let after_classes = after.net_classes.as_deref().unwrap_or_default();
    let (class_mapping, class_map) = match_classes(before_classes, after_classes);
    build_diff(before, after, before_classes, after_classes, class_mapping, &class_map)
}

/// Compare two validated rule-set documents from the same board strictly by exact record ID,
/// never falling back to name matching. Used for template-apply diffs where newly created classes
/// must never be paired by name against removed classes.
pub(super) fn diff_by_id(before: &RuleSet, after: &RuleSet) -> RuleSetDiff {
    let before_classes = before.net_classes.as_deref().unwrap_or_default();
    let after_classes = after.net_classes.as_deref().unwrap_or_default();
    let known: BTreeSet<Uuid> = before_classes.iter().map(|class| class.id).collect();
    let mut class_mapping = Vec::with_capacity(after_classes.len() + before_classes.len());
    let mut class_map = ClassMap::default();
    for class in after_classes {
        if known.contains(&class.id) {
            class_map.pair(class.id, class.id);
            class_mapping.push(DiffMappingEntry {
                name: Some(class.name.clone()),
                before: Some(class.id),
                after: Some(class.id),
                by: DiffMappedBy::Id,
            });
        } else {
            class_mapping.push(DiffMappingEntry { name: Some(class.name.clone()), before: None, after: Some(class.id), by: DiffMappedBy::Added });
        }
    }
    for class in before_classes {
        if !class_map.paired_before.contains(&class.id) {
            class_mapping.push(DiffMappingEntry { name: Some(class.name.clone()), before: Some(class.id), after: None, by: DiffMappedBy::Removed });
        }
    }
    build_diff(before, after, before_classes, after_classes, class_mapping, &class_map)
}

/// Assemble a [`RuleSetDiff`] given precomputed class pairings.
fn build_diff(
    before: &RuleSet,
    after: &RuleSet,
    before_classes: &[ClassRules],
    after_classes: &[ClassRules],
    class_mapping: Vec<DiffMappingEntry>,
    class_map: &ClassMap,
) -> RuleSetDiff {
    let before_rules = before.scoped_rules.as_deref().unwrap_or_default();
    let after_rules = after.scoped_rules.as_deref().unwrap_or_default();
    let rule_mapping = match_rules(before_rules, after_rules);

    let mut entries = Vec::new();
    if let Some(board) = diff_board(before, after, class_map) {
        entries.push(board);
    }
    entries.extend(diff_classes(before_classes, after_classes, class_map));
    entries.extend(diff_scoped_rules(before_rules, after_rules, before.source_board, after.source_board, class_map));

    let mut summary = DiffSummary::default();
    for entry in &entries {
        match entry.change {
            DiffChange::Added => summary.added += 1,
            DiffChange::Changed => summary.changed += 1,
            DiffChange::Removed => summary.removed += 1,
        }
    }

    let mapping = DiffMapping {
        board: DiffMappingEntry { name: None, before: Some(before.source_board), after: Some(after.source_board), by: DiffMappedBy::Board },
        net_classes: class_mapping,
        scoped_rules: rule_mapping,
    };

    RuleSetDiff { mapping, entries, summary }
}

/// Canonical net-class reference: distinguishes a class paired across the two documents from any
/// other ID. A class paired by name has a different ID in each document; the ID it has in one does
/// not name it in the other.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ClassRef {
    /// A paired class, by its ID in `before`.
    Matched(Uuid),
    /// An ID that is not a paired class in the document that uses it.
    Unmatched(Uuid),
}

impl ClassRef {
    /// The ID to show for this reference.
    fn id(self) -> Uuid {
        match self {
            Self::Matched(id) | Self::Unmatched(id) => id,
        }
    }
}

/// The paired net classes. Within one document, different IDs always give different references.
#[derive(Default)]
struct ClassMap {
    /// The `before` ID of each paired class, by its ID in `after`. No two share a `before` ID.
    before_by_after: BTreeMap<Uuid, Uuid>,
    /// The `before` IDs of the paired classes.
    paired_before: BTreeSet<Uuid>,
}

impl ClassMap {
    /// Pair two classes.
    fn pair(&mut self, before: Uuid, after: Uuid) {
        self.before_by_after.insert(after, before);
        self.paired_before.insert(before);
    }

    /// The class that `id` names in `before`.
    fn before_ref(&self, id: Uuid) -> ClassRef {
        if self.paired_before.contains(&id) { ClassRef::Matched(id) } else { ClassRef::Unmatched(id) }
    }

    /// The class that `id` names in `after`.
    fn after_ref(&self, id: Uuid) -> ClassRef {
        self.before_by_after.get(&id).map_or(ClassRef::Unmatched(id), |&before| ClassRef::Matched(before))
    }
}

/// Pair net classes by ID first, then by name when both documents have a unique unmatched class
/// with that name. Returns the mapping entries and the paired classes.
fn match_classes(before: &[ClassRules], after: &[ClassRules]) -> (Vec<DiffMappingEntry>, ClassMap) {
    let known: BTreeSet<Uuid> = before.iter().map(|class| class.id).collect();
    let by_id: BTreeSet<Uuid> = after.iter().map(|class| class.id).filter(|id| known.contains(id)).collect();
    let mut entries = Vec::with_capacity(after.len() + before.len());
    let mut map = ClassMap::default();

    for class in after {
        if by_id.contains(&class.id) {
            map.pair(class.id, class.id);
            entries.push(DiffMappingEntry { name: Some(class.name.clone()), before: Some(class.id), after: Some(class.id), by: DiffMappedBy::Id });
            continue;
        }
        let in_before: Vec<_> = before.iter().filter(|other| other.name == class.name).collect();
        let free = in_before.iter().filter(|other| !by_id.contains(&other.id)).count();
        let in_after = after.iter().filter(|other| other.name == class.name).count();
        match in_before.as_slice() {
            [only] if free == 1 && in_after == 1 => {
                map.pair(only.id, class.id);
                entries.push(DiffMappingEntry {
                    name: Some(class.name.clone()),
                    before: Some(only.id),
                    after: Some(class.id),
                    by: DiffMappedBy::Name,
                });
            }
            _ => {
                entries.push(DiffMappingEntry { name: Some(class.name.clone()), before: None, after: Some(class.id), by: DiffMappedBy::Added });
            }
        }
    }

    for class in before {
        if !map.paired_before.contains(&class.id) {
            entries.push(DiffMappingEntry { name: Some(class.name.clone()), before: Some(class.id), after: None, by: DiffMappedBy::Removed });
        }
    }

    (entries, map)
}

/// Pair scoped rules by ID only.
fn match_rules(before: &[ScopedRule], after: &[ScopedRule]) -> Vec<DiffMappingEntry> {
    let known: BTreeSet<Uuid> = before.iter().map(|rule| rule.id).collect();
    let in_after: BTreeSet<Uuid> = after.iter().map(|rule| rule.id).collect();
    let mut entries = Vec::with_capacity(after.len() + before.len());
    for rule in after {
        if known.contains(&rule.id) {
            entries.push(DiffMappingEntry { name: Some(rule.name.clone()), before: Some(rule.id), after: Some(rule.id), by: DiffMappedBy::Id });
        } else {
            entries.push(DiffMappingEntry { name: Some(rule.name.clone()), before: None, after: Some(rule.id), by: DiffMappedBy::Added });
        }
    }
    for rule in before {
        if !in_after.contains(&rule.id) {
            entries.push(DiffMappingEntry { name: Some(rule.name.clone()), before: Some(rule.id), after: None, by: DiffMappedBy::Removed });
        }
    }
    entries
}

/// Build a [`FieldDiff`] for an optional scalar field if the two sides differ.
fn diff_optional<T: PartialEq + Serialize>(field: &str, before: Option<T>, after: Option<T>) -> Option<FieldDiff> {
    match (before, after) {
        (None, None) => None,
        (None, Some(after)) => Some(FieldDiff { field: field.to_owned(), change: DiffChange::Added, before: Value::Null, after: json!(after) }),
        (Some(before), None) => Some(FieldDiff { field: field.to_owned(), change: DiffChange::Removed, before: json!(before), after: Value::Null }),
        (Some(before), Some(after)) if before != after => {
            Some(FieldDiff { field: field.to_owned(), change: DiffChange::Changed, before: json!(before), after: json!(after) })
        }
        (Some(_), Some(_)) => None,
    }
}

/// Compare the optional `board` sections of the two documents.
fn diff_board(before: &RuleSet, after: &RuleSet, class_map: &ClassMap) -> Option<DiffEntry> {
    match (&before.board, &after.board) {
        (None, None) => None,
        (None, Some(after_board)) => Some(DiffEntry {
            section: Section::Board,
            name: None,
            id: after.source_board,
            change: DiffChange::Added,
            before: Value::Null,
            after: json!(after_board),
            fields: Vec::new(),
        }),
        (Some(before_board), None) => Some(DiffEntry {
            section: Section::Board,
            name: None,
            id: before.source_board,
            change: DiffChange::Removed,
            before: json!(before_board),
            after: Value::Null,
            fields: Vec::new(),
        }),
        (Some(before_board), Some(after_board)) => {
            let mut fields = Vec::new();
            for property in Field::ALL {
                let (b, a) = (property.value(&before_board.values), property.value(&after_board.values));
                if b != a {
                    fields.push(FieldDiff { field: property.as_str().to_owned(), change: DiffChange::Changed, before: json!(b), after: json!(a) });
                }
            }
            let (b_holes, a_holes) = (before_board.hole_spacing.unwrap_or_default(), after_board.hole_spacing.unwrap_or_default());
            for field in HOLE_FIELDS {
                if let Some(diff) = diff_optional(field, b_holes.get(field), a_holes.get(field)) {
                    fields.push(diff);
                }
            }
            let (b_mask, a_mask) = (before_board.solder_mask.unwrap_or_default(), after_board.solder_mask.unwrap_or_default());
            for field in MASK_FIELDS {
                if let Some(diff) = diff_optional(field, b_mask.get(field), a_mask.get(field)) {
                    fields.push(diff);
                }
            }
            diff_parallel_runs(&before_board.parallel_runs, &after_board.parallel_runs, class_map, &mut fields);
            if fields.is_empty() {
                None
            } else {
                Some(DiffEntry {
                    section: Section::Board,
                    name: None,
                    id: before.source_board,
                    change: DiffChange::Changed,
                    before: json!(before_board),
                    after: json!(after_board),
                    fields,
                })
            }
        }
    }
}

/// Compare parallel run limits, matching exact repeats first regardless of order and then pairing
/// modified limits that address the same class pair and layers.
fn diff_parallel_runs(before: &[ParallelRun], after: &[ParallelRun], class_map: &ClassMap, fields: &mut Vec<FieldDiff>) {
    // The two classes of each limit, in an order that does not depend on how the document lists them.
    let pair = |run: &ParallelRun, class_ref: &dyn Fn(Uuid) -> ClassRef| {
        let mut classes = run.classes.map(|class| class.map(class_ref));
        classes.sort_unstable();
        classes
    };
    let before_pairs: Vec<_> = before.iter().map(|run| pair(run, &|id| class_map.before_ref(id))).collect();
    let after_pairs: Vec<_> = after.iter().map(|run| pair(run, &|id| class_map.after_ref(id))).collect();
    let same_pair = |bi: usize, ai: usize| before[bi].layers == after[ai].layers && before_pairs[bi] == after_pairs[ai];
    let same_limit = |bi: usize, ai: usize| same_pair(bi, ai) && ParallelRun { classes: before[bi].classes, ..after[ai] } == before[bi];
    let mut used_before = vec![false; before.len()];
    let mut used_after = vec![false; after.len()];

    for (bi, used) in used_before.iter_mut().enumerate() {
        if let Some(ai) = (0..after.len()).find(|&ai| !used_after[ai] && same_limit(bi, ai)) {
            *used = true;
            used_after[ai] = true;
        }
    }
    for (bi, b_run) in before.iter().enumerate() {
        if used_before[bi] {
            continue;
        }
        if let Some(ai) = (0..after.len()).find(|&ai| !used_after[ai] && same_pair(bi, ai)) {
            used_before[bi] = true;
            used_after[ai] = true;
            fields.push(FieldDiff { field: "parallel_runs".to_owned(), change: DiffChange::Changed, before: json!(b_run), after: json!(after[ai]) });
        }
    }
    for (bi, b_run) in before.iter().enumerate() {
        if !used_before[bi] {
            fields.push(FieldDiff { field: "parallel_runs".to_owned(), change: DiffChange::Removed, before: json!(b_run), after: Value::Null });
        }
    }
    for (ai, a_run) in after.iter().enumerate() {
        if !used_after[ai] {
            fields.push(FieldDiff { field: "parallel_runs".to_owned(), change: DiffChange::Added, before: Value::Null, after: json!(a_run) });
        }
    }
}

/// Compare all net classes across the two documents, emitting at most one entry per class in
/// ascending canonical ID order.
fn diff_classes(before: &[ClassRules], after: &[ClassRules], class_map: &ClassMap) -> Vec<DiffEntry> {
    let mut after_by_ref: BTreeMap<ClassRef, &ClassRules> = after.iter().map(|class| (class_map.after_ref(class.id), class)).collect();
    let mut entries = Vec::new();
    for b_class in before {
        match after_by_ref.remove(&class_map.before_ref(b_class.id)) {
            Some(a_class) => {
                if let Some(entry) = diff_class(b_class, a_class, class_map) {
                    entries.push(entry);
                }
            }
            None => entries.push(DiffEntry {
                section: Section::NetClasses,
                name: Some(b_class.name.clone()),
                id: b_class.id,
                change: DiffChange::Removed,
                before: json!(b_class),
                after: Value::Null,
                fields: Vec::new(),
            }),
        }
    }
    for a_class in after_by_ref.into_values() {
        entries.push(DiffEntry {
            section: Section::NetClasses,
            name: Some(a_class.name.clone()),
            id: a_class.id,
            change: DiffChange::Added,
            before: Value::Null,
            after: json!(a_class),
            fields: Vec::new(),
        });
    }
    entries.sort_by_key(|entry| entry.id);
    entries
}

/// Compare two matched net classes field by field.
fn diff_class(before: &ClassRules, after: &ClassRules, class_map: &ClassMap) -> Option<DiffEntry> {
    let mut fields = Vec::new();
    if before.name != after.name {
        fields.push(FieldDiff { field: "name".to_owned(), change: DiffChange::Changed, before: json!(before.name), after: json!(after.name) });
    }
    for property in Property::ALL {
        let (b, a) = (before.rules.get(&property).copied(), after.rules.get(&property).copied());
        if let Some(diff) = diff_optional(property.as_str(), b, a) {
            fields.push(diff);
        }
    }
    let before_clearances: BTreeMap<ClassRef, i64> = before.clearance_to.iter().map(|(&id, &value)| (class_map.before_ref(id), value)).collect();
    let after_clearances: BTreeMap<ClassRef, i64> = after.clearance_to.iter().map(|(&id, &value)| (class_map.after_ref(id), value)).collect();
    let others: BTreeSet<ClassRef> = before_clearances.keys().chain(after_clearances.keys()).copied().collect();
    for other in others {
        let (b, a) = (before_clearances.get(&other).copied(), after_clearances.get(&other).copied());
        if let Some(diff) = diff_optional(&format!("clearance_to.{}", other.id()), b, a) {
            fields.push(diff);
        }
    }
    if before.thermal != after.thermal {
        fields.push(FieldDiff {
            field: "thermal".to_owned(),
            change: DiffChange::Changed,
            before: json!(before.thermal),
            after: json!(after.thermal),
        });
    }
    if fields.is_empty() {
        None
    } else {
        Some(DiffEntry {
            section: Section::NetClasses,
            name: Some(before.name.clone()),
            id: before.id,
            change: DiffChange::Changed,
            before: json!(before),
            after: json!(after),
            fields,
        })
    }
}

/// Compare all scoped design rules across the two documents, emitting at most one entry per rule
/// in ascending ID order.
fn diff_scoped_rules(before: &[ScopedRule], after: &[ScopedRule], before_board: Uuid, after_board: Uuid, class_map: &ClassMap) -> Vec<DiffEntry> {
    let mut after_by_id: BTreeMap<Uuid, &ScopedRule> = after.iter().map(|rule| (rule.id, rule)).collect();
    let mut entries = Vec::new();
    for b_rule in before {
        match after_by_id.remove(&b_rule.id) {
            Some(a_rule) => {
                if let Some(entry) = diff_scoped_rule(b_rule, a_rule, before_board, after_board, class_map) {
                    entries.push(entry);
                }
            }
            None => entries.push(DiffEntry {
                section: Section::ScopedRules,
                name: Some(b_rule.name.clone()),
                id: b_rule.id,
                change: DiffChange::Removed,
                before: json!(b_rule),
                after: Value::Null,
                fields: Vec::new(),
            }),
        }
    }
    for a_rule in after_by_id.into_values() {
        entries.push(DiffEntry {
            section: Section::ScopedRules,
            name: Some(a_rule.name.clone()),
            id: a_rule.id,
            change: DiffChange::Added,
            before: Value::Null,
            after: json!(a_rule),
            fields: Vec::new(),
        });
    }
    entries.sort_by_key(|entry| entry.id);
    entries
}

/// Canonical board reference for scope comparison: distinguishes a document's own `source_board`
/// from any foreign board UUID without colliding if one document's source board appears literally
/// as a foreign board in the other.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum BoardRef {
    Source,
    Other(Uuid),
}

fn canonical_boards(boards: Option<&[Uuid]>, source_board: Uuid) -> Option<BTreeSet<BoardRef>> {
    boards.map(|ids| ids.iter().map(|&id| if id == source_board { BoardRef::Source } else { BoardRef::Other(id) }).collect())
}

fn same_scope(before: &Scope, after: &Scope, before_board: Uuid, after_board: Uuid, class_map: &ClassMap) -> bool {
    let boards_match = canonical_boards(before.boards.as_deref(), before_board) == canonical_boards(after.boards.as_deref(), after_board);
    let before_classes = before.net_classes.as_deref().map(|ids| ids.iter().map(|&id| class_map.before_ref(id)).collect::<BTreeSet<_>>());
    let after_classes = after.net_classes.as_deref().map(|ids| ids.iter().map(|&id| class_map.after_ref(id)).collect::<BTreeSet<_>>());
    boards_match && before_classes == after_classes && before.nets == after.nets
}

/// Compare two matched scoped design rules field by field.
fn diff_scoped_rule(before: &ScopedRule, after: &ScopedRule, before_board: Uuid, after_board: Uuid, class_map: &ClassMap) -> Option<DiffEntry> {
    let mut fields = Vec::new();
    if before.name != after.name {
        fields.push(FieldDiff { field: "name".to_owned(), change: DiffChange::Changed, before: json!(before.name), after: json!(after.name) });
    }
    if before.kind != after.kind {
        fields.push(FieldDiff { field: "kind".to_owned(), change: DiffChange::Changed, before: json!(before.kind), after: json!(after.kind) });
    }
    if !same_scope(&before.scope, &after.scope, before_board, after_board, class_map) {
        fields.push(FieldDiff { field: "scope".to_owned(), change: DiffChange::Changed, before: json!(before.scope), after: json!(after.scope) });
    }
    if before.value_nm != after.value_nm {
        fields.push(FieldDiff {
            field: "value_nm".to_owned(),
            change: DiffChange::Changed,
            before: json!(before.value_nm),
            after: json!(after.value_nm),
        });
    }
    if before.priority != after.priority {
        fields.push(FieldDiff {
            field: "priority".to_owned(),
            change: DiffChange::Changed,
            before: json!(before.priority),
            after: json!(after.priority),
        });
    }
    if before.enabled != after.enabled {
        fields.push(FieldDiff {
            field: "enabled".to_owned(),
            change: DiffChange::Changed,
            before: json!(before.enabled),
            after: json!(after.enabled),
        });
    }
    if fields.is_empty() {
        None
    } else {
        Some(DiffEntry {
            section: Section::ScopedRules,
            name: Some(before.name.clone()),
            id: before.id,
            change: DiffChange::Changed,
            before: json!(before),
            after: json!(after),
            fields,
        })
    }
}
