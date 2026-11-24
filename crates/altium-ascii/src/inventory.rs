//! An inventory of what a file holds and how much of it the importer reads.
//!
//! Every record and property is classified against a [`Catalog`] as read, known but not read,
//! or unknown, and counted by record kind and property name. Nothing is dropped silently: a
//! record kind or property the catalog does not list is counted as unknown under its own name.
//!
//! The [`Inventory`] is a plain value that serialises with serde, ready to be embedded in an
//! import report.

use std::collections::BTreeMap;
use std::io::BufRead;

use serde::Serialize;

use crate::framing::{Dialect, FrameError, Limits, Record, Records};

/// The most distinct names an inventory lists in each of its name tables. Further distinct
/// names are still counted, in the inventory's overflow counters, so memory stays bounded on
/// a damaged or hostile file.
pub const MAX_LISTED_NAMES: usize = 4096;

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
        self.kinds.get(&fold(kind)).map_or(Class::Unknown, |entry| entry.coverage.into())
    }

    /// How the catalog classifies a property of a record kind.
    pub fn classify_property(&self, kind: &[u8], property: &[u8]) -> Class {
        self.kinds.get(&fold(kind)).and_then(|entry| entry.properties.get(&fold(property))).map_or(Class::Unknown, |coverage| (*coverage).into())
    }
}

/// The count of records of one kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct KindCount {
    /// The record kind, as first written in the file.
    pub kind: String,
    /// How the kind was classified.
    pub class: Class,
    /// The number of records of this kind.
    pub count: u64,
}

/// The count of one property on one record kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PropertyCount {
    /// The record kind, as first written in the file.
    pub kind: String,
    /// The property name, as first written in the file.
    pub property: String,
    /// How the property was classified.
    pub class: Class,
    /// The number of times it occurs.
    pub count: u64,
}

/// What a file holds, classified and counted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Inventory {
    /// The number of records in the file.
    pub records: u64,
    /// Records with no record-kind property; none of them is read.
    pub records_without_kind: u64,
    /// Records per kind, ordered by kind name.
    pub kinds: Vec<KindCount>,
    /// Properties of read record kinds that are not read (known but not read, or unknown),
    /// ordered by kind and property name. Read properties are counted in `properties_read`.
    pub properties_not_read: Vec<PropertyCount>,
    /// The number of read properties on read records, the record-kind property included.
    pub properties_read: u64,
    /// Records whose kind did not fit in the `kinds` list.
    pub unlisted_records: u64,
    /// Properties not read whose name did not fit in the `properties_not_read` list.
    pub unlisted_properties: u64,
}

impl Inventory {
    /// The records of kinds with the given class.
    pub fn records_of_class(&self, class: Class) -> u64 {
        self.kinds.iter().filter(|kind| kind.class == class).map(|kind| kind.count).sum()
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
    properties_read: u64,
    unlisted_records: u64,
    unlisted_properties: u64,
    kinds: BTreeMap<Vec<u8>, Named>,
    properties: PropertyCounts,
}

impl<'a> InventoryBuilder<'a> {
    /// Starts an inventory against `catalog`, for files framed with `dialect`.
    pub fn new(catalog: &'a Catalog, dialect: &Dialect) -> Self {
        Self {
            catalog,
            kind_property: dialect.kind_property().map(fold),
            records: 0,
            records_without_kind: 0,
            properties_read: 0,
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
        let kind_class = self.catalog.classify_kind(kind);
        let kind_key = fold(kind);
        if let Some(named) = self.kinds.get_mut(&kind_key) {
            named.count += 1;
        } else if self.kinds.len() < MAX_LISTED_NAMES {
            self.kinds.insert(kind_key.clone(), Named { name: kind.to_vec(), class: kind_class, count: 1 });
        } else {
            self.unlisted_records += 1;
        }
        if kind_class != Class::Read {
            return;
        }
        for property in record.properties() {
            let property_key = fold(property.name());
            if self.kind_property.as_deref() == Some(&property_key[..]) {
                self.properties_read += 1;
                continue;
            }
            let class = self.catalog.classify_property(kind, property.name());
            if class == Class::Read {
                self.properties_read += 1;
                continue;
            }
            let key = (kind_key.clone(), property_key);
            if let Some((_, named)) = self.properties.get_mut(&key) {
                named.count += 1;
            } else if self.properties.len() < MAX_LISTED_NAMES {
                let named = Named { name: property.name().to_vec(), class, count: 1 };
                self.properties.insert(key, (kind.to_vec(), named));
            } else {
                self.unlisted_properties += 1;
            }
        }
    }

    /// The finished inventory, with every list ordered by name.
    pub fn finish(self) -> Inventory {
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        Inventory {
            records: self.records,
            records_without_kind: self.records_without_kind,
            kinds: self.kinds.into_values().map(|named| KindCount { kind: text(&named.name), class: named.class, count: named.count }).collect(),
            properties_not_read: self
                .properties
                .into_values()
                .map(|(kind, named)| PropertyCount { kind: text(&kind), property: text(&named.name), class: named.class, count: named.count })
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

/// A name folded to ASCII upper case, the key under which names compare equal.
fn fold(name: &[u8]) -> Vec<u8> {
    name.to_ascii_uppercase()
}

#[cfg(test)]
mod tests;
