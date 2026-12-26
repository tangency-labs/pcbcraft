//! Exercise both rules on the same declared rails and real part selections.
use super::*;

fn run(s: &Session) -> erc::Report {
    erc::run(s.project().unwrap(), s.revision())
}

/// Detection shares the metered component walk, even with a no-connect waiver. Only a real
/// polarized part warrants a separate synchronous evaluator poll, never an empty fallback scan.
#[test]
fn polarity_probes_share_one_record_steps_and_isolate_evaluation() {
    use erc::capacitor_polarity::ROLE_PROBES;

    let mut s = with_parts(&[("electrolytic", None)]);
    for x in 1..=32 {
        apply(&mut s, crate::PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x * 12_700_000,"y_nm":0})).unwrap();
    }
    for polarized in [false, true] {
        if polarized {
            place(&mut s, "electrolytic", 0, ["GND", "VCC"]);
        }
        let parts = s.project().unwrap().components().count();
        let key = run(&s).no_connect().unwrap().findings[0].key.clone();
        for waived in [false, true] {
            if waived {
                apply(&mut s, erc::waivers::WAIVE, json!({"finding":{"key":key},"reason":"Unused pin"})).unwrap();
            }
            let mut job = s.prepare_erc(&json!({})).unwrap();
            let mut metered = 0;
            let mut evaluations = 0;
            loop {
                let stage = job.progress().stage;
                ROLE_PROBES.set(0);
                erc::reset_observed();
                let done = job.step(1);
                let probes = ROLE_PROBES.get();
                if stage == erc::CAPACITOR_POLARITY.title {
                    assert_eq!(erc::observed_count(), 0);
                    assert_eq!(probes, parts);
                    evaluations += 1;
                } else {
                    assert!(probes + erc::observed_count() <= 1, "{stage} used {probes} polarity probes");
                    metered += probes;
                }
                if done {
                    break;
                }
            }
            assert_eq!(metered, parts);
            assert_eq!(evaluations, usize::from(polarized));
            assert_eq!(json!(job.take_report().unwrap()), json!(run(&s)));
            if waived {
                s.apply("edit.undo", &Json::Null).unwrap();
            }
        }
    }
}

/// Verify a 25 V electrolytic with + on GND (0 V) and − on VCC (12 V) passes voltage rating,
/// emits one polarity error, marks reports stale on Undo, and clears after swapping connections.
#[test]
fn reversed_electrolytic_and_swapped_connections() {
    let mut s = with_parts(&[("electrolytic", Some("25")), ("plain", Some("25"))]);
    // Keep the rails while undoing and reconnecting the polarized capacitor.
    place(&mut s, "plain", 25_400_000, ["GND", "VCC"]);
    declare(&mut s, "GND", "0", "dc", None);
    declare(&mut s, "VCC", "12", "dc", None);
    apply(&mut s, SET, rules(100)).unwrap();
    let id = place(&mut s, "electrolytic", 0, ["GND", "VCC"]);
    let revision = s.revision();
    let ran = s.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(ran, s.execute(erc::REPORT, &json!({})).unwrap());
    assert_eq!(s.revision(), revision);
    let report = run(&s);
    assert_eq!(ran["erc_report"], json!(&report));
    assert_eq!((report.total_findings, report.total_errors()), (1, 1));
    assert_eq!(report.voltage_rating().unwrap().total_within_limit, 2);
    let polarity = report.capacitor_polarity().unwrap();
    assert_eq!((polarity.revision, polarity.total_findings, polarity.total_not_checked), (revision, 1, 0));
    let f = &polarity.findings[0];
    assert_eq!(f.part, id);
    assert_eq!(f.appearances.len(), 1);
    assert_eq!([f.positive.terminal.as_str(), f.negative.terminal.as_str()], ["1", "2"]);
    assert_eq!(f.message, format!("{} reversed: + on GND (0 V), − on VCC (12 V). Swap the connections.", f.reference));
    for _ in 0..3 {
        s.apply("edit.undo", &Json::Null).unwrap();
    }
    assert_eq!(s.execute(erc::REPORT, &json!({})).unwrap()["status"], "stale");
    place(&mut s, "electrolytic", 0, ["VCC", "GND"]);
    assert_eq!(s.execute(erc::RUN, &json!({})).unwrap()["erc_report"]["total_findings"], 0);
    assert_eq!(run(&s).capacitor_polarity().unwrap().total_not_checked, 0);
}

/// Verify an over-rated electrolytic reports one voltage-rating error in either orientation and
/// that polarity and voltage-rating waivers apply and undo independently.
#[test]
fn overvoltage_in_either_direction_and_independent_waivers() {
    for nets in [["GND", "VCC"], ["VCC", "GND"]] {
        let mut s = with_parts(&[("electrolytic", Some("6.3"))]);
        place(&mut s, "electrolytic", 0, nets);
        declare(&mut s, "VCC", "12", "dc", Some("GND"));
        apply(&mut s, SET, rules(100)).unwrap();
        let report = run(&s);
        let rating = report.voltage_rating().unwrap();
        assert_eq!((rating.total_errors, rating.total_findings), (1, 1));
        assert_eq!(rating.findings[0].margin_volts, "-5.7");
        let polarity = report.capacitor_polarity().unwrap();
        assert_eq!(polarity.total_findings, usize::from(nets[0] == "GND"));
        if nets[0] == "VCC" {
            continue;
        }
        for (key, remaining) in [(&polarity.findings[0].key, 1), (&rating.findings[0].key, 0)] {
            apply(&mut s, erc::waivers::WAIVE, json!({"finding":{"key":key},"reason":"Bench fixture"})).unwrap();
            let waived = run(&s);
            assert_eq!(waived.total_errors(), 1);
            assert_eq!(waived.voltage_rating().unwrap().total_errors, remaining);
            assert_eq!(waived.waived.len(), 1);
            erc::tests::assert_batched_report(&s, &waived);
            s.apply("edit.undo", &Json::Null).unwrap();
            assert_eq!(run(&s).total_errors(), 2);
        }
    }
}

/// Verify polarity requires signed DC declarations to a common reference and reports `not_checked`
/// for missing DC, peak AC, and circular references.
#[test]
fn polarity_needs_a_signed_path_to_a_common_reference() {
    let mut s = with_parts(&[("electrolytic", None)]);
    place(&mut s, "electrolytic", 0, ["GND", "VCC"]);
    let check = |s: &Session| run(s).capacitor_polarity().unwrap().clone();
    declare(&mut s, "VCC", "12", "dc", None);
    assert_eq!(check(&s).total_not_checked, 1, "the name GND does not imply zero");
    declare(&mut s, "GND", "0", "peak_ac", None);
    assert_eq!(check(&s).total_not_checked, 1, "even zero peak AC is not a DC declaration");
    declare(&mut s, "VCC", "12", "dc", Some("GND"));
    assert_eq!(check(&s).total_findings, 1, "shared reference cancels");
    declare(&mut s, "GND", "-12", "dc", Some("VCC"));
    assert_eq!(check(&s).not_checked[0].reason, "circular voltage references");
}

/// Verify custom format-8 polarity roles and unknown declarations work without a voltage rating
/// across equal, negative, and peak AC rails and round-trip byte-identically on save and reopen.
#[test]
fn a_format_polarized_part_reopens_with_custom_roles_without_a_rating() {
    let mut s = with_parts(&[("tantalum", None), ("ambiguous", None), ("plain", None)]);
    place(&mut s, "tantalum", 0, ["A", "B"]);
    place(&mut s, "ambiguous", 25_400_000, ["A", "B"]);
    place(&mut s, "plain", 50_800_000, ["A", "B"]);
    let check = |s: &Session| run(s).capacitor_polarity().unwrap().clone();
    assert_eq!(check(&s).total_not_checked, 2);
    declare(&mut s, "A", "-2", "dc", None);
    declare(&mut s, "B", "5", "peak_ac", None);
    assert!(check(&s).not_checked.iter().any(|p| p.reason.contains("peak AC")));
    declare(&mut s, "B", "-2", "dc", None);
    let equal = check(&s);
    assert_eq!((equal.total_findings, equal.total_not_checked), (0, 1));
    assert_eq!(equal.not_checked[0].reason, "unknown terminal roles");
    declare(&mut s, "B", "-12", "dc", None);
    let reversed = check(&s);
    assert_eq!((reversed.total_findings, reversed.total_not_checked), (1, 1));
    assert_eq!(reversed.findings[0].positive.terminal, "2");
    assert_eq!(reversed.findings[0].positive.volts, "-12");
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(json!(erc::run(&reopened, s.revision()).capacitor_polarity()), json!(reversed));
    assert_eq!(encode_documents(reopened).unwrap(), saved);
}
