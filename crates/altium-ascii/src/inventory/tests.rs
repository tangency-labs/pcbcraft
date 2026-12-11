#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::{Catalog, Class, Coverage, Inventory, InventoryBuilder, KindCount, MAX_LISTED_NAMES, PropertyCount, take_inventory};
use crate::framing::{Dialect, FrameError, Limits, Records};

fn dialect() -> Dialect {
    Dialect::new().with_kind_property("KIND")
}

/// A catalog that reads tracks (width and both ends), knows a track's UNIONINDEX without
/// reading it, and knows the Embedded kind without reading it.
fn catalog() -> Catalog {
    Catalog::new()
        .with_property("Track", "WIDTH", Coverage::Read)
        .with_property("Track", "X1", Coverage::Read)
        .with_property("Track", "X2", Coverage::Read)
        .with_property("Track", "UNIONINDEX", Coverage::KnownNotRead)
        .with_kind("Embedded", Coverage::KnownNotRead)
}

fn inventory(text: &[u8]) -> Inventory {
    take_inventory(text, dialect(), Limits::default(), &catalog()).unwrap()
}

/// Unknown kinds and properties are listed by name.
#[test]
fn unknown_kinds_and_properties_are_listed_by_name() {
    let inventory = inventory(
        b"|KIND=Track|WIDTH=10mil|X1=0mil|X2=100mil\r\n\
          |KIND=Track|WIDTH=10mil|X1=0mil|X2=100mil|GLOW=TRUE\r\n\
          |KIND=Hologram|DEPTH=5mil\r\n",
    );
    assert_eq!(inventory.records, 3);
    assert_eq!(
        inventory.kinds,
        vec![
            KindCount { kind: "Hologram".into(), class: Class::Unknown, count: 1 },
            KindCount { kind: "Track".into(), class: Class::Read, count: 2 },
        ]
    );
    assert_eq!(inventory.properties_not_read, vec![PropertyCount { kind: "Track".into(), property: "GLOW".into(), class: Class::Unknown, count: 1 }]);
    // Two tracks, each with KIND, WIDTH, X1 and X2.
    assert_eq!(inventory.properties_read, 8);
    assert_eq!(inventory.records_of_class(Class::Read), 2);
    assert_eq!(inventory.records_of_class(Class::Unknown), 1);
    assert_eq!(inventory.records_without_kind, 0);
}

/// Known but unread kinds and properties are classified.
#[test]
fn known_but_unread_kinds_and_properties_are_classified() {
    let inventory = inventory(
        b"|KIND=track|WIDTH=10mil\r\n|KIND=Track|unionIndex=3\r\n|KIND=TRACK|UNIONINDEX=4\r\n|KIND=embedded|NAME=x\r\n|KIND=Embedded|NAME=y\r\n",
    );
    assert_eq!(
        inventory.kinds,
        vec![
            // Names compare without regard to case and keep the spelling first written.
            KindCount { kind: "embedded".into(), class: Class::KnownNotRead, count: 2 },
            KindCount { kind: "track".into(), class: Class::Read, count: 3 },
        ]
    );
    assert_eq!(
        inventory.properties_not_read,
        vec![PropertyCount { kind: "Track".into(), property: "unionIndex".into(), class: Class::KnownNotRead, count: 2 }]
    );
    assert_eq!(inventory.properties_read, 4);
}

/// Records without a kind are counted.
#[test]
fn records_without_a_kind_are_counted() {
    let inventory = inventory(b"|RECORD=Board|VERSION=5.01\r\n|KIND=Track|WIDTH=10mil\r\n");
    assert_eq!(inventory.records, 2);
    assert_eq!(inventory.records_without_kind, 1);
    assert_eq!(inventory.kinds.len(), 1);
}

/// Name tables are capped and the rest counted.
#[test]
fn name_tables_are_capped_and_the_rest_counted() {
    let mut text = Vec::new();
    for index in 0..MAX_LISTED_NAMES + 3 {
        text.extend_from_slice(format!("|KIND=K{index}\r\n|KIND=Track|P{index}=1\r\n").as_bytes());
    }
    text.extend_from_slice(b"|KIND=Embedded\r\n");
    let catalog = catalog();
    let mut builder = InventoryBuilder::new(&catalog, &dialect());
    for record in Records::new(&text[..], dialect(), Limits::default()) {
        builder.add(&record.unwrap());
    }
    let inventory = builder.finish();
    // The kind table holds Track and the first unknown kinds up to the cap.
    assert_eq!(inventory.kinds.len(), MAX_LISTED_NAMES);
    assert_eq!(inventory.unlisted_records, 5);
    assert_eq!(inventory.records_of_class(Class::Read), (MAX_LISTED_NAMES + 3) as u64);
    assert_eq!(inventory.records_of_class(Class::KnownNotRead), 1);
    assert_eq!(inventory.records_of_class(Class::Unknown), (MAX_LISTED_NAMES + 3) as u64);
    assert_eq!(inventory.properties_not_read.len(), MAX_LISTED_NAMES);
    assert_eq!(inventory.unlisted_properties, 3);
    let listed: u64 = inventory.kinds.iter().map(|kind| kind.count).sum();
    assert_eq!(listed + inventory.unlisted_records, inventory.records);
}

/// Both name tables charge all retained name copies, preserve listed counts after the budget
/// is exhausted, and still count properties of an unlisted read kind.
#[test]
fn retained_name_bytes_are_capped_across_both_tables() {
    let text = b"|KIND=OversizedName\n\
                 |KIND=Track|WideProperty=1|P=1\n\
                 |KIND=Z\n\
                 |KIND=track|p=2|New=1\n\
                 |KIND=Embedded\n\
                 |KIND=AnotherTrack|P=3\n\
                 |NO_KIND=1\n";
    let catalog = catalog().with_kind("AnotherTrack", Coverage::Read);
    // 2 × (Track in the kind table, Track and P in the property table, Z in the kind table).
    let mut builder = InventoryBuilder::with_name_byte_budget(&catalog, &dialect(), 24);
    for record in Records::new(&text[..], dialect(), Limits::default()) {
        builder.add(&record.unwrap());
    }
    let inventory = builder.finish();
    assert_eq!(inventory.records, 7);
    assert_eq!(inventory.records_without_kind, 1);
    assert_eq!(
        inventory.kinds,
        vec![KindCount { kind: "Track".into(), class: Class::Read, count: 2 }, KindCount { kind: "Z".into(), class: Class::Unknown, count: 1 }]
    );
    assert_eq!(inventory.properties_not_read, vec![PropertyCount { kind: "Track".into(), property: "P".into(), class: Class::Unknown, count: 2 }]);
    assert_eq!(inventory.properties_read, 3);
    assert_eq!(inventory.unlisted_records, 3);
    assert_eq!(inventory.unlisted_properties, 3);
    assert_eq!(inventory.records_of_class(Class::Read), 3);
    assert_eq!(inventory.records_of_class(Class::KnownNotRead), 1);
    assert_eq!(inventory.records_of_class(Class::Unknown), 2);
}

/// The JSON representation distinguishes invalid names from each other and from valid UTF-8.
#[test]
fn raw_identifiers_remain_distinct_in_json() {
    let report = inventory(b"|KIND=\x80\n|KIND=\x81\n|KIND=\xef\xbf\xbd\n|KIND=Track|\x80=1|\x81=1|\xef\xbf\xbd=1\n");
    let json = serde_json::to_value(report).unwrap();
    let expected = serde_json::json!([{"bytes": [128]}, {"bytes": [129]}, "\u{fffd}"]);
    let kinds = json["kinds"].as_array().unwrap();
    let property_names: Vec<_> = json["properties_not_read"].as_array().unwrap().iter().map(|row| &row["property"]).collect();
    assert_eq!(kinds.len(), 4);
    assert_eq!(kinds[1..].iter().map(|row| &row["kind"]).collect::<Vec<_>>(), expected.as_array().unwrap().iter().collect::<Vec<_>>());
    assert_eq!(property_names, expected.as_array().unwrap().iter().collect::<Vec<_>>());
}

/// A framing error is returned instead of a partial inventory.
#[test]
fn a_framing_error_is_returned_instead_of_a_partial_inventory() {
    let limits = Limits { max_properties: 2, ..Limits::default() };
    let error = take_inventory(&b"|KIND=Track\r\n|KIND=Track|WIDTH=10mil|X1=0mil\r\n"[..], dialect(), limits, &catalog()).unwrap_err();
    assert!(matches!(error, FrameError::TooManyProperties { .. }), "{error:?}");
}

/// Empty input, duplicate properties in one record, empty kind values, and unsupported
/// continuation lines follow the framing and inventory contracts.
#[test]
fn empty_input_duplicate_properties_and_continuation_error() {
    let empty = inventory(b"\r\n\n");
    assert_eq!(empty, Inventory::default());

    let duplicate = inventory(b"|KIND=Track|WIDTH=10mil|width=20mil|GLOW=1|glow=2\r\n|KIND=|X=1\r\n");
    assert_eq!(duplicate.records, 2);
    assert_eq!(duplicate.records_without_kind, 0);
    assert_eq!(duplicate.properties_read, 3);
    assert_eq!(
        duplicate.kinds,
        vec![KindCount { kind: "".into(), class: Class::Unknown, count: 1 }, KindCount { kind: "Track".into(), class: Class::Read, count: 1 }]
    );
    assert_eq!(duplicate.properties_not_read, vec![PropertyCount { kind: "Track".into(), property: "GLOW".into(), class: Class::Unknown, count: 2 }]);

    let continuation_err = take_inventory(&b"|KIND=Track|WIDTH=10mil\r\n|continued\r\n"[..], dialect(), Limits::default(), &catalog()).unwrap_err();
    assert!(matches!(continuation_err, FrameError::PropertyWithoutValue { .. }), "{continuation_err:?}");
}

/// The inventory serialises for an import report.
#[test]
fn the_inventory_serialises_for_an_import_report() {
    let inventory = inventory(b"|KIND=Track|WIDTH=10mil|GLOW=TRUE\r\n");
    let json = serde_json::to_value(&inventory).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "records": 1,
            "records_without_kind": 0,
            "records_by_class": {"read": 1, "known_not_read": 0, "unknown": 0},
            "kinds": [{"kind": "Track", "class": "read", "count": 1}],
            "properties_not_read": [{"kind": "Track", "property": "GLOW", "class": "unknown", "count": 1}],
            "properties_read": 2,
            "unlisted_records": 0,
            "unlisted_properties": 0,
        })
    );
}
