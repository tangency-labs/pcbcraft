//! Waived findings: counting, staleness, storage, undo and refusals.
use super::*;
use crate::board::track::tests::view;
use crate::persistence::{decode_documents, encode_documents};
use crate::{ADD_VIA, INITIALIZE_BOARD_SETUP, SET_RULES, SET_VIA_SIZE};

const MM: i64 = 1_000_000;

/// A two-layer board with an outline and three vias whose annular rings are below the rule.
fn board() -> (Session, [String; 3]) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    crate::board::drc::tests::outline(&mut s);
    let vias = [10, 12, 14].map(|x| {
        let at = Point { x_nm: x * MM, y_nm: 10 * MM };
        s.apply(ADD_VIA, &json!({"at":at,"via_diameter_nm":600_000,"via_drill_nm":450_000,"expected_revision":s.revision()})).unwrap();
        view(&s).vias().iter().find(|via| via.at == at).unwrap().id.to_string()
    });
    (s, vias)
}

/// The synchronous design check's report. Panics unless jobs stepped with a budget of 1 and of
/// 4096 produce exactly the same report.
fn report(s: &Session) -> Value {
    let report = s.check_design(&json!({})).unwrap();
    for budget in [1, 4096] {
        let mut job = s.design_check_job(&json!({})).unwrap();
        while !job.step(budget) {}
        assert_eq!(json!(job.take_report().unwrap()), report, "budget {budget}");
    }
    report
}

/// The finding of one kind that names `item`.
fn finding(report: &Value, kind: &str, item: &str) -> Value {
    let found = report["violations"].as_array().unwrap().iter().find(|finding| finding["kind"] == kind && finding["items"] == json!([item]));
    found.unwrap_or_else(|| panic!("no {kind} on {item}: {report:#}")).clone()
}

/// Waive `finding` on the board through the command and return the new waiver's UUID. A refused
/// command returns its error unchanged.
fn waive(s: &mut Session, finding: &Value, reason: &str) -> Result<String, CommandError> {
    let board = view(s).target.board;
    let known: BTreeSet<_> = s.project().unwrap().board.waivers.iter().map(|waiver| waiver.id).collect();
    s.apply(WAIVE_FINDING, &json!({"board":board,"finding":finding,"reason":reason,"expected_revision":s.revision()}))?;
    Ok(s.project().unwrap().board.waivers.iter().find(|waiver| !known.contains(&waiver.id)).unwrap().id.to_string())
}

fn resize(s: &mut Session, via: &str, diameter: i64) {
    s.apply(SET_VIA_SIZE, &json!({"vias":[via],"via_diameter_nm":diameter,"via_drill_nm":450_000,"expected_revision":s.revision()})).unwrap();
}

fn rings(report: &Value) -> u64 {
    report["counts"]["annular_ring"].as_u64().unwrap_or(0)
}

/// One waived finding leaves the counts and is listed with its reason, also after save and
/// reopen; undo and removal bring it back, and a board without waivers saves as before.
#[test]
fn a_waived_finding_leaves_the_count_and_survives_reopen() {
    let (mut s, [a, ..]) = board();
    let plain = encode_documents(s.snapshot().unwrap()).unwrap();
    let before = report(&s);
    assert_eq!(rings(&before), 3);
    assert!(before.get("waived").is_none() && before.get("stale_waivers").is_none());
    let ring = finding(&before, "annular_ring", &a);
    assert_eq!(ring["measure"], json!({"value":75_000,"limit":100_000}));
    assert_eq!(ring["rule_id"], "min_annular_ring_nm");

    let id = waive(&mut s, &ring, "  Agreed with the fabricator ").unwrap();
    let after = report(&s);
    assert_eq!((rings(&after), after["total"].as_u64()), (2, before["total"].as_u64().map(|total| total - 1)));
    assert_eq!(after["waived"], json!([{"waiver":id,"reason":"Agreed with the fabricator","finding":ring}]));
    crate::board::drc::finding_tests::validate_report(&after);
    assert!(after.get("stale_waivers").is_none());
    let live = s.check_design(&json!({"live_checks":{"courtyards":true}})).unwrap();
    assert_eq!(live["stale_waivers"][0]["status"], "not_checked");

    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let text = String::from_utf8(saved[&crate::persistence::test_board_path(&saved)].clone()).unwrap();
    assert!(text.contains("pcbcraft-board/97") && text.contains("\"waivers\": [\n"), "{text}");
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.board.waivers, s.project().unwrap().board.waivers);
    assert_eq!(encode_documents(reopened).unwrap(), saved);
    for (from, to, refused) in [
        ("pcbcraft-board/97", "pcbcraft-board/88", "waivers require board format pcbcraft-board/97"),
        ("pcbcraft-board/97", "pcbcraft-board/100", "jumper waivers require board format pcbcraft-board/100"),
        ("Agreed with the fabricator", " ", "a waiver needs a reason"),
        ("\"kind\":\"annular_ring\"", "\"kind\":\"no_outline\"", "this finding cannot be waived"),
    ] {
        assert!(text.contains(from), "{from}: {text}");
        let mut edited = saved.clone();
        edited.insert(crate::persistence::test_board_path(&saved), text.replacen(from, to, 1).into_bytes());
        assert!(decode_documents(&edited).unwrap_err().contains(refused), "{to}");
    }
    // A digest on an ordinary waiver is not part of the format 97 vocabulary, even as null.
    for digest in [json!(vec![0; 32]), Value::Null] {
        let mut value: Value = serde_json::from_str(&text).unwrap();
        value["waivers"][0]["jumper_conflict"] = digest;
        let mut edited = saved.clone();
        edited.insert(crate::persistence::test_board_path(&saved), serde_json::to_vec(&value).unwrap());
        assert!(decode_documents(&edited).is_err());
    }
    // An empty list is refused under the waiver format and under every other one.
    for format in ["pcbcraft-board/97", "pcbcraft-board/88"] {
        let mut value: Value = serde_json::from_str(&text).unwrap();
        (value["format"], value["waivers"]) = (json!(format), json!([]));
        let mut edited = saved.clone();
        edited.insert(crate::persistence::test_board_path(&saved), serde_json::to_vec(&value).unwrap());
        assert!(decode_documents(&edited).unwrap_err().contains("waivers require board format"), "{format}");
    }

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(report(&s), before);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), plain);
    s.apply("edit.redo", &json!({})).unwrap();
    let board = view(&s).target.board;
    s.apply(REMOVE_WAIVER, &json!({"board":board,"waiver":id,"expected_revision":s.revision()})).unwrap();
    assert_eq!(report(&s), before);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), plain);
    let error = s.apply(REMOVE_WAIVER, &json!({"board":board,"waiver":id,"expected_revision":s.revision()})).unwrap_err();
    assert!(matches!(error, CommandError::NotFound(_)), "{error:?}");
}

/// A better or equal result stays waived. A worse one, another limit, a fixed finding and a
/// deleted object each count as usual and say why the waiver no longer applies.
#[test]
fn a_waiver_stops_applying_when_the_finding_changes() {
    let (mut s, [a, b, _]) = board();
    let first = report(&s);
    let id = waive(&mut s, &finding(&first, "annular_ring", &a), "Accepted").unwrap();
    let stale = |report: &Value| report["stale_waivers"][0]["status"].as_str().map(str::to_owned);

    // Another object of the same kind changes nothing for this waiver.
    resize(&mut s, &b, 560_000);
    assert_eq!((rings(&report(&s)), stale(&report(&s))), (2, None));

    resize(&mut s, &a, 620_000);
    assert_eq!((rings(&report(&s)), stale(&report(&s))), (2, None), "a wider ring is still covered");
    resize(&mut s, &a, 580_000);
    let worse = report(&s);
    assert_eq!((rings(&worse), stale(&worse).as_deref()), (3, Some("worse")));
    assert_eq!(worse["stale_waivers"][0]["waiver"]["id"], json!(id));

    // Accepting it again replaces the old waiver in one step.
    let board = view(&s).target.board;
    let again = finding(&worse, "annular_ring", &a);
    s.apply(WAIVE_FINDING, &json!({"board":board,"finding":again,"reason":"Rechecked","replaces":id,"expected_revision":s.revision()})).unwrap();
    assert_eq!(s.project().unwrap().board.waivers.len(), 1);
    assert_eq!((rings(&report(&s)), stale(&report(&s))), (2, None));

    let mut rules = view(&s).effective_rules().values;
    rules.min_annular_ring_nm = 90_000;
    s.apply(SET_RULES, &json!({"board":board,"rules":rules,"expected_revision":s.revision()})).unwrap();
    assert_eq!((rings(&report(&s)), stale(&report(&s)).as_deref()), (3, Some("limit_changed")));
    resize(&mut s, &a, 800_000);
    assert_eq!((rings(&report(&s)), stale(&report(&s)).as_deref()), (2, Some("resolved")));
    s.apply(crate::DELETE_TRACKS, &json!({"vias":[a],"expected_revision":s.revision()})).unwrap();
    assert_eq!((rings(&report(&s)), stale(&report(&s)).as_deref()), (2, Some("object_missing")));
}

/// Findings without a value are matched by position, and each waiver covers one finding.
#[test]
fn unmeasured_findings_are_matched_by_position_and_one_at_a_time() {
    let violation = |kind, x_nm, measure| Violation {
        origin: Default::default(),
        kind,
        message: String::new(),
        at: Point { x_nm, y_nm: 0 },
        items: vec!["footprint-2".into(), "footprint-1".into()],
        clearance: None,
        nets: Vec::new(),
        measure,
    };
    let waiver = |kind, measure| Waiver {
        id: Uuid::from_u128(1),
        kind,
        items: vec!["footprint-1".into(), "footprint-2".into()],
        jumper_conflict: None,
        measure,
        at: Point { x_nm: 0, y_nm: 0 },
        reason: "Accepted".into(),
    };
    let overlap = waiver(Kind::CourtyardOverlap, None);
    assert_eq!(overlap.covers(&violation(Kind::CourtyardOverlap, TOLERANCE_NM, None)), Ok(()));
    assert_eq!(overlap.covers(&violation(Kind::CourtyardOverlap, TOLERANCE_NM + 1, None)), Err(Stale::Moved));
    let spokes = |value| Some(Measure { value, limit: 2, gap_limit: None, layer: None, crosses: false });
    let thermal = waiver(Kind::ThermalSpokes, spokes(1));
    assert_eq!(thermal.covers(&violation(Kind::ThermalSpokes, 5 * MM, spokes(1))), Ok(()));
    assert_eq!(thermal.covers(&violation(Kind::ThermalSpokes, 0, spokes(0))), Err(Stale::Worse), "a spoke is never rounding");

    let mut applied = Applied { open: vec![(overlap, None)], waived: Vec::new() };
    assert!(applied.take(violation(Kind::CourtyardOverlap, 0, None)).is_none());
    assert!(applied.take(violation(Kind::CourtyardOverlap, 0, None)).is_some(), "a second finding counts");

    assert!(violation(Kind::Clearance, 0, Some(Measure { value: 1, limit: 2, gap_limit: None, layer: None, crosses: false })).can_be_waived());
    assert!(!violation(Kind::Clearance, 0, None).can_be_waived(), "zone copper spacing has no value to compare");
    assert!(!violation(Kind::UnsupportedGeometry, 0, None).can_be_waived());
}

/// A refused request names the problem and leaves the board and its history unchanged.
#[test]
fn bad_requests_change_nothing() {
    let (mut s, [a, ..]) = board();
    let ring = finding(&report(&s), "annular_ring", &a);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let edited = |field: &str, value: Value| {
        let mut finding = ring.clone();
        finding[field] = value;
        finding
    };
    for (finding, reason) in [
        (ring.clone(), String::new()),
        (ring.clone(), "two\nlines".into()),
        (ring.clone(), "x".repeat(MAX_REASON + 1)),
        (edited("kind", json!("no_outline")), "Accepted".into()),
        (edited("measure", Value::Null), "Accepted".into()),
        (edited("items", json!([])), "Accepted".into()),
        (json!({}), "Accepted".into()),
    ] {
        let error = waive(&mut s, &finding, &reason).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)), "{finding} {reason}: {error:?}");
    }
    let missing = edited("items", json!([Uuid::from_u128(7)]));
    assert!(matches!(waive(&mut s, &missing, "Accepted").unwrap_err(), CommandError::NotFound(_)));
    assert_eq!((s.revision(), encode_documents(s.snapshot().unwrap()).unwrap()), (revision, before));
}

/// A board whose pad overrides were all reset keeps format 60 once its last waiver is removed,
/// also after a reopen.
#[test]
fn a_waiver_keeps_the_pad_override_marker_across_a_reopen() {
    let (mut s, [a, ..]) = board();
    let mut project = (*s.snapshot().unwrap()).clone();
    Arc::make_mut(&mut project.board).pad_override_format = true;
    s.open_snapshot(Arc::new(project));
    let flagged = encode_documents(s.snapshot().unwrap()).unwrap();
    let ring = finding(&report(&s), "annular_ring", &a);
    let id = waive(&mut s, &ring, "Accepted").unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut s = Session::default();
    s.open_snapshot(decode_documents(&saved).unwrap());
    let board = view(&s).target.board;
    s.apply(REMOVE_WAIVER, &json!({"board":board,"waiver":id,"expected_revision":s.revision()})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), flagged);
}

/// Of two waivers between the same objects, a finding takes the one that accepted the smallest
/// miss, so the more lenient one is left for the worse finding, whatever their ID order.
#[test]
fn the_tightest_covering_waiver_is_used() {
    let at = Point { x_nm: 0, y_nm: 0 };
    let items = vec!["footprint-1:1".to_owned()];
    let measure = |value| Some(Measure { value, limit: 100_000, gap_limit: None, layer: None, crosses: false });
    let waiver = |id, value| Waiver {
        id: Uuid::from_u128(id),
        kind: Kind::AnnularRing,
        items: items.clone(),
        jumper_conflict: None,
        measure: measure(value),
        at,
        reason: "Accepted".into(),
    };
    let finding = |value| Violation {
        origin: Default::default(),
        kind: Kind::AnnularRing,
        message: String::new(),
        at,
        items: items.clone(),
        clearance: None,
        nets: Vec::new(),
        measure: measure(value),
    };
    // The lenient waiver comes first in ID order.
    let mut applied = Applied { open: vec![(waiver(1, 50_000), None), (waiver(2, 75_000), None)], waived: Vec::new() };
    assert!(applied.take(finding(75_000)).is_none());
    assert!(applied.take(finding(50_000)).is_none(), "the lenient waiver is left for the worse finding");
    assert!(applied.open.is_empty());
    assert_eq!(applied.waived.iter().map(|waived| waived.waiver.as_u128()).collect::<Vec<_>>(), [2, 1]);
}

#[test]
fn hole_waivers_distinguish_minimum_from_maximum_before_tolerance() {
    for kind in [Kind::PlatedDrill, Kind::PlatedSlotWidth, Kind::NonPlatedDrill, Kind::NonPlatedSlotWidth] {
        let at = Point { x_nm: 0, y_nm: 0 };
        let items = vec!["footprint-1:2".to_owned()];
        let measure = |value| Some(Measure { value, limit: 400_000, gap_limit: None, layer: None, crosses: false });
        let finding = |value| Violation {
            origin: Default::default(),
            kind,
            message: String::new(),
            at,
            items: items.clone(),
            clearance: None,
            nets: Vec::new(),
            measure: measure(value),
        };
        for sign in [-1, 1] {
            let waiver = Waiver {
                id: Uuid::from_u128(1),
                kind,
                items: items.clone(),
                measure: measure(400_000 + sign * 50),
                jumper_conflict: None,
                at,
                reason: "Accepted".into(),
            };
            assert_eq!(waiver.covers(&finding(400_000 + sign)), Ok(()));
            assert_eq!(waiver.covers(&finding(400_000 - sign)), Err(Stale::LimitChanged));
        }
    }
}

/// A parallel run waiver stops applying when the gap limit changes, also when the allowed length
/// and the measured length stay the same.
#[test]
fn a_parallel_run_waiver_follows_its_gap_limit() {
    let at = Point { x_nm: 0, y_nm: 0 };
    let measure = |gap| Some(Measure { value: 10 * MM, limit: 5 * MM, gap_limit: Some(gap), layer: None, crosses: false });
    let items = vec!["a".to_owned(), "b".to_owned()];
    let waiver = Waiver {
        id: Uuid::from_u128(1),
        kind: Kind::ParallelRun,
        items: items.clone(),
        measure: measure(300_000),
        jumper_conflict: None,
        at,
        reason: "Accepted".into(),
    };
    let finding = |gap| Violation {
        origin: Default::default(),
        kind: Kind::ParallelRun,
        message: String::new(),
        at,
        items: items.clone(),
        clearance: None,
        nets: Vec::new(),
        measure: measure(gap),
    };
    assert_eq!(waiver.covers(&finding(300_000)), Ok(()));
    assert_eq!(waiver.covers(&finding(400_000)), Err(Stale::LimitChanged));
}

/// An edge clearance waiver for copper that touches the Board Outline does not accept the same
/// copper crossing it, though both measure a gap of zero; a crossing waiver accepts contact.
#[test]
fn an_edge_contact_waiver_does_not_cover_a_crossing() {
    let at = Point { x_nm: 0, y_nm: 0 };
    let measure = |crosses| Some(Measure { crosses, ..Measure::new(0., 500_000) });
    let items = vec!["footprint-1:1".to_owned()];
    let waiver = |crosses| Waiver {
        id: Uuid::from_u128(1),
        kind: Kind::EdgeClearance,
        items: items.clone(),
        measure: measure(crosses),
        jumper_conflict: None,
        at,
        reason: "Accepted".into(),
    };
    let finding = |crosses| Violation {
        origin: Default::default(),
        kind: Kind::EdgeClearance,
        message: String::new(),
        at,
        items: items.clone(),
        clearance: None,
        nets: Vec::new(),
        measure: measure(crosses),
    };
    assert_eq!(waiver(false).covers(&finding(false)), Ok(()));
    assert_eq!(waiver(false).covers(&finding(true)), Err(Stale::Worse));
    assert_eq!(waiver(true).covers(&finding(true)), Ok(()));
    assert_eq!(waiver(true).covers(&finding(false)), Ok(()));
}

/// A thermal spoke waiver accepts the finding on its own zone layer only, so the same pad starved
/// on another layer of a multi-layer zone still counts.
#[test]
fn a_thermal_waiver_keeps_to_its_layer() {
    let at = Point { x_nm: 0, y_nm: 0 };
    let [inner, outer] = [Uuid::from_u128(10), Uuid::from_u128(11)];
    let measure = |layer| Some(Measure { value: 1, limit: 2, gap_limit: None, layer: Some(layer), crosses: false });
    let items = vec!["footprint-1:1".to_owned(), Uuid::from_u128(20).to_string()];
    let waiver = Waiver {
        id: Uuid::from_u128(1),
        kind: Kind::ThermalSpokes,
        items: sorted(&items),
        measure: measure(inner),
        jumper_conflict: None,
        at,
        reason: "Accepted".into(),
    };
    let finding = |layer| Violation {
        origin: Default::default(),
        kind: Kind::ThermalSpokes,
        message: String::new(),
        at,
        items: items.clone(),
        clearance: None,
        nets: Vec::new(),
        measure: measure(layer),
    };
    let mut applied = Applied { open: vec![(waiver, None)], waived: Vec::new() };
    assert!(applied.take(finding(outer)).is_some(), "another layer's finding counts");
    assert!(applied.take(finding(inner)).is_none());
}

/// A board with a teardrop still takes and drops waivers: they change no copper, so the teardrop
/// guard lets them through. The design check refuses teardrop boards, so the finding is read first.
#[test]
fn waivers_can_be_edited_on_a_board_with_a_teardrop() {
    use crate::board::teardrop::{EDIT_TEARDROPS, Length, Parameters, Record};
    let (mut s, [a, ..]) = board();
    let ring = finding(&report(&s), "annular_ring", &a);
    let board = view(&s).target.board;
    let layer = view(&s).setup().unwrap().copper_stack().next().unwrap().layer;
    let center = Point { x_nm: 20 * MM, y_nm: 20 * MM };
    let end = Point { x_nm: 20 * MM + 600_000, y_nm: 20 * MM };
    s.apply(ADD_VIA, &json!({"at":center,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
    s.apply(crate::ADD_TRACKS, &json!({"layer":layer,"width_nm":100_000,"points":[center,end],"expected_revision":s.revision()})).unwrap();
    let track = view(&s).tracks().iter().find(|track| track.start == center).unwrap().id;
    let via = view(&s).vias().iter().find(|via| via.at == center).unwrap().id;
    let record = Record {
        id: Uuid::from_u128(0x1369),
        via,
        track,
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
    };
    s.apply(EDIT_TEARDROPS, &json!({"board":board,"expected_revision":s.revision(),"edits":{"add":[record],"remove":[]}})).unwrap();
    assert_eq!(view(&s).teardrops(), &[record]);

    let id = waive(&mut s, &ring, "Agreed with the fabricator").unwrap();
    assert_eq!(s.project().unwrap().board.waivers.iter().map(|waiver| waiver.id.to_string()).collect::<Vec<_>>(), std::slice::from_ref(&id));
    s.apply(REMOVE_WAIVER, &json!({"board":board,"waiver":id,"expected_revision":s.revision()})).unwrap();
    assert!(s.project().unwrap().board.waivers.is_empty());
    assert_eq!(view(&s).teardrops(), &[record]);
}
