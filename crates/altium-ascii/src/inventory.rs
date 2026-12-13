//! An inventory of what a file holds and how much of it the importer reads.
//!
//! Every record with a kind is classified against a [`Catalog`] as read, known but not read,
//! or unknown; records without a kind are counted separately. On read kinds, every property is
//! classified the same way, while properties of records whose kind is not read are not
//! inspected or counted. Record kinds and unread properties of read kinds are listed
//! individually when they fit the inventory's name budgets; occurrences that do not fit are
//! still counted in overflow totals.
//!
//! The [`Inventory`] is a plain value that serialises with serde, ready to be embedded in an
//! import report.

use std::collections::BTreeMap;
use std::io::BufRead;

use serde::Serialize;

use crate::framing::{Dialect, FrameError, Limits, Record, Records};

/// The maximum number of entries in each of the inventory's two name tables.
pub const MAX_LISTED_NAMES: usize = 4096;

/// The shared byte budget for retained names in both tables, including folded keys and
/// original spellings. This excludes framing buffers and temporary lookup keys.
pub const MAX_LISTED_NAME_BYTES: usize = 1024 * 1024;

/// How the importer treats a record kind or property it knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Coverage {
    /// The importer reads it.
    Read,
    /// The importer recognises it but does not read it.
    KnownNotRead,
}

/// How a record kind or property in the file was classified.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    /// The importer reads it.
    Read,
    /// The importer recognises it but does not read it.
    KnownNotRead,
    /// The importer does not recognise it.
    Unknown,
}

impl From<Coverage> for Class {
    fn from(coverage: Coverage) -> Self {
        match coverage {
            Coverage::Read => Self::Read,
            Coverage::KnownNotRead => Self::KnownNotRead,
        }
    }
}

/// One record kind the catalog knows, with the properties it knows on that kind.
#[derive(Clone, Debug)]
struct KindEntry {
    coverage: Coverage,
    properties: BTreeMap<Vec<u8>, Coverage>,
}

/// The record kinds and properties the importer knows, and whether it reads each one.
///
/// Names are compared without regard to ASCII case. The dialect's record-kind property is
/// always read.
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    kinds: BTreeMap<Vec<u8>, KindEntry>,
}

impl Catalog {
    /// An empty catalog: every record kind is unknown.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds or replaces a record kind with its coverage.
    pub fn with_kind(mut self, kind: &str, coverage: Coverage) -> Self {
        let entry = self.kinds.entry(fold(kind.as_bytes())).or_insert_with(|| KindEntry { coverage, properties: BTreeMap::new() });
        entry.coverage = coverage;
        self
    }

    /// Adds or replaces a property of a record kind, adding the kind as read when it is new.
    pub fn with_property(mut self, kind: &str, property: &str, coverage: Coverage) -> Self {
        let entry = self.kinds.entry(fold(kind.as_bytes())).or_insert_with(|| KindEntry { coverage: Coverage::Read, properties: BTreeMap::new() });
        entry.properties.insert(fold(property.as_bytes()), coverage);
        self
    }

    /// How the catalog classifies a record kind.
    pub fn classify_kind(&self, kind: &[u8]) -> Class {
        self.kind_entry(&fold(kind)).map_or(Class::Unknown, |entry| entry.coverage.into())
    }

    /// How the catalog classifies a property of a record kind.
    pub fn classify_property(&self, kind: &[u8], property: &[u8]) -> Class {
        self.kind_entry(&fold(kind)).map_or(Class::Unknown, |entry| entry.classify_property(&fold(property)))
    }

    /// Looks up a kind using a key already folded to ASCII upper case.
    fn kind_entry(&self, key: &[u8]) -> Option<&KindEntry> {
        self.kinds.get(key)
    }
}

impl KindEntry {
    /// Classifies a property using a key already folded to ASCII upper case.
    fn classify_property(&self, key: &[u8]) -> Class {
        self.properties.get(key).map_or(Class::Unknown, |&coverage| coverage.into())
    }
}

/// A source identifier, with no replacement of invalid UTF-8 bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Name {
    /// Valid UTF-8, serialized as a string.
    Text(String),
    /// Invalid UTF-8, serialized as an object with the original bytes in order.
    Raw {
        /// The original bytes, serialized as an array of integers in JSON.
        bytes: Vec<u8>,
    },
}

impl From<Vec<u8>> for Name {
    /// Keeps all the input bytes, using a string only for valid UTF-8.
    fn from(bytes: Vec<u8>) -> Self {
        match String::from_utf8(bytes) {
            Ok(text) => Self::Text(text),
            Err(error) => Self::Raw { bytes: error.into_bytes() },
        }
    }
}

impl From<&str> for Name {
    /// Copies an already valid UTF-8 identifier.
    fn from(text: &str) -> Self {
        Self::Text(text.to_owned())
    }
}

/// The count of records of one kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct KindCount {
    /// The record kind, as first written in the file.
    pub kind: Name,
    /// How the kind was classified.
    pub class: Class,
    /// The number of records of this kind.
    pub count: u64,
}

/// The count of one property on one record kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PropertyCount {
    /// The record kind as written at the first occurrence of this kind/property pair.
    pub kind: Name,
    /// The property name as written at the first occurrence of this kind/property pair.
    pub property: Name,
    /// How the property was classified.
    pub class: Class,
    /// The number of times it occurs.
    pub count: u64,
}

/// Record totals by kind class, excluding records without a kind and including unlisted names.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ClassCounts {
    /// Records of read kinds.
    pub read: u64,
    /// Records of recognized kinds that are not read.
    pub known_not_read: u64,
    /// Records of unknown kinds.
    pub unknown: u64,
}

impl ClassCounts {
    /// Counts one record of the given kind class, regardless of name retention.
    fn add(&mut self, class: Class) {
        match class {
            Class::Read => self.read += 1,
            Class::KnownNotRead => self.known_not_read += 1,
            Class::Unknown => self.unknown += 1,
        }
    }
}

/// What a file holds, classified and counted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Inventory {
    /// The number of records in the file.
    pub records: u64,
    /// Records with no record-kind property; none of them is read.
    pub records_without_kind: u64,
    /// All records with a kind, broken down by class even if their names were not listed.
    pub records_by_class: ClassCounts,
    /// Records per kind, ordered by ASCII-folded kind name.
    pub kinds: Vec<KindCount>,
    /// Properties of read record kinds that are not read (known but not read, or unknown),
    /// ordered by kind and property name. Read properties are counted in `properties_read`.
    pub properties_not_read: Vec<PropertyCount>,
    /// The number of read properties on read records, the record-kind property included.
    pub properties_read: u64,
    /// Records whose kind did not fit in the `kinds` list.
    pub unlisted_records: u64,
    /// Unread properties of read record kinds whose name did not fit in the `properties_not_read` list.
    pub unlisted_properties: u64,
}

impl Inventory {
    /// Counts all records of kinds with the given class, including those in `unlisted_records`.
    pub fn records_of_class(&self, class: Class) -> u64 {
        match class {
            Class::Read => self.records_by_class.read,
            Class::KnownNotRead => self.records_by_class.known_not_read,
            Class::Unknown => self.records_by_class.unknown,
        }
    }
}

/// Counts of properties not read, by folded kind and property name, each with its kind as
/// first written.
type PropertyCounts = BTreeMap<(Vec<u8>, Vec<u8>), (Vec<u8>, Named)>;

/// A count under the name it was first written with.
#[derive(Clone, Debug)]
struct Named {
    name: Vec<u8>,
    class: Class,
    count: u64,
}

/// Collects an [`Inventory`] one record at a time.
#[derive(Debug)]
pub struct InventoryBuilder<'a> {
    catalog: &'a Catalog,
    kind_property: Option<Vec<u8>>,
    records: u64,
    records_without_kind: u64,
    records_by_class: ClassCounts,
    properties_read: u64,
    name_bytes_left: usize,
    unlisted_records: u64,
    unlisted_properties: u64,
    kinds: BTreeMap<Vec<u8>, Named>,
    properties: PropertyCounts,
}

impl<'a> InventoryBuilder<'a> {
    /// Starts an inventory against `catalog`, for files framed with `dialect`.
    pub fn new(catalog: &'a Catalog, dialect: &Dialect) -> Self {
        Self::with_name_byte_budget(catalog, dialect, MAX_LISTED_NAME_BYTES)
    }

    /// Starts with the given shared budget for retained name bytes.
    fn with_name_byte_budget(catalog: &'a Catalog, dialect: &Dialect, name_bytes_left: usize) -> Self {
        Self {
            catalog,
            kind_property: dialect.kind_property().map(fold),
            records: 0,
            records_without_kind: 0,
            records_by_class: ClassCounts::default(),
            properties_read: 0,
            name_bytes_left,
            unlisted_records: 0,
            unlisted_properties: 0,
            kinds: BTreeMap::new(),
            properties: BTreeMap::new(),
        }
    }

    /// Counts one record and, when its kind is read, each of its properties.
    pub fn add(&mut self, record: &Record) {
        self.records += 1;
        let Some(kind) = record.kind() else {
            self.records_without_kind += 1;
            return;
        };
        let kind_key = fold(kind);
        let kind_entry = self.catalog.kind_entry(&kind_key);
        let kind_class = kind_entry.map_or(Class::Unknown, |entry| entry.coverage.into());
        self.records_by_class.add(kind_class);
        if let Some(named) = self.kinds.get_mut(&kind_key) {
            named.count += 1;
        } else if self.kinds.len() < MAX_LISTED_NAMES && reserve_name_bytes(&mut self.name_bytes_left, kind.len()) {
            self.kinds.insert(kind_key.clone(), Named { name: kind.to_vec(), class: kind_class, count: 1 });
        } else {
            self.unlisted_records += 1;
        }
        let Some(kind_entry) = kind_entry.filter(|entry| entry.coverage == Coverage::Read) else {
            return;
        };
        for property in record.properties() {
            let property_key = fold(property.name());
            if self.kind_property.as_deref() == Some(&property_key[..]) {
                self.properties_read += 1;
                continue;
            }
            let class = kind_entry.classify_property(&property_key);
            if class == Class::Read {
                self.properties_read += 1;
                continue;
            }
            let key = (kind_key.clone(), property_key);
            if let Some((_, named)) = self.properties.get_mut(&key) {
                named.count += 1;
            } else if self.properties.len() < MAX_LISTED_NAMES
                && reserve_name_bytes(&mut self.name_bytes_left, kind.len().saturating_add(property.name().len()))
            {
                let named = Named { name: property.name().to_vec(), class, count: 1 };
                self.properties.insert(key, (kind.to_vec(), named));
            } else {
                self.unlisted_properties += 1;
            }
        }
    }

    /// The finished inventory, with every list ordered by name.
    pub fn finish(self) -> Inventory {
        Inventory {
            records: self.records,
            records_without_kind: self.records_without_kind,
            records_by_class: self.records_by_class,
            kinds: self.kinds.into_values().map(|named| KindCount { kind: named.name.into(), class: named.class, count: named.count }).collect(),
            properties_not_read: self
                .properties
                .into_values()
                .map(|(kind, named)| PropertyCount { kind: kind.into(), property: named.name.into(), class: named.class, count: named.count })
                .collect(),
            properties_read: self.properties_read,
            unlisted_records: self.unlisted_records,
            unlisted_properties: self.unlisted_properties,
        }
    }
}

/// Frames `input` and takes its inventory against `catalog`.
///
/// Stops at the first framing error, which is returned instead of a partial inventory.
pub fn take_inventory<R: BufRead>(input: R, dialect: Dialect, limits: Limits, catalog: &Catalog) -> Result<Inventory, FrameError> {
    let mut builder = InventoryBuilder::new(catalog, &dialect);
    for record in Records::new(input, dialect, limits) {
        builder.add(&record?);
    }
    Ok(builder.finish())
}

/// Reserves space for an entry's original identifier bytes and equally long folded keys.
/// An entry that does not fit leaves the budget unchanged for future, smaller entries.
fn reserve_name_bytes(bytes_left: &mut usize, original_len: usize) -> bool {
    if original_len > *bytes_left / 2 {
        return false;
    }
    *bytes_left -= original_len * 2;
    true
}

/// A name folded to ASCII upper case, the key under which names compare equal.
fn fold(name: &[u8]) -> Vec<u8> {
    name.to_ascii_uppercase()
}

#[cfg(test)]
mod tests;
