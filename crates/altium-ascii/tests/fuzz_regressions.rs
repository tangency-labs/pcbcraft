//! Runs the fuzz property over the synthetic seeds, every input the fuzzer has found, and
//! cheap deterministic mutations of the seeds, so the ordinary test run guards what the
//! scheduled fuzz run covers. An input the fuzzer reports is added to `fuzz/regressions/`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::Path;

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

/// Seeds satisfy the fuzz property.
#[test]
fn seeds_satisfy_the_fuzz_property() {
    let seeds = inputs("seeds");
    assert!(seeds.len() >= 5, "the synthetic seeds are missing");
    for (_, data) in &seeds {
        check::check(data);
    }
}

/// Found inputs satisfy the fuzz property.
#[test]
fn found_inputs_satisfy_the_fuzz_property() {
    for (_, data) in inputs("regressions") {
        check::check(&data);
    }
}

/// Every cut and byte change of the seeds satisfies the fuzz property.
#[test]
fn every_cut_and_byte_change_of_the_seeds_satisfies_the_fuzz_property() {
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
