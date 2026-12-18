//! Runs the fuzz property over the synthetic seeds, every input the fuzzer has found, and
//! cheap deterministic mutations of the seeds, so the ordinary test run guards what the
//! scheduled fuzz run covers. An input the fuzzer reports is added to `fuzz/regressions/`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::Path;

use pcbcraft_altium_ascii::framing::{FrameError, Records};
use pcbcraft_altium_ascii::inventory::take_inventory;

#[path = "../fuzz/check.rs"]
mod check;

/// Every file in a directory of the fuzz harness, sorted by name, with its name.
fn inputs(directory: &str) -> Vec<(String, Vec<u8>)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz").join(directory);
    let mut inputs: Vec<_> = fs::read_dir(&path)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name().to_string_lossy().into_owned(), fs::read(entry.path()).unwrap())
        })
        .collect();
    inputs.sort();
    inputs
}

/// Seeds satisfy the fuzz property, and valid seeds reach the record checks.
#[test]
fn seeds_satisfy_the_fuzz_property() {
    let seeds = inputs("seeds");
    assert!(seeds.len() >= 5, "the synthetic seeds are missing");
    let catalog = check::catalog();
    for (name, data) in &seeds {
        if name != "small-limits" {
            let (dialect, limits, file) = check::split(data);
            let inventory = take_inventory(file, dialect, limits, &catalog).unwrap_or_else(|error| panic!("seed {name} must frame cleanly: {error}"));
            assert!(inventory.records >= 2, "seed {name} must frame at least two records");
        }
        check::check(data);
    }
}

/// Found inputs satisfy the fuzz property, and named fixtures reach their intended errors.
#[test]
fn found_inputs_satisfy_the_fuzz_property() {
    const NAMED: [&str; 2] = ["cut-record", "property-without-value"];
    let regressions = inputs("regressions");
    for name in NAMED {
        assert!(regressions.iter().any(|(candidate, _)| candidate == name), "missing regression fixture {name}");
    }

    let catalog = check::catalog();
    for (name, data) in regressions {
        if NAMED.contains(&name.as_str()) {
            let (dialect, limits, file) = check::split(&data);
            let result = take_inventory(file, dialect, limits, &catalog);
            assert!(
                matches!(
                    (name.as_str(), &result),
                    ("cut-record", Err(FrameError::Truncated { .. })) | ("property-without-value", Err(FrameError::PropertyWithoutValue { .. }))
                ),
                "unexpected framing result for regression fixture {name}: {result:?}"
            );
        }
        check::check(&data);
    }
}

/// Raw decoding covers every occurrence even though named lookup returns only the first.
#[test]
fn raw_decoding_visits_duplicates_and_non_utf8_names() {
    let data = b"\x54|RECORD=Track|WIDTH=1mil|WIDTH=2mil|width=3mil|\xff=4mil\r\n";
    let mut lengths = Vec::new();
    check::check_with_lengths(data, |name, length| {
        if let Ok(length) = length {
            lengths.push((name.to_vec(), length.internal_units()));
        }
    });
    assert_eq!(lengths, [(b"WIDTH".to_vec(), 10_000), (b"WIDTH".to_vec(), 20_000), (b"width".to_vec(), 30_000), (b"\xff".to_vec(), 40_000),]);

    let (dialect, limits, file) = check::split(data);
    let record = Records::new(file, dialect, limits).next().unwrap().unwrap();
    assert_eq!(record.length("width").unwrap().unwrap().internal_units(), 10_000);
}

/// Every cut of the seeds, and each listed replacement byte at every position, satisfies the fuzz property.
#[test]
fn every_cut_and_listed_byte_change_of_the_seeds_satisfies_the_fuzz_property() {
    // Bytes that move the framer between states: separators, line breaks, a digit and an exponent.
    const REPLACEMENTS: &[u8] = b"|=\r\n0E.-\xff";
    for (_, seed) in inputs("seeds") {
        for cut in 0..=seed.len() {
            check::check(&seed[..cut]);
        }
        for at in 0..seed.len() {
            for &byte in REPLACEMENTS {
                let mut changed = seed.clone();
                changed[at] = byte;
                check::check(&changed);
            }
        }
    }
}

/// Every selector byte satisfies the fuzz property.
#[test]
fn every_selector_byte_satisfies_the_fuzz_property() {
    for (_, seed) in inputs("seeds") {
        for selector in 0..=u8::MAX {
            let mut changed = seed.clone();
            changed[0] = selector;
            check::check(&changed);
        }
    }
}
