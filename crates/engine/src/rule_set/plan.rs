//! Compare a rule set with a project: match the records, translate the references, combine the
//! values and prepare the changed project. Nothing here changes the open project.

use super::{
    BoardRules, ClassMembership, ClassRules, RuleSet, ScopedRule,
    merge::{self, Change, Recorder, Row, Section},
};
use crate::{
    Project,
    board::{rules::ParallelRun, view::BoardTarget},
    design_rules::{self, Rule, Scope},
    net_classes::{self, Catalog, Clearances, Definition},
    nets::{ClassBinding, Registry, State},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// What an import may do beyond adding and changing records.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Options {
    /// Remove classes and scoped rules the file does not have, in the sections the file has. A
    /// scoped rule that limits something also needs `apply_looser_limits`.
    pub remove_missing: bool,
    /// Apply limits that are looser than the project's instead of keeping the project's.
    pub apply_looser_limits: bool,
}

/// How a record of the file found its place in the project.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MappedBy {
    /// The file's source board stands for the board imported into.
    Board,
    /// The project has a record with this ID.
    Id,
    /// The only class with this name on each side.
    Name,
    /// The project has no such record, so it is added with the file's ID.
    Added,
}

/// The project ID one ID of the file stands for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MappingEntry {
    /// The record's name in the file; null for the board.
    pub name: Option<String>,
    /// The ID in the file.
    pub file: Uuid,
    /// The ID in the project.
    pub project: Uuid,
    /// How the two were matched.
    pub by: MappedBy,
}

/// What every ID of the file stands for in the project. Records without a match are left out and
/// listed as unresolved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Mapping {
    /// The one board.
    pub board: MappingEntry,
    /// Net classes in file order.
    pub net_classes: Vec<MappingEntry>,
    /// Scoped rules in file order.
    pub scoped_rules: Vec<MappingEntry>,
}

/// A reference or a class that cannot be matched. One is enough to stop an import.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Unresolved {
    /// The section of the record in the file.
    pub section: Section,
    /// The name of the record that holds the reference; null for the board.
    pub name: Option<String>,
    /// The field that holds the reference.
    pub field: &'static str,
    /// The ID in the file that has no match.
    pub reference: Uuid,
    /// What is wrong.
    pub message: String,
}

/// The complete comparison of a file with a project.
pub(super) struct Plan {
    /// What each ID in the file stands for.
    pub mapping: Mapping,
    /// Every difference, by section.
    pub rows: Vec<Row>,
    /// References without a match.
    pub unresolved: Vec<Unresolved>,
    /// Reasons the combined rules cannot be saved.
    pub errors: Vec<String>,
    /// The changed project, or `None` when nothing changes or the import is refused.
    pub candidate: Option<Project>,
}

impl Plan {
    /// Whether anything stops the import.
    pub fn refused(&self) -> bool {
        !self.unresolved.is_empty() || !self.errors.is_empty()
    }
}

/// Compare `set` with the rules of `target` and its project. `board_rule_id` identifies the board
/// record if the board has none yet.
pub(super) fn plan(project: &Project, target: BoardTarget, set: &RuleSet, options: Options, board_rule_id: Uuid) -> Plan {
    plan_with_memberships(project, target, set, None, options, board_rule_id)
}

/// Compare `set` and optional active `class_memberships` with the rules and net registry of
/// `target` and its project.
pub(super) fn plan_with_memberships(
    project: &Project,
    target: BoardTarget,
    set: &RuleSet,
    class_memberships: Option<&[ClassMembership]>,
    options: Options,
    board_rule_id: Uuid,
) -> Plan {
    let catalog = project.net_classes();
    let mut unresolved = Vec::new();
    let file_classes = set.net_classes.as_deref().unwrap_or_default();
    let matched = match_classes(&catalog.definitions, file_classes, &mut unresolved);
    let mut references = References {
        project,
        source_board: set.source_board,
        target_board: target.board,
        in_file: file_classes.iter().map(|class| class.id).collect(),
        matched: matched.iter().map(|entry| (entry.file, entry.project)).collect(),
        catalog,
        unresolved,
    };
    // Translate every reference before any value is compared, so records are compared in the
    // project's own IDs.
    let classes: Vec<ClassRules> = file_classes.iter().filter_map(|class| references.class(class)).collect();
    let rules: Option<Vec<ScopedRule>> = set.scoped_rules.as_ref().map(|rules| rules.iter().map(|rule| references.rule(rule)).collect());
    let board: Option<BoardRules> = set.board.as_ref().map(|board| references.board(board));
    let memberships: Option<BTreeMap<Uuid, BTreeSet<Uuid>>> = class_memberships.map(|entries| references.memberships(entries));
    let unresolved = references.unresolved;

    let mut rows = Vec::new();
    let mut errors = Vec::new();
    let loosen = options.apply_looser_limits;
    let next_board = board.as_ref().map(|file| {
        let record = Recorder { rows: &mut rows, section: Section::Board, name: None, id: target.board, loosen };
        merge::board(record, project.board.rules.as_ref(), file)
    });
    // A class whose name is ambiguous is undecided rather than missing from the file.
    let undecided: BTreeSet<&str> =
        unresolved.iter().filter(|entry| entry.field == CLASS_NAME_FIELD).filter_map(|entry| entry.name.as_deref()).collect();
    let remove_classes = options.remove_missing && set.net_classes.is_some();
    let next_classes =
        merge_classes(&catalog.definitions, &classes, &mut rows, loosen, |class| remove_classes && !undecided.contains(class.name.as_str()));
    let next_rules = rules.as_deref().map(|rules| merge_rules(project.design_rules(), rules, &mut rows, loosen, options.remove_missing));
    let next_memberships = memberships.as_ref().and_then(|proposed| merge_memberships(project, proposed, &mut rows, loosen, options.remove_missing));

    let mapping = Mapping {
        board: MappingEntry { name: None, file: set.source_board, project: target.board, by: MappedBy::Board },
        net_classes: matched,
        scoped_rules: map_rules(project.design_rules(), set.scoped_rules.as_deref().unwrap_or_default()),
    };
    let next_classes = next_classes.map_err(|error| errors.push(error)).ok();
    let next_rules = next_rules.transpose().map_err(|error| errors.push(error)).ok();
    let mut candidate = None;
    if unresolved.is_empty()
        && let (Some(classes), Some(rules)) = (next_classes, next_rules)
    {
        let next = Next { classes, rules, board: next_board, memberships: next_memberships };
        errors.extend(next.removed_classes_in_use(project));
        errors.extend(next.invalid_values());
        if errors.is_empty() {
            match next.apply(project, board_rule_id) {
                Ok(changed) => candidate = changed,
                Err(error) => errors.push(error),
            }
        }
    }
    Plan { mapping, rows, unresolved, errors, candidate }
}

/// The field an ambiguous class is reported under.
const CLASS_NAME_FIELD: &str = "name";

/// Match each class of the file by ID, then by name when the file and the project each have
/// exactly one class of that name. A class with no match is added. When the name fits a free
/// class but is not unique on both sides, the class is unresolved instead of guessed.
fn match_classes(current: &[Definition], file: &[ClassRules], unresolved: &mut Vec<Unresolved>) -> Vec<MappingEntry> {
    let known: BTreeSet<Uuid> = current.iter().map(|class| class.id).collect();
    let by_id: BTreeSet<Uuid> = file.iter().map(|class| class.id).filter(|id| known.contains(id)).collect();
    let mut entries = Vec::with_capacity(file.len());
    for class in file {
        let entry = |project: Uuid, by: MappedBy| MappingEntry { name: Some(class.name.clone()), file: class.id, project, by };
        if by_id.contains(&class.id) {
            entries.push(entry(class.id, MappedBy::Id));
            continue;
        }
        let in_project: Vec<_> = current.iter().filter(|other| other.name == class.name).collect();
        let free = in_project.iter().filter(|other| !by_id.contains(&other.id)).count();
        let in_file = file.iter().filter(|other| other.name == class.name).count();
        match in_project.as_slice() {
            _ if free == 0 => entries.push(entry(class.id, MappedBy::Added)),
            [only] if in_file == 1 => entries.push(entry(only.id, MappedBy::Name)),
            _ => unresolved.push(Unresolved {
                section: Section::NetClasses,
                name: Some(class.name.clone()),
                field: CLASS_NAME_FIELD,
                reference: class.id,
                message: format!(
                    "Net class \"{}\" can't be matched by name: the file has {in_file} and the project {} with that name.",
                    class.name,
                    in_project.len()
                ),
            }),
        }
    }
    entries
}

/// List where each rule of the file goes. Rules match by ID only.
fn map_rules(current: &[Arc<Rule>], file: &[ScopedRule]) -> Vec<MappingEntry> {
    let known: BTreeSet<Uuid> = current.iter().map(|rule| rule.id).collect();
    file.iter()
        .map(|rule| MappingEntry {
            name: Some(rule.name.clone()),
            file: rule.id,
            project: rule.id,
            by: if known.contains(&rule.id) { MappedBy::Id } else { MappedBy::Added },
        })
        .collect()
}

/// Translates the file's IDs to the project's and collects the ones without a match.
struct References<'a> {
    project: &'a Project,
    source_board: Uuid,
    target_board: Uuid,
    /// Classes the file lists, matched or not.
    in_file: BTreeSet<Uuid>,
    /// Classes of the file and what they stand for.
    matched: BTreeMap<Uuid, Uuid>,
    catalog: &'a Catalog,
    unresolved: Vec<Unresolved>,
}

impl References<'_> {
    /// The project's class for a class ID of the file. A class the file does not list can only be
    /// the project's class with the same ID.
    fn class_id(&self, id: Uuid) -> Option<Uuid> {
        match self.matched.get(&id) {
            Some(project) => Some(*project),
            None if self.in_file.contains(&id) => None,
            None => self.catalog.get(id).map(|class| class.id),
        }
    }

    /// Translate one class reference, or note that it has no match.
    fn reference(&mut self, id: Uuid, section: Section, name: Option<&str>, field: &'static str) -> Option<Uuid> {
        let found = self.class_id(id);
        if found.is_none() {
            let holder = name.map_or_else(|| "The board's rules name".to_owned(), |name| format!("\"{name}\" names"));
            self.unresolved.push(Unresolved {
                section,
                name: name.map(str::to_owned),
                field,
                reference: id,
                message: format!("{holder} net class {id}, which has no match."),
            });
        }
        found
    }

    /// Translate a class and its spacing to other classes, or `None` if the class has no match.
    /// Two entries that come to name one class keep the larger spacing.
    fn class(&mut self, class: &ClassRules) -> Option<ClassRules> {
        let mut clearance_to = Clearances::new();
        for (&other, &value) in &class.clearance_to {
            if let Some(other) = self.reference(other, Section::NetClasses, Some(&class.name), "clearance_to") {
                let entry = clearance_to.entry(other).or_insert(value);
                *entry = value.max(*entry);
            }
        }
        let id = self.class_id(class.id)?;
        Some(ClassRules { id, clearance_to, ..class.clone() })
    }

    /// Translate a rule's scope. Only the file's source board is a known board.
    fn rule(&mut self, rule: &ScopedRule) -> ScopedRule {
        let boards = rule.scope.boards.as_ref().map(|boards| {
            let mut translated = Vec::with_capacity(boards.len());
            for &board in boards {
                if board == self.source_board {
                    translated.push(self.target_board);
                } else {
                    self.unresolved.push(Unresolved {
                        section: Section::ScopedRules,
                        name: Some(rule.name.clone()),
                        field: "scope.boards",
                        reference: board,
                        message: format!("\"{}\" names board {board}, which is not the board the file came from.", rule.name),
                    });
                }
            }
            translated
        });
        let net_classes = rule.scope.net_classes.as_ref().map(|classes| {
            classes.iter().filter_map(|&class| self.reference(class, Section::ScopedRules, Some(&rule.name), "scope.net_classes")).collect()
        });
        // Unlike boards and classes, nets are never remapped by position or name.
        for &net in rule.scope.nets.iter().flatten() {
            let record = self.project.net_registry.canonical_record(net);
            if !record.is_some_and(|record| matches!(record.state, crate::nets::State::Active {})) {
                self.unresolved.push(Unresolved {
                    section: Section::ScopedRules,
                    name: Some(rule.name.clone()),
                    field: "scope.nets",
                    reference: net,
                    message: format!("Design rule \"{}\" needs net {net}, which is missing or inactive in this project.", rule.name),
                });
            }
        }
        let mut scope = Scope { boards, net_classes, nets: rule.scope.nets.clone() };
        scope.normalize();
        ScopedRule { scope, ..rule.clone() }
    }

    /// Translate the classes of the parallel run limits; null still means any net.
    fn board(&mut self, board: &BoardRules) -> BoardRules {
        let mut parallel_runs = Vec::with_capacity(board.parallel_runs.len());
        for run in &board.parallel_runs {
            let translated = run.classes.map(|class| match class {
                Some(class) => self.reference(class, Section::Board, None, "parallel_runs").map(Some),
                None => Some(None),
            });
            // A limit with an unknown class must not become a limit on any net.
            if let [Some(first), Some(second)] = translated {
                parallel_runs.push(ParallelRun { classes: [first, second], ..*run });
            }
        }
        BoardRules { parallel_runs, ..board.clone() }
    }

    /// Translate class IDs in membership rows and verify each net is active in this project.
    fn memberships(&mut self, entries: &[ClassMembership]) -> BTreeMap<Uuid, BTreeSet<Uuid>> {
        let mut translated: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
        for entry in entries {
            let record = self.project.net_registry.canonical_record(entry.net);
            let active = record.is_some_and(|record| matches!(record.state, State::Active {}));
            if !active {
                self.unresolved.push(Unresolved {
                    section: Section::ClassMemberships,
                    name: None,
                    field: "net",
                    reference: entry.net,
                    message: format!("Class membership needs net {}, which is missing or inactive in this project.", entry.net),
                });
            }
            let class = self.class_id(entry.class);
            if class.is_none() {
                self.unresolved.push(Unresolved {
                    section: Section::ClassMemberships,
                    name: None,
                    field: "class",
                    reference: entry.class,
                    message: format!("Class membership for net {} names net class {}, which has no match.", entry.net, entry.class),
                });
            }
            if active && let Some(class) = class {
                translated.entry(entry.net).or_default().insert(class);
            }
        }
        translated
    }
}

/// Combine the class lists: matched classes are merged, the others stay or are removed as
/// `remove` decides, and new ones are added. The result is in ascending ID order.
pub(super) fn merge_classes(
    current: &[Definition],
    file: &[ClassRules],
    rows: &mut Vec<Row>,
    loosen: bool,
    remove: impl Fn(&Definition) -> bool,
) -> Result<Vec<Definition>, String> {
    let mut proposed: BTreeMap<Uuid, &ClassRules> = file.iter().map(|class| (class.id, class)).collect();
    let mut next = Vec::with_capacity(current.len().max(file.len()));
    for class in current {
        let mut record = Recorder { rows: &mut *rows, section: Section::NetClasses, name: Some(&class.name), id: class.id, loosen };
        match proposed.remove(&class.id) {
            Some(file) => next.push(merge::class(record, class, file)?),
            None if remove(class) => record.push(Change::Removed, None, json!(ClassRules::of(class)), Value::Null, None),
            None => next.push(class.clone()),
        }
    }
    for class in proposed.into_values() {
        let mut record = Recorder { rows: &mut *rows, section: Section::NetClasses, name: Some(&class.name), id: class.id, loosen };
        record.push(Change::Added, None, Value::Null, json!(class), None);
        next.push(class.definition());
    }
    next.sort_by_key(|class| class.id);
    Ok(next)
}

/// Combine the scoped rule lists as [`merge_classes`] combines classes, except that a missing rule
/// that limits something is removed only with `loosen`.
pub(super) fn merge_rules(
    current: &[Arc<Rule>],
    file: &[ScopedRule],
    rows: &mut Vec<Row>,
    loosen: bool,
    remove_missing: bool,
) -> Result<Vec<Arc<Rule>>, String> {
    let mut proposed: BTreeMap<Uuid, &ScopedRule> = file.iter().map(|rule| (rule.id, rule)).collect();
    let mut next = Vec::with_capacity(current.len().max(file.len()));
    for rule in current {
        let record = Recorder { rows: &mut *rows, section: Section::ScopedRules, name: Some(&rule.name), id: rule.id, loosen };
        match proposed.remove(&rule.id) {
            Some(file) => next.push(Arc::new(merge::rule(record, rule, file)?)),
            None => {
                if !remove_missing || merge::keep_missing_rule(record, rule) {
                    next.push(Arc::clone(rule));
                }
            }
        }
    }
    for rule in proposed.into_values() {
        let mut record = Recorder { rows: &mut *rows, section: Section::ScopedRules, name: Some(&rule.name), id: rule.id, loosen };
        record.push(Change::Added, None, Value::Null, json!(rule), None);
        next.push(Arc::new(Rule::from_draft(rule.id, 1, rule.draft())));
    }
    next.sort_by_key(|rule| rule.id);
    Ok(next)
}

/// Whether `class_id` currently enforces any hard limit in `project`, either directly on the
/// class, via an incoming class-to-class clearance, via an active limiting scoped rule, or via a
/// board parallel-run limit.
fn class_enforces_limit(project: &Project, class_id: Uuid) -> bool {
    let catalog = project.net_classes();
    let own =
        catalog.get(class_id).is_some_and(|class| class.rules.keys().any(|property| !property.is_preference()) || !class.clearance_to.is_empty());
    let incoming_clearance = catalog.definitions.iter().any(|other| other.clearance_to.contains_key(&class_id));
    let scoped = project
        .design_rules()
        .iter()
        .any(|rule| !rule.kind.is_preference() && (rule.enabled.live || rule.enabled.full) && rule.scope.names_class(class_id));
    let parallel =
        project.board.rules.as_ref().is_some_and(|settings| settings.parallel_runs.iter().any(|run| run.classes.contains(&Some(class_id))));
    own || incoming_clearance || scoped || parallel
}

/// Combine active net-class memberships with the project's net registry. Existing bindings retain
/// their original assigning net IDs. Missing memberships are removed only when `remove_missing` is
/// set, and removing a membership in a class that enforces a hard limit also requires `loosen`.
fn merge_memberships(
    project: &Project,
    proposed: &BTreeMap<Uuid, BTreeSet<Uuid>>,
    rows: &mut Vec<Row>,
    loosen: bool,
    remove_missing: bool,
) -> Option<Registry> {
    let mut registry = (*project.net_registry).clone();
    let mut changed = false;
    let empty = BTreeSet::new();
    for record in Arc::make_mut(&mut registry.records).iter_mut() {
        if !matches!(record.state, State::Active {}) {
            continue;
        }
        let current: BTreeSet<Uuid> = record.class_bindings.iter().map(|binding| binding.class).collect();
        let wanted = proposed.get(&record.id).unwrap_or(&empty);
        let mut final_classes = current.clone();
        let mut recorder = Recorder { rows: &mut *rows, section: Section::ClassMemberships, name: None, id: record.id, loosen };

        for &class_id in wanted.difference(&current) {
            final_classes.insert(class_id);
            let field = class_id.to_string();
            recorder.push(Change::Added, Some(&field), Value::Null, json!(class_id), None);
        }
        if remove_missing {
            for &class_id in current.difference(wanted) {
                let limits = class_enforces_limit(project, class_id);
                let field = class_id.to_string();
                if limits && !loosen {
                    recorder.push(
                        Change::Kept,
                        Some(&field),
                        json!(class_id),
                        json!(class_id),
                        Some("The file does not list this class membership.".into()),
                    );
                } else {
                    final_classes.remove(&class_id);
                    let reason = limits.then(|| "The file does not list this class membership.".to_owned());
                    recorder.push(Change::Removed, Some(&field), json!(class_id), Value::Null, reason);
                }
            }
        }
        if final_classes != current {
            changed = true;
            let net_id = record.id;
            record.class_bindings.retain(|binding| final_classes.contains(&binding.class));
            record.class_bindings.extend(final_classes.difference(&current).map(|&class| ClassBinding { class, origin: net_id }));
            record.class_bindings.sort();
        }
    }
    changed.then_some(registry)
}

/// The combined rules, before they are checked against the project.
pub(super) struct Next {
    pub(super) classes: Vec<Definition>,
    /// `None` leaves the project's scoped rules alone.
    pub(super) rules: Option<Vec<Arc<Rule>>>,
    /// `None` leaves the board's rules alone.
    pub(super) board: Option<BoardRules>,
    /// `None` leaves the project's net-class memberships alone.
    pub(super) memberships: Option<Registry>,
}

impl Next {
    /// One message for each removed class that nets, remaining rules or schematic directives still
    /// use, naming both.
    pub(super) fn removed_classes_in_use(&self, project: &Project) -> Vec<String> {
        let remaining: BTreeSet<Uuid> = self.classes.iter().map(|class| class.id).collect();
        let rules = self.rules.as_deref().unwrap_or(project.design_rules());
        let registry = self.memberships.as_ref().unwrap_or(&project.net_registry);
        let runs = match (&self.board, &project.board.rules) {
            (Some(board), _) => board.parallel_runs.as_slice(),
            (None, Some(saved)) => saved.parallel_runs.as_slice(),
            (None, None) => &[],
        };
        let mut messages = Vec::new();
        for class in project.net_classes().definitions.iter().filter(|class| !remaining.contains(&class.id)) {
            let mut users = Vec::new();
            let nets = registry.records.iter().filter(|net| net.class_bindings.iter().any(|binding| binding.class == class.id)).count();
            if nets > 0 {
                users.push(format!("{nets} net{}", if nets == 1 { "" } else { "s" }));
            }
            users.extend(
                self.classes.iter().filter(|other| other.clearance_to.contains_key(&class.id)).map(|other| format!("net class \"{}\"", other.name)),
            );
            users.extend(rules.iter().filter(|rule| rule.scope.names_class(class.id)).map(|rule| format!("design rule \"{}\"", rule.name)));
            users.extend(
                project
                    .schematic_directives()
                    .iter()
                    .filter(|directive| directive.entries.contains(&crate::directives::Entry::Class { class: class.id }))
                    .map(|directive| format!("schematic directive {}", directive.id)),
            );
            if runs.iter().any(|run| run.classes.contains(&Some(class.id))) {
                users.push("a parallel run limit of the board".into());
            }
            if !users.is_empty() {
                messages.push(format!("Net class \"{}\" can't be removed. It is still used by {}.", class.name, users.join(", ")));
            }
        }
        messages
    }

    /// Check the combined values of the board and of each class. Kept limits can contradict the
    /// file's other values; nothing is adjusted to make them fit.
    pub(super) fn invalid_values(&self) -> Vec<String> {
        let board =
            self.board.as_ref().and_then(|board| board.validate().err()).map(|error| format!("The combined board rules are not valid: {error}"));
        let classes = self.classes.iter().filter_map(|class| {
            net_classes::validate_rules(&class.rules).err().map(|error| format!("The combined net class \"{}\" is not valid: {error}", class.name))
        });
        board.into_iter().chain(classes).collect()
    }

    /// Put the combined rules into a copy of `project` and run the checks of a saved project.
    /// Returns `None` when every record stays as it is.
    pub(super) fn apply(self, project: &Project, board_rule_id: Uuid) -> Result<Option<Project>, String> {
        let mut saved_classes = project.net_classes().definitions.clone();
        saved_classes.sort_by_key(|class| class.id);
        let classes = (self.classes != saved_classes).then_some(self.classes);
        let rules = self.rules.filter(|rules| rules.as_slice() != project.design_rules());
        let saved = project.board.rules.as_ref();
        let board = self.board.map(|board| board.settings(saved.map_or(board_rule_id, |saved| saved.id))).filter(|next| saved != Some(next));
        let memberships = self.memberships;
        if classes.is_none() && rules.is_none() && board.is_none() && memberships.is_none() {
            return Ok(None);
        }
        let mut candidate = project.clone();
        // Saved classes, scoped rules and class bindings need the current project layout.
        if classes.is_some() || rules.is_some() || memberships.is_some() {
            candidate.prepare_storage_metadata()?;
        }
        if let Some(definitions) = classes {
            let mut catalog = Catalog { definitions, ..Catalog::default() };
            catalog.format = catalog.content_format().into();
            candidate.net_classes = Arc::new(catalog);
        }
        if let Some(rules) = rules {
            candidate.design_rules = Arc::new(rules);
        }
        if let Some(settings) = board {
            settings.validate()?;
            Arc::make_mut(&mut candidate.board).rules = Some(settings);
        }
        let memberships_changed = memberships.is_some();
        if let Some(registry) = memberships {
            candidate.net_registry = Arc::new(registry);
        }
        // Check every record again, changed or not: a class can lose or gain users in any section.
        candidate.net_classes.validate()?;
        design_rules::validate(&candidate, &candidate.design_rules)?;
        crate::directives::validate(&candidate, candidate.schematic_directives())?;
        let runs = candidate.board.rules.iter().flat_map(|settings| &settings.parallel_runs);
        if let Some(missing) = runs.flat_map(|run| run.classes).flatten().find(|class| candidate.net_classes.get(*class).is_none()) {
            return Err(format!("A parallel run limit names an unknown net class {missing}."));
        }
        if memberships_changed {
            candidate.net_registry.validate(&candidate)?;
        } else if candidate.net_registry.has_class_bindings() {
            candidate.net_registry.validate_after_catalog_edit(project, &candidate)?;
        }
        Ok(Some(candidate))
    }
}
