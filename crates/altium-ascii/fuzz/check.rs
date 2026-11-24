//! The property every input must satisfy, shared by the fuzz target and the regression tests.
//!
//! The first byte of an input picks the framing dialect and small limits, so that the fuzzer
//! reaches the limit paths quickly; the rest is the file. [`check`] frames the file, decodes
//! every property with every decoder, takes the inventory twice and asserts that what comes
//! back is consistent. A failing assertion, a panic, a hang or an oversized allocation is a
//! finding.

use pcbcraft_altium_ascii::framing::{Dialect, Limits, Record, Records};
use pcbcraft_altium_ascii::inventory::{Catalog, Coverage, InventoryBuilder, take_inventory};
use pcbcraft_altium_ascii::values::{Angle, Length};
use pcbcraft_units::MAX_LENGTH_NM;

/// The largest angle the decoder accepts, in microdegrees.
const MAX_ANGLE_MICRODEGREES: i64 = 360_000_000;

const WORDS: &[(&str, u8)] = &[("Rule", 0), ("Manual", 1), ("None", 2)];

/// The dialect and limits an input's first byte selects, and the file that follows it.
pub fn split(data: &[u8]) -> (Dialect, Limits, &[u8]) {
    let Some((&selector, file)) = data.split_first() else {
        return (Dialect::new(), Limits::default(), data);
    };
    let kind = if selector & 1 == 0 { "RECORD" } else { "KIND" };
    let mut dialect = Dialect::new().with_kind_property(kind);
    if selector & 2 == 0 {
        dialect = dialect.with_multi_line_property("TEXT");
    }
    let limits = Limits {
        max_record_bytes: 16 << (selector >> 4 & 0x7),
        max_properties: 1 + usize::from(selector >> 2 & 0x3) * 8,
        max_name_bytes: if selector & 0x80 == 0 { 16 } else { 256 },
    };
    (dialect, limits, file)
}

/// A catalog with a few read, known and unread names, so that every class is reached.
pub fn catalog() -> Catalog {
    Catalog::new()
        .with_property("Track", "WIDTH", Coverage::Read)
        .with_property("Track", "X1", Coverage::Read)
        .with_property("Track", "UNIONINDEX", Coverage::KnownNotRead)
        .with_property("Text", "TEXT", Coverage::Read)
        .with_kind("Embedded", Coverage::KnownNotRead)
}

/// Checks one input; panics when the reader breaks one of its promises.
pub fn check(data: &[u8]) {
    let (dialect, limits, file) = split(data);
    let catalog = catalog();
    let mut builder = InventoryBuilder::new(&catalog, &dialect);
    let mut records = Records::new(file, dialect.clone(), limits);
    let mut count = 0u64;
    let mut last_offset = None;
    let mut failed = false;
    for item in records.by_ref() {
        match item {
            Ok(record) => {
                assert!(!failed, "a record came after an error");
                check_record(&record, &limits, file.len());
                assert!(last_offset < Some(record.offset()), "record offsets must increase");
                last_offset = Some(record.offset());
                builder.add(&record);
                count += 1;
            }
            Err(error) => {
                assert!(!failed, "a second error came after the first");
                assert!(!error.to_string().is_empty());
                failed = true;
            }
        }
    }
    assert!(records.next().is_none(), "framing must stay finished");

    let inventory = builder.finish();
    assert_eq!(inventory.records, count);
    let listed: u64 = inventory.kinds.iter().map(|kind| kind.count).sum();
    assert_eq!(listed + inventory.unlisted_records + inventory.records_without_kind, inventory.records);

    let whole = take_inventory(file, dialect, limits, &catalog);
    assert_eq!(whole.is_err(), failed, "the inventory must fail exactly when framing fails");
    if let Ok(whole) = whole {
        assert_eq!(whole, inventory, "the inventory must not depend on how it is taken");
    }
}

/// Checks one record against the limits, and decodes each property in every form.
fn check_record(record: &Record, limits: &Limits, file_len: usize) {
    assert!(record.offset() < file_len as u64, "a record must start inside the file");
    assert!(record.line() >= 1);
    assert!(record.properties().len() <= limits.max_properties);
    let mut bytes = 0usize;
    for property in record.properties() {
        let name = property.name();
        assert!(!name.is_empty() && name.len() <= limits.max_name_bytes);
        assert!(property.offset() >= record.offset() && property.line() >= record.line());
        bytes += name.len() + property.value().len();
        let Ok(name) = std::str::from_utf8(name) else {
            continue;
        };
        if let Ok(Some(length)) = record.length(name) {
            assert!(length.to_nm().abs() <= MAX_LENGTH_NM);
            assert_eq!(record.length(name), Ok(Some(Length::from_internal_units(length.internal_units()))));
        }
        if let Ok(Some(fine)) = record.fine_length(name) {
            assert!(fine.to_nm().abs() <= MAX_LENGTH_NM);
        }
        if let Ok(Some(angle)) = record.angle(name) {
            assert!(angle.microdegrees().abs() <= MAX_ANGLE_MICRODEGREES);
            assert_ne!(angle, Angle::from_microdegrees(i64::MIN));
        }
        let _ = record.flag(name);
        let _ = record.integer(name);
        let _ = record.word(name, WORDS);
        let _ = record.text(name);
        let _ = record.char_codes(name);
        if let Err(error) = record.length(name) {
            // Each quoted byte becomes at most one character, a replacement character when invalid.
            assert!(error.value.chars().count() <= 64, "an error quotes at most 64 bytes of the value");
            assert!(!error.to_string().is_empty());
        }
    }
    assert!(bytes <= limits.max_record_bytes, "a record must stay within its byte limit");
}
