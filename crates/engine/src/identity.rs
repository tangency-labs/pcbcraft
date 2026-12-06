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

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[cfg(test)]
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
            // Reference-only board relation edits do not touch the schematic or physical
            // board, so a legacy project keeps its project.json and watermark untouched.
            if !Arc::ptr_eq(&previous.board, &self.board)
                && previous.board.same_physical(&self.board)
                && Arc::ptr_eq(&previous.sheets, &self.sheets)
                && Arc::ptr_eq(&previous.components, &self.components)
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
