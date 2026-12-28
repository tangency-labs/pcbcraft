//! CPU replay of the voltage rating check on a long ladder of declared nets.
use super::*;
use std::time::Instant;

/// A ladder of `length` rated capacitors: `N<k>` is declared 1 V against `N<k-1>` and `N0` 0 V
/// against Earth, with one capacitor across each step and one across the whole ladder.
fn ladder(length: usize) -> Session {
    let mut session = session();
    let name = |step: usize| format!("N{step}");
    // Rows of 32 parts keep the sheet's 256 labels and its edges in reach of 120 steps.
    let at = |slot: usize| {
        let (column, row) = (i64::try_from(slot % 32).unwrap(), i64::try_from(slot / 32).unwrap());
        [column * 25_400_000 - 400_000_000, row * 25_400_000]
    };
    for step in 1..=length {
        place_at(&mut session, "rated", at(step), [&name(step), &name(step - 1)]);
    }
    place_at(&mut session, "rated", at(0), [&name(length), "N0"]);
    declare(&mut session, "N0", "0", "dc", None);
    for step in 1..=length {
        declare(&mut session, &name(step), "1", "dc", Some(&name(step - 1)));
    }
    apply(&mut session, SET, rules(100)).unwrap();
    session
}

/// Check the ladder's report in every build. In a release build, also time the check over chains
/// of several lengths: five samples after one warm-up, without fixture building or the oracle.
#[test]
fn a_long_ladder_of_declarations_is_checked_through_its_first_shared_references() {
    let lengths: &[usize] = if cfg!(debug_assertions) { &[16] } else { &[15, 30, 60, 120] };
    for &length in lengths {
        let session = ladder(length);
        let project = session.project().unwrap();
        let (warmups, runs) = if cfg!(debug_assertions) { (0, 1) } else { (1, 5) };
        let mut samples = Vec::with_capacity(runs);
        for run in 0..warmups + runs {
            let start = Instant::now();
            let report = check(project, session.revision());
            let elapsed = start.elapsed();
            assert_eq!((report.total_within_limit, report.total_findings, report.total_errors, report.total_not_checked), (length, 1, 1, 0));
            assert_eq!(report.findings[0].applied_volts, length.to_string());
            if run >= warmups {
                samples.push(elapsed.as_nanos());
            }
        }
        let mut sorted = samples.clone();
        sorted.sort_unstable();
        let median = sorted[runs / 2];
        println!("voltage_rating_ladder nets={} parts={} warmups={warmups} samples_ns={samples:?} median_ns={median}", length + 1, length + 1);
    }
}
