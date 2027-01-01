//! Three-way merge of JSON documents whose lists hold identified records.
use super::{Cause, Conflict, Parsed, Side};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Lists whose records merge field by field. A record of any other list is one unit, because its
/// fields describe one shape: half of each side's track would be a track nobody drew.
const FIELDWISE: &[&str] = &["components", "footprints", "symbols"];
/// Lists whose items identify themselves: plain object numbers, and the project's ascending
/// registry of assembly variant UUIDs.
const SELF_IDENTIFIED: &[&str] = &["no_connect_ends", "assembly_variants"];
/// Compact part-group memberships index a group dictionary by position, so the dictionary and
/// the rows that point into it only make sense together and merge as one unit.
const COMPACT_MEMBERSHIPS: &str = "compact_part_group_memberships";
/// Lists that the writer omits when empty and the reader refuses as an empty array, such as a
/// board's tracks and a sheet's drawings. Other lists, such as a sheet's wires, are always written.
const OMITTED_WHEN_EMPTY: &[&str] = &[
    "zones",
    "waivers",
    "arcs",
    "teardrops",
    "tracks",
    "vias",
    "graphics",
    "texts",
    "no_connect_ends",
    "buses",
    "bus_entries",
    "assembly_variants",
    "print_sets",
    "part_group_memberships",
    "schematic_directives",
    TIES,
];
/// The project's decoupling record, which is omitted while it holds no tie and no default distance.
const DECOUPLING: &str = "decoupling";
/// The decoupling ties in that record, one per capacitor.
const TIES: &str = "ties";
/// The replies of a review comment, which are read in the order they were written.
const REPLIES: &str = "replies";
/// Fields that together say where an object is. They are taken from one side.
const POSE: &[&str] = &["x_nm", "y_nm", "rotation", "bottom", "mirrored"];

/// Collects conflicts and settles them for a preferred side.
pub(super) struct Merger {
    prefer: Option<Side>,
    references: BTreeMap<u64, String>,
    conflicts: Vec<Conflict>,
}

impl Merger {
    /// `documents` supply the references that conflicts name parts by.
    pub fn new(prefer: Option<Side>, documents: [&Parsed; 3]) -> Self {
        let parts = documents.into_iter().filter_map(|documents| documents.get(super::ENTRY_POINT)?.get("components")?.as_array()).flatten();
        let references = parts.filter_map(|part| Some((part["id"].as_u64()?, part["reference"].as_str()?.to_owned()))).collect();
        Self { prefer, references, conflicts: Vec::new() }
    }

    pub fn report(&mut self, conflict: Conflict) {
        self.conflicts.push(conflict);
    }

    /// Open conflicts, and those settled for the preferred side. One of the two is empty.
    pub fn finish(self) -> (Vec<Conflict>, Vec<Conflict>) {
        if self.prefer.is_some() { (Vec::new(), self.conflicts) } else { (self.conflicts, Vec::new()) }
    }

    /// The side to continue with after a conflict. Without a preference the result is dropped.
    fn settled<T>(&self, ours: T, theirs: T) -> T {
        if self.prefer == Some(Side::Theirs) { theirs } else { ours }
    }

    /// Merge one file that is compared only as a whole.
    pub fn bytes<'v>(
        &mut self,
        path: &str,
        base: Option<&'v Vec<u8>>,
        ours: Option<&'v Vec<u8>>,
        theirs: Option<&'v Vec<u8>>,
    ) -> Option<&'v Vec<u8>> {
        if ours == theirs || theirs == base {
            return ours;
        }
        if ours == base {
            return theirs;
        }
        self.report(Conflict { object: format!("The file {path}"), cause: cause(ours.is_none(), theirs.is_none(), Vec::new()) });
        self.settled(ours, theirs)
    }

    /// Merge one document. `None` means that the file is absent.
    pub fn document(&mut self, path: &str, base: Option<&Value>, ours: Option<&Value>, theirs: Option<&Value>) -> Option<Value> {
        // Pinned definitions are immutable, so two different files under one name are two parts.
        if path.starts_with("library/") || [ours, theirs].contains(&None) {
            return self.unit(&format!("The file {path}"), base, ours, theirs);
        }
        self.fields(path, "", base, ours, theirs)
    }

    /// Take the changed side of something that cannot be split.
    fn unit(&mut self, object: &str, base: Option<&Value>, ours: Option<&Value>, theirs: Option<&Value>) -> Option<Value> {
        if let Some(value) = one_side(base, ours, theirs) {
            return value.cloned();
        }
        self.report(Conflict { object: object.to_owned(), cause: cause(ours.is_none(), theirs.is_none(), Vec::new()) });
        self.settled(ours, theirs).cloned()
    }

    /// Merge the value of `key` in the document at `path`. `None` omits the field: it is absent
    /// after the merge, or a list in [`OMITTED_WHEN_EMPTY`] or a decoupling record that the merge
    /// emptied.
    fn fields(&mut self, path: &str, key: &str, base: Option<&Value>, ours: Option<&Value>, theirs: Option<&Value>) -> Option<Value> {
        if let Some(value) = one_side(base, ours, theirs) {
            return value.cloned();
        }
        let object = if key.is_empty() { format!("The file {path}") } else { format!("`{key}` in {path}") };
        match (ours, theirs) {
            // The writer picks the lowest format that holds the records, so the higher one is
            // needed for what its side added. When the merged records need another format, a
            // later one for both sides' additions or an earlier one after removals, opening the
            // result tries those (see `open_merged`).
            (Some(Value::String(left)), Some(Value::String(right))) if key == "format" => Some(Value::String(newer(left, right).to_owned())),
            // Replaced afterwards, see `accepted_state`.
            (Some(Value::Object(left)), Some(Value::Object(right))) if key == "baseline" => Some(self.baseline(base, left, right)),
            (Some(Value::Object(_)), Some(Value::Object(_))) if key == COMPACT_MEMBERSHIPS => self.unit(&object, base, ours, theirs),
            (Some(Value::Object(left)), Some(Value::Object(right))) => {
                let base = base.and_then(Value::as_object);
                let keys: BTreeSet<&String> = left.keys().chain(right.keys()).collect();
                let merged = keys.into_iter().filter_map(|name| {
                    let value = self.fields(path, name, base.and_then(|base| base.get(name)), left.get(name), right.get(name))?;
                    Some((name.clone(), value))
                });
                let merged: Map<String, Value> = merged.collect();
                (key != DECOUPLING || !merged.is_empty()).then_some(Value::Object(merged))
            }
            // A copy that removed its last tie and default distance omits the record, which is the
            // same as an empty one: the other copy's new ties still merge one by one.
            (None, Some(Value::Object(_))) | (Some(Value::Object(_)), None) if key == DECOUPLING => {
                let empty = Value::Object(Map::new());
                self.fields(path, key, base, Some(ours.unwrap_or(&empty)), Some(theirs.unwrap_or(&empty)))
            }
            (Some(Value::Array(left)), Some(Value::Array(right))) => {
                let empty = Vec::new();
                let before = base.and_then(Value::as_array).unwrap_or(&empty);
                match (records(key, before), records(key, left), records(key, right)) {
                    (Some(before), Some(left), Some(right)) => {
                        let merged = self.list(key, &before, &left, &right);
                        // Both sides deleted the last records between them: omit the list as
                        // the writer does.
                        (!merged.is_empty() || !OMITTED_WHEN_EMPTY.contains(&key)).then_some(Value::Array(merged))
                    }
                    _ => self.unit(&object, base, ours, theirs),
                }
            }
            // A list that one side emptied or started is a list without records there.
            (None, Some(Value::Array(_))) | (Some(Value::Array(_)), None) if base.is_none_or(Value::is_array) => {
                let empty = Value::Array(Vec::new());
                let merged = self.fields(path, key, base, Some(ours.unwrap_or(&empty)), Some(theirs.unwrap_or(&empty)))?;
                merged.as_array().is_some_and(|items| !items.is_empty()).then_some(merged)
            }
            _ => self.unit(&object, base, ours, theirs),
        }
    }

    /// Merge two lists of records by identity. The order is by identity when every input has it,
    /// and otherwise the first copy's order with the other's additions at the end. Replies to a
    /// review comment keep the base's order, followed by both copies' new ones by their time.
    fn list(&mut self, list: &str, base: &[(Key, &Value)], ours: &[(Key, &Value)], theirs: &[(Key, &Value)]) -> Vec<Value> {
        let index = |records: &[(Key, &Value)]| records.iter().map(|(key, value)| (key.clone(), (*value).clone())).collect::<BTreeMap<_, _>>();
        let (before, left, right) = (index(base), index(ours), index(theirs));
        let mut keys: Vec<&Key> = ours.iter().chain(theirs).map(|(key, _)| key).collect();
        let sorted = [base, ours, theirs].iter().all(|records| records.windows(2).all(|pair| pair[0].0 < pair[1].0));
        let mut seen = BTreeSet::new();
        keys.retain(|key| seen.insert(*key));
        if list == REPLIES {
            keys.sort_by_key(|key| {
                let written = || left.get(*key).or_else(|| right.get(*key)).and_then(|reply| reply["created"].as_str());
                (!before.contains_key(*key)).then(written)
            });
        } else if sorted {
            keys.sort();
        }
        keys.into_iter()
            .filter_map(|key| {
                let (base, ours, theirs) = (before.get(key), left.get(key), right.get(key));
                let name = self.name(list, key, [ours, theirs, base].into_iter().flatten().next());
                match (ours, theirs) {
                    (Some(Value::Object(left)), Some(Value::Object(right))) if FIELDWISE.contains(&list) => {
                        self.record(&name, base.and_then(Value::as_object), left, right).map(Value::Object)
                    }
                    _ => self.unit(&name, base, ours, theirs),
                }
            })
            .collect()
    }

    /// Merge one record field by field, with at most one conflict that names every field.
    fn record(
        &mut self,
        name: &str,
        base: Option<&Map<String, Value>>,
        ours: &Map<String, Value>,
        theirs: &Map<String, Value>,
    ) -> Option<Map<String, Value>> {
        let before = |key: &str| base.and_then(|base| base.get(key));
        let pose = |fields: &Map<String, Value>| POSE.iter().map(|key| fields.get(*key).cloned()).collect::<Vec<_>>();
        let (old, left, right) = (base.map(pose), pose(ours), pose(theirs));
        let mut clashes = Vec::new();
        let from_theirs = if left == right || Some(&right) == old.as_ref() {
            false
        } else if Some(&left) == old.as_ref() {
            true
        } else {
            clashes.push("position".to_owned());
            self.settled(false, true)
        };
        let mut merged = Map::new();
        let keys: BTreeSet<&String> = ours.keys().chain(theirs.keys()).collect();
        for key in keys {
            let (left, right) = (ours.get(key), theirs.get(key));
            let value = if POSE.contains(&key.as_str()) {
                if from_theirs { right } else { left }
            } else {
                one_side(before(key), left, right).unwrap_or_else(|| {
                    clashes.push(key.clone());
                    self.settled(left, right)
                })
            };
            merged.extend(value.map(|value| (key.clone(), value.clone())));
        }
        if !clashes.is_empty() {
            self.report(Conflict { object: name.to_owned(), cause: Cause::Changed(clashes) });
        }
        Some(merged)
    }

    /// Combine the parts of two accepted states by component. Nets are rebuilt by the caller.
    /// Each part's accepted package, or its absence, is merged against the base: a part only one
    /// copy changed takes that copy's row, and two different changes are a conflict. Other
    /// copied fields, such as the value, are not compared, because accepting copies them from the
    /// merged schematic.
    fn baseline(&mut self, base: Option<&Value>, ours: &Map<String, Value>, theirs: &Map<String, Value>) -> Value {
        let empty = Map::new();
        let parts = |state: Option<&Value>| state.and_then(|state| state.get("components")?.as_object()).cloned().unwrap_or_default();
        let before = parts(base);
        let left = ours.get("components").and_then(Value::as_object).unwrap_or(&empty);
        let right = theirs.get("components").and_then(Value::as_object).unwrap_or(&empty);
        let keys: BTreeSet<&String> = left.keys().chain(right.keys()).collect();
        let components = keys.into_iter().filter_map(|key| {
            let name = format!("The accepted package of {}", self.part(key.parse().unwrap_or_default()));
            let package = |part: Option<&Value>| part.and_then(|part| part.get("package")).cloned();
            let (base, ours, theirs) = (before.get(key), left.get(key), right.get(key));
            // Reference, value and the other copied fields come from the schematic again, so only
            // the accepted package, or the part's presence, is compared with the base.
            let choice = |part: Option<&Value>| part.map(|part| package(Some(part)));
            let (old, mine, other) = (choice(base), choice(ours), choice(theirs));
            let value = if mine == other || other == old {
                ours.cloned()
            } else if mine == old {
                theirs.cloned()
            } else {
                self.report(Conflict { object: name, cause: cause(ours.is_none(), theirs.is_none(), Vec::new()) });
                self.settled(ours, theirs).cloned()
            };
            value.map(|value| (key.clone(), value))
        });
        let components: Map<String, Value> = components.collect();
        let mut merged = ours.clone();
        merged.insert("components".into(), Value::Object(components));
        Value::Object(merged)
    }

    /// `R1 (component-5)`, or the plain ID for a part without a known reference.
    fn part(&self, id: u64) -> String {
        match self.references.get(&id) {
            Some(reference) => format!("{reference} (component-{id})"),
            None => format!("component-{id}"),
        }
    }

    /// A record in words.
    fn name(&self, list: &str, key: &Key, record: Option<&Value>) -> String {
        let reference = record.and_then(|record| self.references.get(&record.get("component")?.as_u64()?));
        let with = |text: String| reference.map_or(text.clone(), |reference| format!("{text} of {reference}"));
        match (list, key) {
            ("components", Key::Number(id)) => self.part(*id),
            ("footprints", Key::Number(id)) => with(format!("footprint-{id}")),
            ("symbols", Key::Number(id)) => with(format!("symbol-{id}")),
            (TIES, Key::Number(id)) => format!("The decoupling tie of {}", self.part(*id)),
            (_, Key::Number(id)) => format!("object {id} in `{list}`"),
            (_, Key::Text(id)) => format!("{id} in `{list}`"),
            (_, Key::Pair(part, group)) => format!("part instance {part} in group {group} in `{list}`"),
        }
    }
}

/// The identity of a record in its list.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Number(u64),
    Text(String),
    /// A membership row, by part instance and then group, the order in which they are saved.
    Pair(Box<Key>, Box<Key>),
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Number(id) => write!(f, "{id}"),
            Self::Text(id) => write!(f, "{id}"),
            Self::Pair(first, second) => write!(f, "{first}/{second}"),
        }
    }
}

/// Every record of a list with its identity, or `None` when the list is not a set of identified
/// records: a path's points, for example, are one shape. A record is identified by its `id` or
/// `component`, a decoupling tie by its `capacitor`, a part-group membership row by its
/// `part_instance` and `group` together, and an item of a list in [`SELF_IDENTIFIED`] by itself.
fn records<'v>(list: &str, items: &'v [Value]) -> Option<Vec<(Key, &'v Value)>> {
    let scalar = |id: &Value| match id {
        Value::Number(id) => id.as_u64().map(Key::Number),
        Value::String(id) => Some(Key::Text(id.clone())),
        _ => None,
    };
    let identity = |item: &Value| match item {
        Value::Object(fields) if list == TIES => scalar(fields.get("capacitor")?),
        Value::Object(fields) => match (fields.get("id").or_else(|| fields.get("component")), fields.get("part_instance"), fields.get("group")) {
            (Some(id), _, _) => scalar(id),
            (None, Some(part), Some(group)) => Some(Key::Pair(Box::new(scalar(part)?), Box::new(scalar(group)?))),
            _ => None,
        },
        Value::Number(_) | Value::String(_) if SELF_IDENTIFIED.contains(&list) => scalar(item),
        _ => None,
    };
    let records: Vec<_> = items.iter().map(|item| Some((identity(item)?, item))).collect::<Option<_>>()?;
    let distinct: BTreeSet<&Key> = records.iter().map(|(key, _)| key).collect();
    (distinct.len() == records.len()).then_some(records)
}

/// The result when at most one side changed, where the inner `None` is an absent value.
fn one_side<'v>(base: Option<&'v Value>, ours: Option<&'v Value>, theirs: Option<&'v Value>) -> Option<Option<&'v Value>> {
    if ours == theirs || theirs == base {
        Some(ours)
    } else if ours == base {
        Some(theirs)
    } else {
        None
    }
}

/// The cause of a conflict from which sides are absent.
fn cause(ours_absent: bool, theirs_absent: bool, fields: Vec<String>) -> Cause {
    match (ours_absent, theirs_absent) {
        (true, _) => Cause::Deleted(Side::Ours),
        (_, true) => Cause::Deleted(Side::Theirs),
        _ => Cause::Changed(fields),
    }
}

/// The format tag with the higher number, such as `pcbcraft-sheet/12` over `pcbcraft-sheet/6`.
fn newer<'v>(ours: &'v str, theirs: &'v str) -> &'v str {
    let number = |format: &str| format.rsplit_once('/').and_then(|(_, number)| number.parse::<u32>().ok());
    if number(theirs) > number(ours) { theirs } else { ours }
}
