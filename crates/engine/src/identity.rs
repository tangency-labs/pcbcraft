//! Persistent UUIDs for schematic objects that the editor addresses by project counters.
//!
//! Counters (`symbol-3`, `wire-12`) stay the project-local handles that wires, net anchors and
//! no-connect intent refer to. Each object also has a UUID that does not change while it exists
//! and new objects draw their own random ids rather than inheriting deleted ones.
//!
//! An object a command creates gets a random UUID (version 4) once, when the edit is committed.
//! The project holds it in [`ObjectIds`], so undo, redo and a save keep it. Separate copies of a
//! project draw independently; allocation does not coordinate their ids. Ids are random, not
//! ordered by creation.
//!
//! Opening a project that has no saved schematic UUIDs allocates random IDs once for that
//! open. Saving persists them as optional `uuid` fields of the current project format, without
//! changing any format number. Opening a saved project keeps its recorded IDs.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::sync::Arc;

use serde_json::Value;
use uuid::Uuid;

use crate::{CommandError, Project, sheets::SchematicSheet};

mod reverse;
#[cfg(test)]
mod tests;

/// A schematic object kind with a counter handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    PartInstance,
    /// A placed symbol unit, including power ports.
    Symbol,
    Wire,
    Junction,
    NetLabel,
    /// A hierarchical label on a child sheet; the same object is the parent's sheet pin.
    Port,
    SheetSymbol,
}

impl Kind {
    pub const ALL: [Kind; 7] = [Kind::PartInstance, Kind::Symbol, Kind::Wire, Kind::Junction, Kind::NetLabel, Kind::Port, Kind::SheetSymbol];

    /// The text form prefix commands and inspection use for this kind's counter.
    pub fn prefix(self) -> &'static str {
        match self {
            Kind::PartInstance => "component-",
            Kind::Symbol => "symbol-",
            Kind::Wire => "wire-",
            Kind::Junction => "junction-",
            Kind::NetLabel => "net-label-",
            Kind::Port => "label-",
            Kind::SheetSymbol => "sheet-symbol-",
        }
    }

    /// Parse a canonical positive display handle (`<prefix>[1-9][0-9]*`) for this kind.
    pub fn parse_handle(self, text: &str) -> Option<u64> {
        let digits = text.strip_prefix(self.prefix())?;
        if digits.starts_with('0') || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        digits.parse::<u64>().ok().filter(|&id| id > 0 && id <= crate::MAX_OBJECT_ID)
    }

    /// Select the radix-tree root for this kind.
    fn root(self) -> usize {
        match self {
            Kind::PartInstance => 0,
            Kind::Symbol => 1,
            Kind::Wire => 2,
            Kind::Junction => 3,
            Kind::NetLabel => 4,
            Kind::Port => 5,
            Kind::SheetSymbol => 6,
        }
    }
}

/// An object as the project addresses it: its kind and counter.
pub type Key = (Kind, u64);

/// The UUIDs of live objects. Each kind has a counter radix tree; an edit copies
/// at most sixteen counter branches and one leaf. The compressed reverse UUID tree also
/// copies only the affected path, sharing the rest of both indexes with Undo snapshots.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObjectIds {
    roots: [Option<Arc<IdNode>>; 7],
    reverse: Option<Arc<reverse::Node>>,
    len: usize,
    // A raw upstream document may not carry this table; opened and new projects always do.
    initialized: bool,
}

/// One hexadecimal digit of a counter, or its UUID after all sixteen digits. Empty branches
/// are removed, so the current table retains no objects that only exist in Undo.
#[derive(Clone, Debug, PartialEq, Eq)]
enum IdNode {
    Branch([Option<Arc<IdNode>>; 16]),
    Id(Uuid),
}

impl IdNode {
    /// Look up the remaining counter digits; the depth is fixed by the u64 key, not input.
    fn get(&self, counter: u64, depth: u32) -> Option<Uuid> {
        match self {
            Self::Id(id) => Some(*id),
            Self::Branch(children) => children[((counter >> (60 - depth * 4)) & 15) as usize].as_deref()?.get(counter, depth + 1),
        }
    }

    /// Set or remove one leaf, copying only its path. Pruning an empty branch also releases
    /// its path once no Undo snapshot needs it; recursion is at most sixteen branches deep.
    fn set(node: &mut Option<Arc<Self>>, counter: u64, depth: u32, id: Option<Uuid>) {
        if depth == 16 {
            *node = id.map(|id| Arc::new(Self::Id(id)));
            return;
        }
        if node.is_none() {
            if id.is_none() {
                return;
            }
            *node = Some(Arc::new(Self::Branch(Default::default())));
        }
        if let Some(shared) = node
            && let Self::Branch(children) = Arc::make_mut(shared)
        {
            Self::set(&mut children[((counter >> (60 - depth * 4)) & 15) as usize], counter, depth + 1, id);
            if children.iter().all(Option::is_none) {
                *node = None;
            }
        }
    }

    /// Whether this subtree holds an id; used by the retention regression, not command lookup.
    #[cfg(test)]
    fn holds(&self, id: Uuid) -> bool {
        match self {
            Self::Id(held) => *held == id,
            Self::Branch(children) => children.iter().flatten().any(|child| child.holds(id)),
        }
    }
}

impl ObjectIds {
    /// An empty table for a new project, which still saves in the current format.
    pub(crate) fn initialized() -> Self {
        Self { initialized: true, ..Self::default() }
    }

    /// Whether this snapshot holds an id of a live object.
    #[cfg(test)]
    pub fn stored(&self) -> bool {
        self.len != 0
    }

    /// Whether this snapshot holds `id`.
    #[cfg(test)]
    pub(crate) fn holds(&self, id: Uuid) -> bool {
        self.roots.iter().flatten().any(|root| root.holds(id))
    }

    /// Build the table from the ids saved with every record of a project.
    pub(crate) fn from_records(records: impl IntoIterator<Item = (Key, Uuid)>) -> Result<Self, String> {
        let mut table = Self::initialized();
        for (key, id) in records {
            if id.is_nil() {
                return Err(format!("{}{} has a nil uuid", key.0.prefix(), key.1));
            }
            if table.resolve(id).is_some_and(|other| other != key) || table.get(key).is_some_and(|other| other != id) {
                return Err(format!("uuid {id} is not unique"));
            }
            table.set(key, Some(id));
        }
        Ok(table)
    }

    /// The held id of a counter, if any. The kind chooses one of the seven roots.
    pub(crate) fn get(&self, (kind, counter): Key) -> Option<Uuid> {
        self.roots[kind.root()].as_deref()?.get(counter, 0)
    }

    /// Resolve an ID from this immutable snapshot without materializing a lookup table.
    fn resolve(&self, id: Uuid) -> Option<Key> {
        self.reverse.as_deref()?.get(id)
    }

    /// Change one counter's id and the live-entry count; unchanged leaves keep their sharing.
    /// Callers enforce their UUID policy, including primary-id uniqueness, before insertion.
    fn set(&mut self, key: Key, id: Option<Uuid>) {
        let before = self.get(key);
        if before == id {
            return;
        }
        self.len = self.len + usize::from(id.is_some()) - usize::from(before.is_some());
        IdNode::set(&mut self.roots[key.0.root()], key.1, 0, id);
        if let Some(old) = before {
            self.reverse = self.reverse.as_ref().and_then(|root| reverse::Node::remove(root, old));
        }
        if let Some(id) = id {
            self.reverse = Some(reverse::Node::insert(self.reverse.as_ref(), id, key));
        }
    }
}

/// Allocate an ID without colliding with an identity already reserved in this transaction.
fn fresh_object_id(is_taken: impl Fn(Uuid) -> bool) -> Result<Uuid, CommandError> {
    loop {
        let id = crate::fresh_id()?;
        if !is_taken(id) {
            return Ok(id);
        }
    }
}

/// The canonical text form of an object handle, such as `symbol-3`.
pub fn handle((kind, counter): Key) -> String {
    format!("{}{counter}", kind.prefix())
}

/// The key changes in replaced collections; keys moved between sheets cancel out.
#[derive(Default)]
struct KeyDelta {
    created: BTreeSet<Key>,
    removed: BTreeSet<Key>,
}

impl KeyDelta {
    /// Shared collections need no reads. Changed collections with equal keys (geometry edits)
    /// need no temporary sets; a membership change only materializes these two key streams.
    fn compare<'a, T: 'a, I: Iterator<Item = u64>>(
        &mut self,
        kind: Kind,
        before: Option<&'a Arc<T>>,
        after: Option<&'a Arc<T>>,
        keys: impl Fn(&'a T) -> I,
    ) {
        if matches!((before, after), (Some(a), Some(b)) if Arc::ptr_eq(a, b)) {
            return;
        }
        let keys = &keys;
        let keys_of = |collection: Option<&'a Arc<T>>| collection.into_iter().flat_map(move |shared| keys(shared.as_ref()));
        let before_keys = || keys_of(before);
        let after_keys = || keys_of(after);
        #[cfg(test)]
        let (before_keys, after_keys) = (|| before_keys().inspect(|_| note_key_visit()), || after_keys().inspect(|_| note_key_visit()));
        if before_keys().eq(after_keys()) {
            return;
        }
        let before: BTreeSet<_> = before_keys().collect();
        let after: BTreeSet<_> = after_keys().collect();
        for &id in after.difference(&before) {
            let key = (kind, id);
            if !self.removed.remove(&key) {
                self.created.insert(key);
            }
        }
        for &id in before.difference(&after) {
            let key = (kind, id);
            if !self.created.remove(&key) {
                self.removed.insert(key);
            }
        }
    }

    /// New/deleted sheets have no matching side. A move between sheets retains the same key.
    fn sheet(&mut self, before: Option<&SchematicSheet>, after: Option<&SchematicSheet>) {
        self.compare(Kind::Symbol, before.map(|s| &s.symbols), after.map(|s| &s.symbols), |v| v.iter().map(|s| s.ordinal));
        self.compare(Kind::Wire, before.map(|s| &s.wires), after.map(|s| &s.wires), |v| v.iter().map(|w| w.ordinal));
        self.compare(Kind::Junction, before.map(|s| &s.junctions), after.map(|s| &s.junctions), |v| v.keys().copied());
        self.compare(Kind::NetLabel, before.map(|s| &s.net_labels), after.map(|s| &s.net_labels), |v| v.iter().map(|l| l.id));
        self.compare(Kind::Port, before.map(|s| &s.labels), after.map(|s| &s.labels), |v| v.iter().map(|l| l.id));
        self.compare(Kind::SheetSymbol, before.map(|s| &s.subsheets), after.map(|s| &s.subsheets), |v| v.iter().map(|s| s.id));
    }
}

#[cfg(test)]
thread_local! {
    static KEY_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn note_key_visit() {
    KEY_VISITS.set(KEY_VISITS.get() + 1);
}

impl Project {
    /// Insert or replace the part payload. Only membership changes reach UUID finalization.
    pub(crate) fn insert_component(&mut self, component: crate::PartInstance) {
        let id = component.ordinal;
        if Arc::make_mut(&mut self.components).insert(id, component).is_none() {
            self.component_id_edits.insert(id);
        }
    }

    /// Clipboard capture already filters its component payloads; record the removed keys in
    /// the same pass rather than diffing the whole global component map at publication.
    pub(crate) fn retain_components(&mut self, mut keep: impl FnMut(u64) -> bool) {
        let edits = &mut self.component_id_edits;
        Arc::make_mut(&mut self.components).retain(|&id, _| {
            if keep(id) {
                true
            } else {
                edits.insert(id);
                false
            }
        });
    }

    /// The table of object ids this snapshot carries.
    pub fn object_ids(&self) -> &ObjectIds {
        &self.object_ids
    }

    /// The UUID of a live schematic object, absent for unknown counters or raw documents.
    pub fn object_uuid(&self, kind: Kind, counter: u64) -> Option<Uuid> {
        self.object_ids.get((kind, counter))
    }

    /// Whether this is a current project with a schematic ID table, even when it is empty.
    pub fn saves_object_ids(&self) -> bool {
        self.object_ids.initialized
    }

    /// Assign UUIDs at open, never while merely validating raw documents.
    pub(crate) fn initialize_object_ids(&mut self) -> Result<(), CommandError> {
        if self.saves_object_ids() {
            return Ok(());
        }
        if self.layout.is_none() {
            *self = self.with_board_folders(".").map_err(CommandError::InvalidParams)?;
        }
        if !self.has_sheet_occurrences() {
            *self = self.with_sheet_occurrences().map_err(CommandError::InvalidParams)?;
        }
        let reserved = self.reserved_object_ids();
        let mut table = ObjectIds::initialized();
        for key in self.object_keys() {
            let id = fresh_object_id(|id| reserved.contains(&id) || table.resolve(id).is_some())?;
            table.set(key, Some(id));
        }
        self.object_ids = Arc::new(table);
        self.component_id_edits.clear();
        Ok(())
    }

    /// Every live schematic object: part instances first, then the collections of each sheet.
    pub fn object_keys(&self) -> impl Iterator<Item = Key> + '_ {
        let part_instances = self.components.keys().map(|&id| (Kind::PartInstance, id));
        let sheets = self.sheets.iter().flat_map(|sheet| {
            sheet
                .symbols
                .iter()
                .map(|symbol| (Kind::Symbol, symbol.ordinal))
                .chain(sheet.wires.iter().map(|wire| (Kind::Wire, wire.ordinal)))
                .chain(sheet.junctions.keys().map(|&id| (Kind::Junction, id)))
                .chain(sheet.net_labels.iter().map(|label| (Kind::NetLabel, label.id)))
                .chain(sheet.labels.iter().map(|label| (Kind::Port, label.id)))
                .chain(sheet.subsheets.iter().map(|block| (Kind::SheetSymbol, block.id)))
        });
        let keys = part_instances.chain(sheets);
        #[cfg(test)]
        let keys = keys.inspect(|_| note_key_visit());
        keys
    }

    /// Find the live object named by a stored UUID. Deleted IDs do not resolve.
    pub fn resolve_object_uuid(&self, id: Uuid) -> Option<Key> {
        self.object_ids.resolve(id)
    }

    /// Project and sheet identifiers are reserved separately from the object indexes.
    fn reserved_object_ids(&self) -> BTreeSet<Uuid> {
        self.sheets.iter().map(|sheet| sheet.sheet_id).chain([self.id]).collect()
    }

    /// Give every object this edit created a random id and hold it, so undo, redo and saves
    /// keep it. Existing objects retain their ids; allocation avoids the preceding snapshot's
    /// schematic ids, the current project and sheet ids, and ids drawn by this edit.
    pub(crate) fn assign_object_ids(&mut self, previous: Option<&Project>) -> Result<(), CommandError> {
        let Some(previous) = previous.filter(|previous| previous.same_document(self)) else {
            return Ok(());
        };
        if !self.saves_object_ids() {
            if self.component_id_edits.is_empty()
                && Arc::ptr_eq(&self.components, &previous.components)
                && Arc::ptr_eq(&self.sheets, &previous.sheets)
            {
                return Ok(());
            }
            return self.initialize_object_ids();
        }
        let mut delta = KeyDelta::default();
        // Component payloads still use the upstream global map, but UUID maintenance reads
        // only keys marked by membership mutators. A batched add/remove cancels by lookup.
        for id in std::mem::take(&mut self.component_id_edits) {
            #[cfg(test)]
            note_key_visit();
            let key = (Kind::PartInstance, id);
            match (self.components.contains_key(&id), self.object_ids.get(key).is_some()) {
                (true, false) => {
                    delta.created.insert(key);
                }
                (false, true) => {
                    delta.removed.insert(key);
                }
                _ => {}
            }
        }
        if !Arc::ptr_eq(&self.sheets, &previous.sheets) {
            let mut previous_sheets: BTreeMap<_, _> = previous.sheets.iter().map(|sheet| (sheet.sheet_id, sheet)).collect();
            for sheet in self.sheets.iter() {
                delta.sheet(previous_sheets.remove(&sheet.sheet_id), Some(sheet));
            }
            for sheet in previous_sheets.into_values() {
                delta.sheet(Some(sheet), None);
            }
        }
        if delta.created.is_empty() && delta.removed.is_empty() {
            return Ok(());
        }
        let mut table = ObjectIds::clone(&self.object_ids);
        for key in delta.removed {
            table.set(key, None);
        }
        let reserved = self.reserved_object_ids();
        for key in delta.created {
            if table.get(key).is_none() {
                // The preceding snapshot also disallows an ID deleted in this same edit.
                let id = fresh_object_id(|id| reserved.contains(&id) || table.resolve(id).is_some() || previous.object_ids.resolve(id).is_some())?;
                table.set(key, Some(id));
            }
        }
        self.object_ids = Arc::new(table);
        Ok(())
    }

    /// Resolve the owner of a typed public net address without changing its project/scope keys.
    pub(crate) fn resolve_net_anchor_owner(&self, value: &Value) -> Result<u64, CommandError> {
        let (kind, uuid) = parse_net_anchor_owner(value)?;
        self.resolve_parsed_net_anchor_owner(kind, uuid)
    }

    /// Resolve a syntax-checked net anchor owner UUID against this project's object index.
    fn resolve_parsed_net_anchor_owner(&self, kind: crate::nets::AnchorKind, uuid: Uuid) -> Result<u64, CommandError> {
        let (owner, counter) =
            self.resolve_object_uuid(uuid).ok_or_else(|| CommandError::NotFound(format!("no schematic object has UUID {uuid}")))?;
        if owner != kind.owner_kind() {
            return Err(CommandError::InvalidParams("net anchor owner UUID names an object of the wrong kind".into()));
        }
        Ok(counter)
    }

    /// Serialize editor-owned selections and endpoints as public command arguments. The
    /// editor stores local counters for geometry; wire protocol clients must send UUIDs.
    pub fn editor_command_params<'a>(&self, id: &str, params: &'a Value) -> Cow<'a, Value> {
        let Some(command) = crate::command(id) else { return Cow::Borrowed(params) };
        match map_address_params::<Infallible>(
            params,
            |name| command.params.iter().find(|param| param.name == name).map(|param| param.kind.schema()),
            |text, kinds| {
                Ok(kinds.iter().find_map(|&kind| {
                    let counter = kind.parse_handle(text)?;
                    self.object_uuid(kind, counter).map(|id| id.to_string())
                }))
            },
            |value| Ok(serde_json::from_value::<crate::nets::Anchor>(value.clone()).ok().and_then(|a| a.command_value(self))),
        ) {
            Ok(mapped) => mapped,
            Err(never) => match never {},
        }
    }
}

/// Which schematic addresses a command accepts.
///
/// Command API version 2 takes permanent UUIDs only. Requests stating version 1, or no version
/// on a backend that still serves version 1 clients, may also name an object by its display
/// handle (`symbol-3`); both forms of one object give the same result. In-process callers get
/// the version 1 window by default. Every MCP or live request runs under the mode of its stated
/// version, on each path that resolves addresses: direct execution, deferred copper edits,
/// footprint updates, design checks and window selections.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AddressMode {
    /// A display handle or a permanent UUID.
    #[default]
    HandleOrUuid,
    /// Permanent UUIDs only; a display handle is refused.
    UuidOnly,
}

/// Validate a net anchor's kind discriminator and permanent owner UUID without consulting a project.
fn parse_net_anchor_owner(value: &Value) -> Result<(crate::nets::AnchorKind, Uuid), CommandError> {
    let kind: crate::nets::AnchorKind =
        serde_json::from_value(value["kind"].clone()).map_err(|_| CommandError::InvalidParams("invalid net anchor kind".into()))?;
    let uuid = value["object"]
        .as_str()
        .and_then(parse_uuid)
        .ok_or_else(|| CommandError::InvalidParams("expected a permanent UUID for the net anchor owner".into()))?;
    Ok((kind, uuid))
}

/// Resolve public UUID addresses while leaving ordinary strings and other fields alone. Under
/// [`AddressMode::HandleOrUuid`] an address that is not a UUID, and a net anchor whose owner is
/// a counter, pass through unchanged for the handler's own checks.
/// Each lookup, including nested selections and endpoints, reads the snapshot's reverse index.
pub(crate) fn resolve_uuid_params<'a>(
    project: Option<&Project>,
    params: &'a Value,
    mode: AddressMode,
    schema: impl Fn(&str) -> Option<Value>,
) -> Result<Cow<'a, Value>, CommandError> {
    let handles = mode == AddressMode::HandleOrUuid;
    map_address_params(
        params,
        schema,
        |text, kinds| {
            if handles && parse_uuid(text).is_none() {
                return Ok(None);
            }
            let id = parse_uuid(text).ok_or_else(|| CommandError::InvalidParams("expected a permanent schematic UUID".into()))?;
            let project = project.ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
            let key = project.resolve_object_uuid(id).ok_or_else(|| CommandError::NotFound(format!("no schematic object has UUID {id}")))?;
            if !kinds.contains(&key.0) {
                return Err(CommandError::InvalidParams(format!("schematic UUID {id} names an object of the wrong kind")));
            }
            Ok(Some(handle(key)))
        },
        |value| {
            if handles && value["object"].is_u64() {
                return Ok(None);
            }
            let (kind, uuid) = parse_net_anchor_owner(value)?;
            let project = project.ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
            let counter = project.resolve_parsed_net_anchor_owner(kind, uuid)?;
            let mut resolved = value.clone();
            resolved["object"] = serde_json::json!(counter);
            Ok(Some(resolved))
        },
    )
}

/// The schematic address schema for window selection commands that accept permanent UUIDs.
fn window_selection_schema(command: &str) -> Option<(&'static str, Value)> {
    let handle = |prefix: &str| serde_json::json!({"type":"string","pattern":format!("^{prefix}[1-9][0-9]*$")});
    match command {
        "view.select" => Some((
            "items",
            serde_json::json!({"type":"object","properties":{
                "symbols":{"type":"array","items":handle(Kind::Symbol.prefix())},
                "wires":{"type":"array","items":handle(Kind::Wire.prefix())},
                "net_labels":{"type":"array","items":handle(Kind::NetLabel.prefix())},
                "no_connects":{"type":"array","items":{"oneOf":[
                    {"type":"object","properties":{"part":handle(Kind::PartInstance.prefix())}},
                    {"type":"object","properties":{"junction":handle(Kind::Junction.prefix())}}]}}}}),
        )),
        "view.select_inspection" => Some((
            "targets",
            serde_json::json!({"type":"array","items":{"oneOf":[
                {"type":"object","properties":{"symbol":handle(Kind::Symbol.prefix())}}]}}),
        )),
        _ => None,
    }
}

/// Validate schematic address vocabulary in `view.select` or `view.select_inspection` without
/// consulting a project, rewriting valid UUIDs to distinct canonical placeholder handles so
/// structural parsers can run before project, view, revision and ownership checks.
///
/// # Errors
/// Under [`AddressMode::UuidOnly`], any non-UUID string at a schematic address slot fails with
/// `invalid_params`.
pub fn check_window_selection_addresses<'a>(command: &str, params: &'a Value, mode: AddressMode) -> Result<Cow<'a, Value>, CommandError> {
    let Some((name, schema)) = window_selection_schema(command) else {
        return Ok(Cow::Borrowed(params));
    };
    let handles = mode == AddressMode::HandleOrUuid;
    let mut used = BTreeSet::new();
    if handles {
        match map_address_params::<Infallible>(
            params,
            |param| (param == name).then(|| schema.clone()),
            |text, kinds| {
                if parse_uuid(text).is_none()
                    && let Some(counter) = kinds.iter().find_map(|kind| kind.parse_handle(text))
                {
                    used.insert(counter);
                }
                Ok(None)
            },
            |_| Ok(None),
        ) {
            Ok(_) => {}
            Err(never) => match never {},
        }
    }
    let mut assigned = BTreeMap::new();
    let mut next = 1_u64;
    map_address_params(
        params,
        |param| (param == name).then(|| schema.clone()),
        |text, kinds| {
            if handles && parse_uuid(text).is_none() {
                return Ok(None);
            }
            let id = parse_uuid(text).ok_or_else(|| CommandError::InvalidParams("expected a permanent schematic UUID".into()))?;
            let Some(&kind) = kinds.first() else {
                return Ok(None);
            };
            let counter = *assigned.entry((kind, id)).or_insert_with(|| {
                while used.contains(&next) {
                    next += 1;
                }
                let value = next;
                next += 1;
                value
            });
            Ok(Some(handle((kind, counter))))
        },
        |_| Ok(None),
    )
}

impl Project {
    /// Rewrite permanent UUIDs in a schematic window selection (`view.select` items or
    /// `view.select_inspection` targets) to the display handles the editor selects by. Handles
    /// stay as they are under [`AddressMode::HandleOrUuid`], so both forms of one object select
    /// the same thing; [`AddressMode::UuidOnly`] refuses a handle as other commands do.
    ///
    /// # Errors
    /// A UUID that names no object, or an object of another kind, is refused, and so is a handle
    /// under [`AddressMode::UuidOnly`].
    pub fn window_selection_handles<'a>(&self, command: &str, params: &'a Value, mode: AddressMode) -> Result<Cow<'a, Value>, CommandError> {
        let Some((name, schema)) = window_selection_schema(command) else {
            return Ok(Cow::Borrowed(params));
        };
        resolve_uuid_params(Some(self), params, mode, |param| (param == name).then(|| schema.clone()))
    }
}

/// Map only strings at schematic address positions of the internal command schema.
fn map_address_params<'a, E>(
    params: &'a Value,
    schema: impl Fn(&str) -> Option<Value>,
    mut map: impl FnMut(&str, &[Kind]) -> Result<Option<String>, E>,
    mut anchor: impl FnMut(&Value) -> Result<Option<Value>, E>,
) -> Result<Cow<'a, Value>, E> {
    let Some(object) = params.as_object() else { return Ok(Cow::Borrowed(params)) };
    let mut resolved = None;
    for (name, value) in object {
        if let Some(schema) = schema(name)
            && let Some(rewritten) = map_addresses(value, &[&schema], &mut map, &mut anchor)?
        {
            resolved.get_or_insert_with(|| object.clone()).insert(name.clone(), rewritten);
        }
    }
    Ok(resolved.map_or(Cow::Borrowed(params), |object| Cow::Owned(Value::Object(object))))
}

/// Traverse schema alternatives and the corresponding argument tree in lockstep.
fn map_addresses<E>(
    value: &Value,
    schemas: &[&Value],
    map: &mut impl FnMut(&str, &[Kind]) -> Result<Option<String>, E>,
    anchor: &mut impl FnMut(&Value) -> Result<Option<Value>, E>,
) -> Result<Option<Value>, E> {
    let mut alternatives = Vec::new();
    for schema in schemas {
        alternatives_of(schema, &mut alternatives);
    }
    match value {
        Value::String(text) => {
            let kinds: Vec<Kind> = alternatives.iter().filter_map(|schema| schema.get("pattern")?.as_str()).flat_map(handle_kinds).collect();
            if kinds.is_empty() { Ok(None) } else { Ok(map(text, &kinds)?.map(Value::String)) }
        }
        Value::Array(items) => {
            let inner: Vec<&Value> = alternatives.iter().filter_map(|schema| schema.get("items")).collect();
            if inner.is_empty() {
                return Ok(None);
            }
            let mut changed = None;
            for (i, item) in items.iter().enumerate() {
                if let Some(rewritten) = map_addresses(item, &inner, map, anchor)? {
                    changed.get_or_insert_with(|| items.clone())[i] = rewritten;
                }
            }
            Ok(changed.map(Value::Array))
        }
        Value::Object(object) => {
            // A typed net anchor's discriminator determines what kind of owner the UUID names.
            // Ordinary terminal/label alternatives do not carry an object or occurrence field.
            if object.contains_key("object")
                && alternatives.iter().any(|schema| schema["properties"]["object"]["pattern"].as_str() == Some(UUID_PATTERN))
            {
                return anchor(value);
            }
            let mut changed = None;
            for (name, item) in object {
                let inner: Vec<&Value> = alternatives
                    .iter()
                    .filter_map(|schema| {
                        schema.get("properties").and_then(|properties| properties.get(name)).or_else(|| schema.get("additionalProperties"))
                    })
                    .filter(|schema| schema.is_object())
                    .collect();
                if !inner.is_empty()
                    && let Some(rewritten) = map_addresses(item, &inner, map, anchor)?
                {
                    changed.get_or_insert_with(|| object.clone()).insert(name.clone(), rewritten);
                }
            }
            Ok(changed.map(Value::Object))
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
impl crate::Session {
    /// Route fixture-local selections through the same UUID serialization as the editor.
    /// Tests exercising public requests or errors at the address boundary use apply/execute directly.
    pub(crate) fn apply_fixture(&mut self, id: &str, params: &Value) -> Result<u64, CommandError> {
        let params = self.project().map_or(Cow::Borrowed(params), |project| project.editor_command_params(id, params));
        self.apply(id, params.as_ref())
    }

    pub(crate) fn execute_fixture(&mut self, id: &str, params: &Value) -> Result<Value, CommandError> {
        let params = self.project().map_or(Cow::Borrowed(params), |project| project.editor_command_params(id, params));
        self.execute(id, params.as_ref())
    }
}

#[cfg(test)]
impl Project {
    /// Model a raw upstream snapshot with no schematic UUID table in codec tests.
    pub(crate) fn without_held_ids(&self) -> Arc<Project> {
        let mut project = self.clone();
        project.object_ids = Arc::default();
        Arc::new(project)
    }

    /// This project with a random id held by every object, in the storage layout that saves
    /// them: a project whose objects were all created by commands.
    pub(crate) fn holding_ids(&self) -> Arc<Project> {
        let mut project = self.clone();
        project.initialize_object_ids().unwrap();
        Arc::new(project)
    }
}

/// Inspection without the UUIDs of schematic objects, for comparing a project with its copy
/// through the older single-document file, which saves none.
#[cfg(test)]
pub(crate) fn without_object_uuids(mut value: Value) -> Value {
    /// Remove `uuid` from every object whose `id` is a schematic object handle, at any depth.
    fn strip(value: &mut Value) {
        match value {
            Value::Object(object) => {
                let named = object
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| Kind::ALL.into_iter().any(|kind| id.strip_prefix(kind.prefix()).is_some_and(|n| n.parse::<u64>().is_ok())));
                if named {
                    object.remove("uuid");
                }
                object.values_mut().for_each(strip);
            }
            Value::Array(items) => items.iter_mut().for_each(strip),
            _ => {}
        }
    }
    strip(&mut value);
    value
}

/// Collect `schema` and, through `anyOf`, `oneOf`, `allOf` and `then`, every branch it allows.
fn alternatives_of<'a>(schema: &'a Value, into: &mut Vec<&'a Value>) {
    into.push(schema);
    for key in ["anyOf", "oneOf", "allOf"] {
        for alternative in schema.get(key).and_then(Value::as_array).into_iter().flatten() {
            alternatives_of(alternative, into);
        }
    }
    if let Some(then) = schema.get("then") {
        alternatives_of(then, into);
    }
}

/// The schematic object kinds whose handles a schema pattern accepts, such as `symbol-` for
/// `^symbol-[1-9][0-9]*$` and two kinds for `^(sheet-symbol|label)-[1-9][0-9]*$`. Other
/// patterns accept no object handle.
pub(crate) fn handle_kinds(pattern: &str) -> Vec<Kind> {
    let Some(stem) = pattern.strip_prefix('^').and_then(|rest| rest.strip_suffix("[1-9][0-9]*$")) else {
        return Vec::new();
    };
    let prefixes: Vec<String> = match stem.strip_prefix('(').and_then(|rest| rest.strip_suffix(")-")) {
        Some(group) => group.split('|').map(|name| format!("{name}-")).collect(),
        None => vec![stem.to_owned()],
    };
    Kind::ALL.into_iter().filter(|kind| prefixes.iter().any(|prefix| prefix == kind.prefix())).collect()
}

/// The public spelling of a permanent schematic UUID.
pub(crate) const UUID_PATTERN: &str = "^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$";

/// JSON schema for the canonical permanent object address required by command API 2.
pub fn schematic_uuid_schema() -> Value {
    serde_json::json!({"type":"string","format":"uuid","minLength":36,"maxLength":36,"pattern":UUID_PATTERN})
}

/// Parse only the canonical lower-case hyphenated form that inspection reports.
pub(crate) fn parse_uuid(text: &str) -> Option<Uuid> {
    if text.len() != 36 {
        return None;
    }
    Uuid::parse_str(text).ok().filter(|id| id.hyphenated().to_string() == text)
}
