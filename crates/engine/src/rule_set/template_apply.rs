//! Apply a [`RuleTemplate`] to a board by explicit destination reference, with a read-only change
//! preview, per-rule diff, and deterministic acceptance digest.
//!
//! Templates carry zero-based local slots instead of object names or project UUIDs. Every class,
//! net, scoped-rule, and extra-board slot must be bound explicitly through [`TemplateBindings`]
//! (either to an existing project UUID or, for net classes and scoped rules, to
//! `{"create": "<Name>"}`). Slots are never matched by name or position, and existing records keep
//! their display names and authored electrical intent.

use super::{
    BoardRules, ClassRules, DiffChange, DiffSummary, FieldDiff, MAX_BYTES, MAX_RULES, RuleTemplate, ScopedRule, TEMPLATE_FORMAT, check_json_shape,
    diff::diff_by_id,
    merge::{self, Change, Recorder, Row, Section},
    plan::{Next, Options, merge_classes, merge_rules},
    template::{Board, Class, Run, Scoped, Selectors},
    write_document,
};
use crate::{
    Project,
    board::{rules::ParallelRun, view::BoardTarget},
    design_rules::{MAX_SCOPE_IDS, Scope},
    named_catalog,
    net_classes::{self, Clearances},
    nets::{self, State},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Explicit destination target for a template net-class or scoped-rule slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlotTarget {
    /// Update an existing project record identified by its stable UUID.
    Existing(Uuid),
    /// Create a new project record with this validated display name.
    Create(String),
}

impl Serialize for SlotTarget {
    /// Serialize an existing target as a UUID string and a new target as `{"create": "<name>"}`.
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Existing(id) => id.serialize(serializer),
            Self::Create(name) => {
                #[derive(Serialize)]
                struct CreateRef<'a> {
                    create: &'a str,
                }
                CreateRef { create: name }.serialize(serializer)
            }
        }
    }
}

impl<'de> Deserialize<'de> for SlotTarget {
    /// Accept either a non-nil UUID string or a single-key object `{"create": "<name>"}`.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = SlotTarget;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a non-nil UUID string or {\"create\": \"<name>\"}")
            }

            /// Accept a non-nil UUID string as [`SlotTarget::Existing`]. Reject malformed UUIDs
            /// and the nil UUID.
            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                let id = Uuid::parse_str(value).map_err(|_| E::custom(format!("Invalid target UUID \"{value}\".")))?;
                if id.is_nil() {
                    return Err(E::custom("Target UUID must not be nil."));
                }
                Ok(SlotTarget::Existing(id))
            }

            /// Accept a single-key object `{"create": "<name>"}` as [`SlotTarget::Create`].
            /// Reject unknown fields, duplicate `create` fields, and maps missing `create`.
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut create: Option<String> = None;
                while let Some(key) = map.next_key::<String>()? {
                    if key != "create" {
                        return Err(serde::de::Error::unknown_field(&key, &["create"]));
                    }
                    if create.is_some() {
                        return Err(serde::de::Error::duplicate_field("create"));
                    }
                    create = Some(map.next_value()?);
                }
                let name = create.ok_or_else(|| serde::de::Error::missing_field("create"))?;
                Ok(SlotTarget::Create(name))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// Parse a canonical zero-based decimal slot key (rejecting leading zeros, signs, and duplicates).
fn parse_slot_key<E: serde::de::Error>(key: &str) -> Result<usize, E> {
    let slot = key.parse::<usize>().map_err(|_| E::custom(format!("Invalid template slot \"{key}\".")))?;
    if key != slot.to_string() {
        return Err(E::custom(format!("Template slot \"{key}\" must be a canonical zero-based integer.")));
    }
    Ok(slot)
}

/// Deserialize a map from canonical zero-based slots to non-nil UUIDs.
fn unique_slot_uuids<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<usize, Uuid>, D::Error> {
    struct Visitor;
    impl<'de> serde::de::Visitor<'de> for Visitor {
        type Value = BTreeMap<usize, Uuid>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a map of canonical zero-based slots to non-nil UUIDs")
        }

        /// Accept a map of canonical zero-based decimal slot keys to non-nil UUID strings. Reject
        /// non-canonical or invalid slot keys, malformed or nil UUIDs, and duplicate slots.
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut result = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<String, String>()? {
                let slot = parse_slot_key(&key)?;
                let id = Uuid::parse_str(&value).map_err(|_| serde::de::Error::custom(format!("Invalid UUID \"{value}\" for slot {slot}.")))?;
                if id.is_nil() {
                    return Err(serde::de::Error::custom(format!("Slot {slot} must not bind to the nil UUID.")));
                }
                if result.insert(slot, id).is_some() {
                    return Err(serde::de::Error::custom(format!("Duplicate binding for slot {slot}.")));
                }
            }
            Ok(result)
        }
    }
    deserializer.deserialize_map(Visitor)
}

/// Deserialize a map from canonical zero-based slots to [`SlotTarget`] references.
fn unique_slot_targets<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<usize, SlotTarget>, D::Error> {
    struct Visitor;
    impl<'de> serde::de::Visitor<'de> for Visitor {
        type Value = BTreeMap<usize, SlotTarget>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a map of canonical zero-based slots to UUIDs or {\"create\": \"<name>\"}")
        }

        /// Accept a map of canonical zero-based decimal slot keys to [`SlotTarget`] values. Reject
        /// non-canonical or invalid slot keys, invalid target values, and duplicate slots.
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut result = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<String, SlotTarget>()? {
                let slot = parse_slot_key(&key)?;
                if result.insert(slot, value).is_some() {
                    return Err(serde::de::Error::custom(format!("Duplicate binding for slot {slot}.")));
                }
            }
            Ok(result)
        }
    }
    deserializer.deserialize_map(Visitor)
}

/// Explicit mapping from a [`RuleTemplate`]'s zero-based local slots to destination project
/// records. Every referenced slot must be bound explicitly; board slot `0` defaults to the
/// addressed board when omitted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateBindings {
    /// Board slot bindings (`slot -> board UUID`). Slot `0` defaults to the addressed board.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "unique_slot_uuids")]
    pub boards: BTreeMap<usize, Uuid>,
    /// Net class slot bindings (`slot -> existing class UUID or {"create": "<name>"}`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "unique_slot_targets")]
    pub net_classes: BTreeMap<usize, SlotTarget>,
    /// Active net slot bindings (`slot -> active persistent net UUID`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "unique_slot_uuids")]
    pub nets: BTreeMap<usize, Uuid>,
    /// Scoped rule slot bindings (`slot -> existing rule UUID or {"create": "<name>"}`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "unique_slot_targets")]
    pub scoped_rules: BTreeMap<usize, SlotTarget>,
}

impl TemplateBindings {
    /// Decode and validate a bindings JSON document, enforcing the 1 MiB limit, duplicate-key
    /// rejection, slot count caps, non-nil UUIDs, and valid creation names.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_BYTES {
            return Err("Template bindings exceed 1 MiB.".into());
        }
        check_json_shape(bytes)?;
        let bindings = serde_json::from_slice::<super::Keyed<Self>>(bytes).map_err(|error| error.to_string())?.0;
        bindings.validate_fields()?;
        write_document(&bindings, std::io::sink(), "Template bindings")?;
        Ok(bindings)
    }

    /// Decode and validate bindings supplied as a JSON command parameter.
    pub(crate) fn from_value(value: &Value) -> Result<Self, String> {
        Self::decode(&serde_json::to_vec(value).map_err(|error| error.to_string())?)
    }

    /// Encode canonical pretty JSON with a trailing newline.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.validate_fields()?;
        write_document(self, Vec::new(), "Template bindings")
    }

    /// Validate map size limits, non-nil UUIDs, and valid display names for `create` entries.
    fn validate_fields(&self) -> Result<(), String> {
        if self.boards.len() > MAX_SCOPE_IDS {
            return Err(format!("Template bindings list at most {MAX_SCOPE_IDS} board slots."));
        }
        if self.net_classes.len() > net_classes::MAX_CLASSES {
            return Err(format!("Template bindings list at most {} net class slots.", net_classes::MAX_CLASSES));
        }
        if self.nets.len() > nets::MAX_RECORDS {
            return Err(format!("Template bindings list at most {} net slots.", nets::MAX_RECORDS));
        }
        if self.scoped_rules.len() > MAX_RULES {
            return Err(format!("Template bindings list at most {MAX_RULES} scoped rule slots."));
        }
        for (&slot, &id) in &self.boards {
            if id.is_nil() {
                return Err(format!("Board slot {slot} must not bind to the nil UUID."));
            }
        }
        for (&slot, &id) in &self.nets {
            if id.is_nil() {
                return Err(format!("Net slot {slot} must not bind to the nil UUID."));
            }
        }
        for (&slot, target) in &self.net_classes {
            validate_slot_target("class", slot, target)?;
        }
        for (&slot, target) in &self.scoped_rules {
            validate_slot_target("design rule", slot, target)?;
        }
        Ok(())
    }
}

/// Validate one [`SlotTarget`] entry's UUID or creation display name.
fn validate_slot_target(noun: &str, slot: usize, target: &SlotTarget) -> Result<(), String> {
    match target {
        SlotTarget::Existing(id) if id.is_nil() => Err(format!("Slot {slot} must not bind to the nil UUID.")),
        SlotTarget::Existing(_) => Ok(()),
        SlotTarget::Create(name) => named_catalog::validate_name(noun, name).map_err(|error| format!("Slot {slot}: {error}")),
    }
}

/// Section of a template or binding where an unresolved slot diagnostic occurred.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TemplateSection {
    /// Board slots (`bindings.boards`).
    Board,
    /// Net class slots (`bindings.net_classes`).
    NetClasses,
    /// Active persistent net slots (`bindings.nets`).
    Nets,
    /// Scoped design rule slots (`bindings.scoped_rules`).
    ScopedRules,
}

/// How one template slot resolved in the destination project.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TemplateMappedBy {
    /// Template board slot 0 targets the addressed board.
    Board,
    /// Bound explicitly to an existing project record UUID.
    Existing,
    /// Bound explicitly to create a new record with a caller-supplied name.
    Created,
}

/// Resolved correspondence for one template slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TemplateSlotMapping {
    /// Zero-based template slot index.
    pub slot: usize,
    /// Display name of the bound or created record (`None` for boards and nets).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Destination project UUID, or `None` when a new record will be allocated on apply.
    pub project: Option<Uuid>,
    /// How this slot was bound.
    pub by: TemplateMappedBy,
}

/// Complete resolved slot mapping across all four template slot spaces.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct TemplateMapping {
    /// Board slot bindings in ascending slot order (slot 0 is the addressed board).
    pub boards: Vec<TemplateSlotMapping>,
    /// Net class slot bindings in ascending slot order.
    pub net_classes: Vec<TemplateSlotMapping>,
    /// Active net slot bindings in ascending slot order.
    pub nets: Vec<TemplateSlotMapping>,
    /// Scoped design rule slot bindings in ascending slot order.
    pub scoped_rules: Vec<TemplateSlotMapping>,
}

/// One unresolved or invalid template slot reference that stops apply.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TemplateUnresolved {
    /// Template section where the unresolved slot occurred.
    pub section: TemplateSection,
    /// Zero-based slot index.
    pub slot: usize,
    /// Binding field where the reference failed to resolve.
    pub field: &'static str,
    /// Destination UUID supplied by the caller, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<Uuid>,
    /// Human-readable explanation of what is missing or invalid.
    pub message: String,
}

/// One flat change row reported by a template apply preview (including `kept` tighter limits).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TemplateRow {
    /// Where the record belongs.
    pub section: Section,
    /// Record display name; `None` for the board.
    pub name: Option<String>,
    /// Existing project record UUID, or `None` when the record is newly created on apply.
    pub id: Option<Uuid>,
    /// Zero-based template slot for records coming from a template class or scoped rule slot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot: Option<usize>,
    /// What happens to this record or field.
    pub change: Change,
    /// Field name, or `None` when the row describes the whole record.
    pub field: Option<String>,
    /// Value before apply; `null` when added.
    pub before: Value,
    /// Value after apply; `null` when removed.
    pub after: Value,
    /// Explanation when a tighter limit is kept or loosened.
    pub reason: Option<String>,
}

/// One added, changed, or removed record in a template apply diff. Each board, net class, or
/// scoped design rule appears at most once.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TemplateDiffEntry {
    /// Section of the rule set this entry belongs to.
    pub section: Section,
    /// Record display name (`None` for the board).
    pub name: Option<String>,
    /// Existing project record UUID, or `None` when the record is newly created on apply.
    pub id: Option<Uuid>,
    /// Zero-based template slot for records coming from a template class or scoped rule slot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot: Option<usize>,
    /// Whether the record is added, changed, or removed.
    pub change: DiffChange,
    /// Full record before apply, or `null` when added.
    pub before: Value,
    /// Full record after apply, or `null` when removed.
    pub after: Value,
    /// Field-level differences when `change == DiffChange::Changed`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<FieldDiff>,
}

/// Structured per-rule diff produced by a template apply preview.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TemplateDiff {
    /// Added, changed, or removed records, each listed once in deterministic order.
    pub entries: Vec<TemplateDiffEntry>,
    /// Counts by change kind.
    pub summary: DiffSummary,
}

/// Complete result of comparing a [`RuleTemplate`] and [`TemplateBindings`] against a board.
pub(super) struct TemplatePlan {
    /// Resolved destination bindings for every valid slot.
    pub mapping: TemplateMapping,
    /// Flat change rows (including `kept` tighter limits and reasons).
    pub rows: Vec<TemplateRow>,
    /// Structured per-rule net change diff (empty when refused or unchanged).
    pub diff: TemplateDiff,
    /// Unresolved or invalid slot bindings.
    pub unresolved: Vec<TemplateUnresolved>,
    /// Validation or in-use-class errors that block applying the combined rules.
    pub errors: Vec<String>,
    /// Preview candidate project (with deterministic stand-in IDs for created records), or `None`
    /// when refused or unchanged.
    pub candidate: Option<Project>,
    /// Number of new net classes to allocate fresh UUIDs for on apply (in ascending slot order).
    pub created_class_slots: Vec<usize>,
    /// Number of new scoped rules to allocate fresh UUIDs for on apply (in ascending slot order).
    pub created_rule_slots: Vec<usize>,
}

impl TemplatePlan {
    /// Whether any unresolved binding or validation error stops the apply.
    pub fn refused(&self) -> bool {
        !self.unresolved.is_empty() || !self.errors.is_empty()
    }
}

/// Deterministic allocator for non-colliding preview stand-in UUIDs, or real fresh UUIDs on apply.
struct CreatedIds {
    /// Pre-assigned IDs for created net class slots (empty in preview -> allocate stand-ins).
    classes: BTreeMap<usize, Uuid>,
    /// Pre-assigned IDs for created scoped rule slots (empty in preview -> allocate stand-ins).
    rules: BTreeMap<usize, Uuid>,
    /// All UUIDs already present in the destination project so stand-ins never collide.
    occupied: BTreeSet<Uuid>,
    /// Next high-range stand-in value (monotonic so sorting preserves slot order).
    next_stand_in: u128,
}

impl CreatedIds {
    /// Create a deterministic preview allocator guaranteed disjoint from every UUID in `project`.
    fn preview(project: &Project, target: BoardTarget) -> Self {
        let mut occupied = BTreeSet::new();
        occupied.insert(project.id());
        occupied.insert(target.board);
        for board in project.boards() {
            occupied.insert(board.target.board);
        }
        if let Some(rules) = &project.board.rules {
            occupied.insert(rules.id);
        }
        for class in &project.net_classes().definitions {
            occupied.insert(class.id);
        }
        for rule in project.design_rules() {
            occupied.insert(rule.id);
        }
        for net in project.net_registry.records.iter() {
            occupied.insert(net.id);
        }
        Self {
            classes: BTreeMap::new(),
            rules: BTreeMap::new(),
            occupied,
            // High-range prefix keeps stand-ins strictly above ordinary low test UUIDs and monotonic.
            next_stand_in: 0xffff_ffff_ffff_ffff_0000_0000_0000_0001u128,
        }
    }

    /// Create an apply-time allocator backed by real freshly allocated UUIDs.
    fn real(classes: BTreeMap<usize, Uuid>, rules: BTreeMap<usize, Uuid>) -> Self {
        Self { classes, rules, occupied: BTreeSet::new(), next_stand_in: 1 }
    }

    /// Allocate the next non-nil, non-colliding stand-in UUID.
    fn alloc_stand_in(&mut self) -> Uuid {
        loop {
            let candidate = Uuid::from_u128(self.next_stand_in);
            self.next_stand_in = self.next_stand_in.wrapping_add(1);
            if !candidate.is_nil() && self.occupied.insert(candidate) {
                return candidate;
            }
        }
    }

    /// Return the real or stand-in UUID for a newly created net class slot.
    fn class_id(&mut self, slot: usize) -> Uuid {
        self.classes.get(&slot).copied().unwrap_or_else(|| self.alloc_stand_in())
    }

    /// Return the real or stand-in UUID for a newly created scoped rule slot.
    fn rule_id(&mut self, slot: usize) -> Uuid {
        self.rules.get(&slot).copied().unwrap_or_else(|| self.alloc_stand_in())
    }
}

/// Resolved destination metadata for one template net class or scoped rule slot.
struct ResolvedRecord {
    id: Uuid,
    name: String,
}

/// Resolved bindings across all four template slot spaces.
struct ResolvedSlots {
    boards: BTreeMap<usize, Uuid>,
    classes: BTreeMap<usize, ResolvedRecord>,
    nets: BTreeMap<usize, Uuid>,
    rules: BTreeMap<usize, ResolvedRecord>,
    mapping: TemplateMapping,
    unresolved: Vec<TemplateUnresolved>,
    stand_in_class_labels: BTreeMap<String, String>,
    stand_in_class_ids: BTreeSet<Uuid>,
    stand_in_rule_ids: BTreeSet<Uuid>,
    bound_class_slots: BTreeMap<Uuid, usize>,
    bound_rule_slots: BTreeMap<Uuid, usize>,
    created_class_slots: Vec<usize>,
    created_rule_slots: Vec<usize>,
}

impl ResolvedSlots {
    /// Whether `id` in `section` is a preview-only stand-in UUID allocated for a `create` target.
    fn is_stand_in(&self, section: Section, id: Uuid) -> bool {
        match section {
            Section::NetClasses => self.stand_in_class_ids.contains(&id),
            Section::ScopedRules => self.stand_in_rule_ids.contains(&id),
            Section::Board | Section::ClassMemberships => false,
        }
    }

    /// Return the template slot bound to `id` within `section`, leaving board rows and unbound
    /// removals without a slot even if another section binds a record with the same UUID.
    fn bound_slot(&self, section: Section, id: Uuid) -> Option<usize> {
        match section {
            Section::NetClasses => self.bound_class_slots.get(&id).copied(),
            Section::ScopedRules => self.bound_rule_slots.get(&id).copied(),
            Section::Board | Section::ClassMemberships => None,
        }
    }
}

/// Resolve every board, class, net, and scoped-rule slot in `template` strictly from `bindings`.
/// Reports every unbound, out-of-range, unknown, inactive, or duplicated target as an entry in
/// `unresolved`.
fn resolve_slots(
    project: &Project,
    target: BoardTarget,
    template: &RuleTemplate,
    bindings: &TemplateBindings,
    ids: &mut CreatedIds,
    is_preview: bool,
) -> ResolvedSlots {
    let mut unresolved = Vec::new();
    let mut mapping = TemplateMapping::default();

    // Collect board and net slots actually referenced by scoped rules.
    let mut used_board_slots = BTreeSet::from([0usize]);
    let mut used_net_slots = BTreeSet::new();
    for rule in &template.scoped_rules {
        if let Some(boards) = &rule.scope.boards {
            used_board_slots.extend(boards.iter().copied());
        }
        if let Some(nets) = &rule.scope.nets {
            used_net_slots.extend(nets.iter().copied());
        }
    }

    // 1. Resolve board slots.
    let known_boards: BTreeSet<Uuid> = project.boards().map(|board| board.target.board).collect();
    let mut boards = BTreeMap::new();
    let mut used_board_ids = BTreeMap::new();
    for &slot in bindings.boards.keys() {
        if !used_board_slots.contains(&slot) {
            unresolved.push(TemplateUnresolved {
                section: TemplateSection::Board,
                slot,
                field: "bindings.boards",
                reference: bindings.boards.get(&slot).copied(),
                message: format!("Bindings specify board slot {slot}, which is not used by the template."),
            });
        }
    }
    for &slot in &used_board_slots {
        if slot == 0 {
            if let Some(&bound) = bindings.boards.get(&0)
                && bound != target.board
            {
                unresolved.push(TemplateUnresolved {
                    section: TemplateSection::Board,
                    slot: 0,
                    field: "bindings.boards",
                    reference: Some(bound),
                    message: format!("Template board slot 0 binds to {bound}, which does not match target board {}.", target.board),
                });
                continue;
            }
            boards.insert(0, target.board);
            used_board_ids.insert(target.board, 0);
            mapping.boards.push(TemplateSlotMapping { slot: 0, name: None, project: Some(target.board), by: TemplateMappedBy::Board });
        } else {
            match bindings.boards.get(&slot).copied() {
                None => unresolved.push(TemplateUnresolved {
                    section: TemplateSection::Board,
                    slot,
                    field: "bindings.boards",
                    reference: None,
                    message: format!("Template board slot {slot} is not bound in bindings.boards."),
                }),
                Some(board_id) if !known_boards.contains(&board_id) => unresolved.push(TemplateUnresolved {
                    section: TemplateSection::Board,
                    slot,
                    field: "bindings.boards",
                    reference: Some(board_id),
                    message: format!("Template board slot {slot} binds to board {board_id}, which does not exist in this project."),
                }),
                Some(board_id) => {
                    if let Some(prev) = used_board_ids.insert(board_id, slot) {
                        unresolved.push(TemplateUnresolved {
                            section: TemplateSection::Board,
                            slot,
                            field: "bindings.boards",
                            reference: Some(board_id),
                            message: format!("Template board slot {slot} cannot bind to board {board_id}; it is already bound to slot {prev}."),
                        });
                    } else {
                        boards.insert(slot, board_id);
                        mapping.boards.push(TemplateSlotMapping { slot, name: None, project: Some(board_id), by: TemplateMappedBy::Existing });
                    }
                }
            }
        }
    }

    // 2. Resolve net class slots.
    let catalog = project.net_classes();
    let mut classes = BTreeMap::new();
    let mut used_class_ids = BTreeMap::new();
    let mut stand_in_class_labels = BTreeMap::new();
    let mut stand_in_class_ids = BTreeSet::new();
    let mut stand_in_rule_ids = BTreeSet::new();
    let mut bound_class_slots = BTreeMap::new();
    let mut bound_rule_slots = BTreeMap::new();
    let mut created_class_slots = Vec::new();
    for (&slot, target_ref) in &bindings.net_classes {
        if slot >= template.net_classes.len() {
            let reference = match target_ref {
                SlotTarget::Existing(id) => Some(*id),
                SlotTarget::Create(_) => None,
            };
            unresolved.push(TemplateUnresolved {
                section: TemplateSection::NetClasses,
                slot,
                field: "bindings.net_classes",
                reference,
                message: format!("Bindings specify net class slot {slot}, which does not exist in the template."),
            });
        }
    }
    for slot in 0..template.net_classes.len() {
        match bindings.net_classes.get(&slot) {
            None => unresolved.push(TemplateUnresolved {
                section: TemplateSection::NetClasses,
                slot,
                field: "bindings.net_classes",
                reference: None,
                message: format!("Template net class slot {slot} is not bound in bindings.net_classes."),
            }),
            Some(SlotTarget::Existing(class_id)) => match catalog.get(*class_id) {
                None => unresolved.push(TemplateUnresolved {
                    section: TemplateSection::NetClasses,
                    slot,
                    field: "bindings.net_classes",
                    reference: Some(*class_id),
                    message: format!("Template net class slot {slot} binds to net class {class_id}, which does not exist in this project."),
                }),
                Some(existing) => {
                    if let Some(prev) = used_class_ids.insert(*class_id, slot) {
                        unresolved.push(TemplateUnresolved {
                            section: TemplateSection::NetClasses,
                            slot,
                            field: "bindings.net_classes",
                            reference: Some(*class_id),
                            message: format!(
                                "Template net class slot {slot} cannot bind to net class {class_id} (\"{}\"); it is already bound to slot {prev}.",
                                existing.name
                            ),
                        });
                    } else {
                        classes.insert(slot, ResolvedRecord { id: existing.id, name: existing.name.clone() });
                        bound_class_slots.insert(existing.id, slot);
                        mapping.net_classes.push(TemplateSlotMapping {
                            slot,
                            name: Some(existing.name.clone()),
                            project: Some(existing.id),
                            by: TemplateMappedBy::Existing,
                        });
                    }
                }
            },
            Some(SlotTarget::Create(name)) => {
                let id = ids.class_id(slot);
                created_class_slots.push(slot);
                if is_preview {
                    stand_in_class_labels.insert(id.to_string(), format!("slot:{slot}"));
                    stand_in_class_ids.insert(id);
                }
                bound_class_slots.insert(id, slot);
                classes.insert(slot, ResolvedRecord { id, name: name.clone() });
                mapping.net_classes.push(TemplateSlotMapping {
                    slot,
                    name: Some(name.clone()),
                    project: if is_preview { None } else { Some(id) },
                    by: TemplateMappedBy::Created,
                });
            }
        }
    }

    // 3. Resolve active net slots.
    let mut nets = BTreeMap::new();
    let mut used_net_ids = BTreeMap::new();
    for (&slot, &net_id) in &bindings.nets {
        if !used_net_slots.contains(&slot) {
            unresolved.push(TemplateUnresolved {
                section: TemplateSection::Nets,
                slot,
                field: "bindings.nets",
                reference: Some(net_id),
                message: format!("Bindings specify net slot {slot}, which is not used by the template."),
            });
        }
    }
    for &slot in &used_net_slots {
        match bindings.nets.get(&slot).copied() {
            None => unresolved.push(TemplateUnresolved {
                section: TemplateSection::Nets,
                slot,
                field: "bindings.nets",
                reference: None,
                message: format!("Template net slot {slot} is not bound in bindings.nets."),
            }),
            Some(net_id) => {
                let active = project.net_registry.canonical_record(net_id).is_some_and(|record| matches!(record.state, State::Active {}));
                if !active {
                    unresolved.push(TemplateUnresolved {
                        section: TemplateSection::Nets,
                        slot,
                        field: "bindings.nets",
                        reference: Some(net_id),
                        message: format!("Template net slot {slot} binds to net {net_id}, which is missing or inactive in this project."),
                    });
                } else if let Some(prev) = used_net_ids.insert(net_id, slot) {
                    unresolved.push(TemplateUnresolved {
                        section: TemplateSection::Nets,
                        slot,
                        field: "bindings.nets",
                        reference: Some(net_id),
                        message: format!("Template net slot {slot} cannot bind to net {net_id}; it is already bound to slot {prev}."),
                    });
                } else {
                    nets.insert(slot, net_id);
                    mapping.nets.push(TemplateSlotMapping { slot, name: None, project: Some(net_id), by: TemplateMappedBy::Existing });
                }
            }
        }
    }

    // 4. Resolve scoped rule slots.
    let mut rules = BTreeMap::new();
    let mut used_rule_ids = BTreeMap::new();
    let mut created_rule_slots = Vec::new();
    for (&slot, target_ref) in &bindings.scoped_rules {
        if slot >= template.scoped_rules.len() {
            let reference = match target_ref {
                SlotTarget::Existing(id) => Some(*id),
                SlotTarget::Create(_) => None,
            };
            unresolved.push(TemplateUnresolved {
                section: TemplateSection::ScopedRules,
                slot,
                field: "bindings.scoped_rules",
                reference,
                message: format!("Bindings specify scoped rule slot {slot}, which does not exist in the template."),
            });
        }
    }
    for slot in 0..template.scoped_rules.len() {
        match bindings.scoped_rules.get(&slot) {
            None => unresolved.push(TemplateUnresolved {
                section: TemplateSection::ScopedRules,
                slot,
                field: "bindings.scoped_rules",
                reference: None,
                message: format!("Template scoped rule slot {slot} is not bound in bindings.scoped_rules."),
            }),
            Some(SlotTarget::Existing(rule_id)) => match project.design_rules().iter().find(|rule| rule.id == *rule_id) {
                None => unresolved.push(TemplateUnresolved {
                    section: TemplateSection::ScopedRules,
                    slot,
                    field: "bindings.scoped_rules",
                    reference: Some(*rule_id),
                    message: format!("Template scoped rule slot {slot} binds to design rule {rule_id}, which does not exist in this project."),
                }),
                Some(existing) => {
                    if let Some(prev) = used_rule_ids.insert(*rule_id, slot) {
                        unresolved.push(TemplateUnresolved {
                            section: TemplateSection::ScopedRules,
                            slot,
                            field: "bindings.scoped_rules",
                            reference: Some(*rule_id),
                            message: format!(
                                "Template scoped rule slot {slot} cannot bind to design rule {rule_id} (\"{}\"); it is already bound to slot {prev}.",
                                existing.name
                            ),
                        });
                    } else {
                        rules.insert(slot, ResolvedRecord { id: existing.id, name: existing.name.clone() });
                        bound_rule_slots.insert(existing.id, slot);
                        mapping.scoped_rules.push(TemplateSlotMapping {
                            slot,
                            name: Some(existing.name.clone()),
                            project: Some(existing.id),
                            by: TemplateMappedBy::Existing,
                        });
                    }
                }
            },
            Some(SlotTarget::Create(name)) => {
                let id = ids.rule_id(slot);
                created_rule_slots.push(slot);
                if is_preview {
                    stand_in_rule_ids.insert(id);
                }
                bound_rule_slots.insert(id, slot);
                rules.insert(slot, ResolvedRecord { id, name: name.clone() });
                mapping.scoped_rules.push(TemplateSlotMapping {
                    slot,
                    name: Some(name.clone()),
                    project: if is_preview { None } else { Some(id) },
                    by: TemplateMappedBy::Created,
                });
            }
        }
    }

    ResolvedSlots {
        boards,
        classes,
        nets,
        rules,
        mapping,
        unresolved,
        stand_in_class_labels,
        stand_in_class_ids,
        stand_in_rule_ids,
        bound_class_slots,
        bound_rule_slots,
        created_class_slots,
        created_rule_slots,
    }
}

/// Translate the template's board section using resolved class slots. Any parallel run whose class
/// slot failed to resolve is omitted so the preview stays consistent while `unresolved` refuses
/// the apply.
fn translate_board(board: &Board, resolved: &ResolvedSlots) -> BoardRules {
    let mut parallel_runs = Vec::with_capacity(board.parallel_runs.len());
    for Run { classes, layers, gap_nm, length_nm } in &board.parallel_runs {
        let translated = classes.map(|slot| match slot {
            Some(slot) => resolved.classes.get(&slot).map(|record| Some(record.id)),
            None => Some(None),
        });
        if let [Some(first), Some(second)] = translated {
            parallel_runs.push(ParallelRun { classes: [first, second], layers: *layers, gap_nm: *gap_nm, length_nm: *length_nm });
        }
    }
    BoardRules { values: board.values, hole_spacing: board.hole_spacing, solder_mask: board.solder_mask, parallel_runs }
}

/// Translate one template net class slot into a [`ClassRules`] record in the destination project's
/// ID namespace, preserving the existing class's display name when bound to an existing class.
fn translate_class(slot: usize, class: &Class, resolved: &ResolvedSlots) -> Option<ClassRules> {
    let record = resolved.classes.get(&slot)?;
    let mut clearance_to = Clearances::new();
    for (&other_slot, &value) in &class.clearance_to {
        if let Some(other) = resolved.classes.get(&other_slot) {
            let entry = clearance_to.entry(other.id).or_insert(value);
            *entry = value.max(*entry);
        }
    }
    Some(ClassRules { id: record.id, name: record.name.clone(), rules: class.rules.clone(), clearance_to, thermal: class.thermal })
}

/// Translate one template scoped rule slot into a [`ScopedRule`] record in the destination
/// project's ID namespace. Returns `None` if the rule slot or any of its scope references failed
/// to resolve.
fn translate_rule(slot: usize, rule: &Scoped, resolved: &ResolvedSlots) -> Option<ScopedRule> {
    let record = resolved.rules.get(&slot)?;
    let Selectors { boards, net_classes, nets } = &rule.scope;
    let boards = match boards {
        Some(slots) => Some(slots.iter().map(|slot| resolved.boards.get(slot).copied()).collect::<Option<Vec<_>>>()?),
        None => None,
    };
    let net_classes = match net_classes {
        Some(slots) => Some(slots.iter().map(|slot| resolved.classes.get(slot).map(|record| record.id)).collect::<Option<Vec<_>>>()?),
        None => None,
    };
    let nets = match nets {
        Some(slots) => Some(slots.iter().map(|slot| resolved.nets.get(slot).copied()).collect::<Option<Vec<_>>>()?),
        None => None,
    };
    let mut scope = Scope { boards, net_classes, nets };
    scope.normalize();
    Some(ScopedRule {
        id: record.id,
        name: record.name.clone(),
        kind: rule.kind,
        scope,
        value_nm: rule.value_nm,
        priority: rule.priority,
        enabled: rule.enabled,
    })
}

/// Replace preview stand-in class UUIDs inside a field name (such as `clearance_to.<stand_in>`)
/// with deterministic `slot:<n>` labels.
fn sanitize_field(field: String, class_labels: &BTreeMap<String, String>) -> String {
    if let Some(rest) = field.strip_prefix("clearance_to.")
        && let Some(label) = class_labels.get(rest)
    {
        return format!("clearance_to.{label}");
    }
    field
}

/// Replace preview stand-in class UUIDs in a serialized [`ParallelRun`]'s `classes` array.
fn sanitize_parallel_run(value: &mut Value, class_labels: &BTreeMap<String, String>) {
    let Some(classes) = value.get_mut("classes").and_then(Value::as_array_mut) else {
        return;
    };
    for item in classes {
        if let Some(text) = item.as_str()
            && let Some(label) = class_labels.get(text)
        {
            *item = Value::String(label.clone());
        }
    }
}

/// Replace preview stand-in class UUIDs in a serialized [`Scope`]'s `net_classes` array.
fn sanitize_scope(value: &mut Value, class_labels: &BTreeMap<String, String>) {
    let Some(net_classes) = value.get_mut("net_classes").and_then(Value::as_array_mut) else {
        return;
    };
    for item in net_classes {
        if let Some(text) = item.as_str()
            && let Some(label) = class_labels.get(text)
        {
            *item = Value::String(label.clone());
        }
    }
}

/// Replace preview stand-in UUIDs only in ID/reference positions of a serialized whole record
/// (`BoardRules`, `ClassRules`, or `ScopedRule`), leaving display names and other text intact.
fn sanitize_record(mut value: Value, section: Section, is_stand_in: bool, class_labels: &BTreeMap<String, String>) -> Value {
    let Some(obj) = value.as_object_mut() else {
        return value;
    };
    match section {
        Section::Board => {
            if !class_labels.is_empty()
                && let Some(runs) = obj.get_mut("parallel_runs").and_then(Value::as_array_mut)
            {
                for run in runs {
                    sanitize_parallel_run(run, class_labels);
                }
            }
        }
        Section::NetClasses => {
            if is_stand_in && obj.contains_key("id") {
                obj.insert("id".to_owned(), Value::Null);
            }
            if !class_labels.is_empty()
                && let Some(clearances) = obj.get_mut("clearance_to").and_then(Value::as_object_mut)
            {
                let old = std::mem::take(clearances);
                for (key, val) in old {
                    let clean_key = class_labels.get(&key).cloned().unwrap_or(key);
                    clearances.insert(clean_key, val);
                }
            }
        }
        Section::ScopedRules => {
            if is_stand_in && obj.contains_key("id") {
                obj.insert("id".to_owned(), Value::Null);
            }
            if !class_labels.is_empty()
                && let Some(scope) = obj.get_mut("scope")
            {
                sanitize_scope(scope, class_labels);
            }
        }
        Section::ClassMemberships => {}
    }
    value
}

/// Replace preview stand-in class UUIDs only in ID/reference positions of a serialized field value,
/// leaving display names and scalar values intact.
fn sanitize_field_value(mut value: Value, section: Section, field: &str, class_labels: &BTreeMap<String, String>) -> Value {
    if class_labels.is_empty() {
        return value;
    }
    match (section, field) {
        (Section::Board, "parallel_runs") => sanitize_parallel_run(&mut value, class_labels),
        (Section::ScopedRules, "scope") => sanitize_scope(&mut value, class_labels),
        _ => {}
    }
    value
}

/// Convert a flat merge [`Row`] into a [`TemplateRow`], replacing stand-in UUIDs with `id: null`
/// and `slot: Some(n)` only in ID/reference positions.
fn sanitize_row(row: Row, resolved: &ResolvedSlots) -> TemplateRow {
    let is_stand_in = resolved.is_stand_in(row.section, row.id);
    let slot = resolved.bound_slot(row.section, row.id);
    let (field, before, after) = match row.field {
        None => (
            None,
            sanitize_record(row.before, row.section, is_stand_in, &resolved.stand_in_class_labels),
            sanitize_record(row.after, row.section, is_stand_in, &resolved.stand_in_class_labels),
        ),
        Some(raw_field) => {
            let before = sanitize_field_value(row.before, row.section, &raw_field, &resolved.stand_in_class_labels);
            let after = sanitize_field_value(row.after, row.section, &raw_field, &resolved.stand_in_class_labels);
            (Some(sanitize_field(raw_field, &resolved.stand_in_class_labels)), before, after)
        }
    };
    TemplateRow {
        section: row.section,
        name: row.name,
        id: (!is_stand_in).then_some(row.id),
        slot,
        change: row.change,
        field,
        before,
        after,
        reason: row.reason,
    }
}

/// Compute the structured per-rule [`TemplateDiff`] between the project before and after applying
/// the candidate, with preview stand-in IDs sanitized only in ID/reference positions.
fn build_template_diff(project: &Project, candidate: &Project, target: BoardTarget, resolved: &ResolvedSlots) -> Result<TemplateDiff, String> {
    let before_view = project.board_view(target).ok_or_else(|| "board unavailable".to_owned())?;
    let after_view = candidate.board_view(target).ok_or_else(|| "board unavailable".to_owned())?;
    let before_set = before_view.build_rule_set("Before")?;
    let after_set = after_view.build_rule_set("After")?;
    let raw = diff_by_id(&before_set, &after_set);
    let entries = raw
        .entries
        .into_iter()
        .map(|entry| {
            let is_stand_in = resolved.is_stand_in(entry.section, entry.id);
            let slot = resolved.bound_slot(entry.section, entry.id);
            let fields = entry
                .fields
                .into_iter()
                .map(|field| {
                    let before = sanitize_field_value(field.before, entry.section, &field.field, &resolved.stand_in_class_labels);
                    let after = sanitize_field_value(field.after, entry.section, &field.field, &resolved.stand_in_class_labels);
                    let field_name = sanitize_field(field.field, &resolved.stand_in_class_labels);
                    FieldDiff { field: field_name, change: field.change, before, after }
                })
                .collect();
            TemplateDiffEntry {
                section: entry.section,
                name: entry.name,
                id: (!is_stand_in).then_some(entry.id),
                slot,
                change: entry.change,
                before: sanitize_record(entry.before, entry.section, is_stand_in, &resolved.stand_in_class_labels),
                after: sanitize_record(entry.after, entry.section, is_stand_in, &resolved.stand_in_class_labels),
                fields,
            }
        })
        .collect();
    Ok(TemplateDiff { entries, summary: raw.summary })
}

/// Compare `template` and `bindings` against `target` and its project without mutating anything.
/// Uses deterministic non-colliding stand-in UUIDs for newly created records so preview consumes
/// zero random entropy and produces an acceptance digest identical to apply.
pub(super) fn plan_template_preview(
    project: &Project,
    target: BoardTarget,
    template: &RuleTemplate,
    bindings: &TemplateBindings,
    options: Options,
    board_rule_id: Uuid,
) -> TemplatePlan {
    let mut ids = CreatedIds::preview(project, target);
    plan_template_inner(project, target, template, bindings, options, board_rule_id, &mut ids, true)
}

/// Freshly allocated destination IDs supplied when committing a previewed template apply.
pub(super) struct TemplateApplyIds {
    pub(super) board_rule_id: Uuid,
    pub(super) created_classes: BTreeMap<usize, Uuid>,
    pub(super) created_rules: BTreeMap<usize, Uuid>,
}

/// Build the actual apply candidate project using freshly allocated UUIDs for newly created
/// records and `board_rule_id`.
pub(super) fn build_template_candidate(
    project: &Project,
    target: BoardTarget,
    template: &RuleTemplate,
    bindings: &TemplateBindings,
    options: Options,
    allocated: TemplateApplyIds,
) -> Result<Option<Project>, String> {
    let mut ids = CreatedIds::real(allocated.created_classes, allocated.created_rules);
    let plan = plan_template_inner(project, target, template, bindings, options, allocated.board_rule_id, &mut ids, false);
    if !plan.unresolved.is_empty() {
        return Err(plan.unresolved.into_iter().map(|entry| entry.message).collect::<Vec<_>>().join(" "));
    }
    if !plan.errors.is_empty() {
        return Err(plan.errors.join(" "));
    }
    Ok(plan.candidate)
}

/// Core template resolution, tighter-limit merge, validation, and per-rule diff assembly.
#[allow(clippy::too_many_arguments)]
fn plan_template_inner(
    project: &Project,
    target: BoardTarget,
    template: &RuleTemplate,
    bindings: &TemplateBindings,
    options: Options,
    board_rule_id: Uuid,
    ids: &mut CreatedIds,
    is_preview: bool,
) -> TemplatePlan {
    let resolved = resolve_slots(project, target, template, bindings, ids, is_preview);

    let board = template.board.as_ref().map(|board| translate_board(board, &resolved));
    let classes: Vec<ClassRules> =
        template.net_classes.iter().enumerate().filter_map(|(slot, class)| translate_class(slot, class, &resolved)).collect();
    let rules: Vec<ScopedRule> = template.scoped_rules.iter().enumerate().filter_map(|(slot, rule)| translate_rule(slot, rule, &resolved)).collect();

    let mut raw_rows = Vec::new();
    let mut errors = Vec::new();
    let loosen = options.apply_looser_limits;

    let next_board = board.as_ref().map(|file| {
        let record = Recorder { rows: &mut raw_rows, section: Section::Board, name: None, id: target.board, loosen };
        merge::board(record, project.board.rules.as_ref(), file)
    });
    let remove_missing = options.remove_missing && resolved.unresolved.is_empty();
    let next_classes = merge_classes(&project.net_classes().definitions, &classes, &mut raw_rows, loosen, |_| remove_missing);
    let next_rules = merge_rules(project.design_rules(), &rules, &mut raw_rows, loosen, remove_missing);

    let next_classes = next_classes.map_err(|error| errors.push(error)).ok();
    let next_rules = next_rules.map_err(|error| errors.push(error)).ok();

    let mut candidate = None;
    if resolved.unresolved.is_empty()
        && let (Some(classes), Some(rules)) = (next_classes, next_rules)
    {
        let next = Next { classes, rules: Some(rules), board: next_board, memberships: None };
        errors.extend(next.removed_classes_in_use(project));
        errors.extend(next.invalid_values());
        if errors.is_empty() {
            match next.apply(project, board_rule_id) {
                Ok(changed) => candidate = changed,
                Err(error) => errors.push(error),
            }
        }
    }

    let diff = if is_preview && resolved.unresolved.is_empty() && errors.is_empty() {
        match &candidate {
            Some(changed) => match build_template_diff(project, changed, target, &resolved) {
                Ok(diff) => diff,
                Err(error) => {
                    errors.push(error);
                    candidate = None;
                    TemplateDiff::default()
                }
            },
            None => TemplateDiff::default(),
        }
    } else {
        TemplateDiff::default()
    };

    let rows = raw_rows.into_iter().map(|row| sanitize_row(row, &resolved)).collect();

    TemplatePlan {
        mapping: resolved.mapping,
        rows,
        diff,
        unresolved: resolved.unresolved,
        errors,
        candidate,
        created_class_slots: resolved.created_class_slots,
        created_rule_slots: resolved.created_rule_slots,
    }
}

/// Command parameter schema for a [`RuleTemplate`] document; full slot and value validation runs
/// inside [`RuleTemplate::from_value`].
pub(crate) fn template_schema() -> Value {
    json!({
        "type": "object",
        "required": ["format", "net_classes", "scoped_rules"],
        "properties": {
            "format": { "type": "string", "const": TEMPLATE_FORMAT }
        },
        "description": format!("A complete {TEMPLATE_FORMAT} document with zero-based local slots")
    })
}

/// Command parameter schema for [`TemplateBindings`]; slot key canonicalization, duplicate-key
/// checks, and count caps run inside [`TemplateBindings::from_value`].
pub(crate) fn bindings_schema() -> Value {
    let slot_target = json!({
        "oneOf": [
            { "type": "string", "format": "uuid" },
            {
                "type": "object",
                "additionalProperties": false,
                "required": ["create"],
                "properties": {
                    "create": { "type": "string", "minLength": 1, "maxLength": 200 }
                }
            }
        ]
    });
    let uuid_map = json!({
        "type": "object",
        "additionalProperties": { "type": "string", "format": "uuid" }
    });
    let target_map = json!({
        "type": "object",
        "additionalProperties": slot_target
    });
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "boards": uuid_map,
            "net_classes": target_map,
            "nets": uuid_map,
            "scoped_rules": target_map
        },
        "description": "Explicit mapping from zero-based template slots to existing destination UUIDs or {\"create\": \"<name>\"}"
    })
}
