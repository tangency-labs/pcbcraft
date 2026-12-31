//! Internal footprint wire-jumper DRC findings through sync and resumable board checks.

use super::*;
use crate::{
    ADD_TRACKS, ASSIGN_FOOTPRINT, DELETE_SYMBOL, INITIALIZE_BOARD_SETUP, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, SET_FOOTPRINT_TRANSFORM, Session,
    SessionScope,
    board::{
        definition::{CURRENT_FORMAT, USER_ARTWORK_FORMAT},
        local_nets::{LocalNets, Row},
        track::tests::{copper_layers, view},
        update::{APPLY_UPDATE, INITIALIZE_BASELINE, PREVIEW_UPDATE},
    },
    net_labels,
    persistence::{decode_documents, encode_documents},
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;

/// Build a valid SMD footprint definition with optional `jumper_groups` (`pcbcraft-footprint/14`).
fn footprint_def(library: &str, id: &str, pads: &[(&str, i64, i64)], jumper_groups: &[(&str, &[&str])]) -> Value {
    let format = if jumper_groups.is_empty() { CURRENT_FORMAT } else { USER_ARTWORK_FORMAT };
    let pad_rows: Vec<_> = pads
        .iter()
        .map(|(number, x_nm, y_nm)| {
            json!({
                "number": number,
                "center": { "x_nm": x_nm, "y_nm": y_nm },
                "width_nm": 1_000_000,
                "height_nm": 1_000_000,
                "rotation": 0,
                "shape": "rectangle",
                "copper": "component_side"
            })
        })
        .collect();
    let mut def = json!({
        "format": format,
        "library": library,
        "id": id,
        "revision": 1,
        "name": id,
        "license": "MIT OR Apache-2.0",
        "source": { "kind": "original", "reference": "test", "locator": "test" },
        "pads": pad_rows,
        "graphics": []
    });
    if !jumper_groups.is_empty() {
        let groups: Vec<_> = jumper_groups.iter().map(|(gid, members)| json!({ "id": gid, "pads": members })).collect();
        def["jumper_groups"] = json!(groups);
    }
    def
}

fn two_pad_footprint(id: &str, pitch_nm: i64, jumpered: bool) -> Value {
    let half = pitch_nm / 2;
    let groups: &[(&str, &[&str])] = if jumpered { &[("j1", &["1", "2"])] } else { &[] };
    footprint_def("jumper-fixture", id, &[("1", -half, 0), ("2", half, 0)], groups)
}

/// One outlined board whose internal jumper joins distinct intended nets for the schema inventory.
pub(super) fn report_board() -> Session {
    let mut s = fixture(&two_pad_footprint("jumper-2", 5_000_000, true), &[["GND_A", "GND_B"]], true, true);
    super::tests::outline(&mut s);
    s
}

/// Use shared commands to place copies of one two-pad footprint, each with the given pin nets.
fn fixture(footprint: &Value, names: &[[&str; 2]], setup: bool, accept: bool) -> Session {
    fixture_with_layers(footprint, names, setup.then_some(2), accept)
}

fn fixture_with_layers(footprint: &Value, names: &[[&str; 2]], layers: Option<u8>, accept: bool) -> Session {
    let manifest = json!({
        "format": crate::library::LIBRARY_FORMAT,
        "id": "jumper-fixture",
        "name": "Wire-jumper fixture",
        "license": "MIT OR Apache-2.0"
    });
    let id = footprint["id"].as_str().unwrap();
    let documents = json!({"library.json": manifest.to_string(), format!("footprints/{id}.json"): footprint.to_string()});
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply("library.load_source", &json!({"source": "jumper-fixture", "documents": documents})).unwrap();
    if let Some(layers) = layers {
        s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": layers, "expected_revision": s.revision()})).unwrap();
    }
    let unconnected: Vec<&str> = footprint["pads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pad| pad["number"].as_str().unwrap())
        .filter(|number| !matches!(*number, "1" | "2"))
        .collect();
    for (index, names) in names.iter().enumerate() {
        let x_nm = i64::try_from(index).unwrap() * 20_000_000;
        s.apply(PLACE_RESISTOR, &json!({"x_nm": x_nm, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
        let symbol = &s.project().unwrap().symbols[index];
        let (component, pins) = (symbol.component_id(), symbol.pins());
        for (name, pin) in names.iter().zip(&pins) {
            if !name.is_empty() {
                s.apply(
                    net_labels::ADD,
                    &json!({"name": name, "style": "global", "x_nm": pin.x_nm, "y_nm": pin.y_nm, "expected_revision": s.revision()}),
                )
                .unwrap();
            }
        }
        let mut assign = json!({
            "component": component,
            "library": "jumper-fixture",
            "definition": id,
            "definition_revision": 1,
            "mapping": {"1": "1", "2": "2"},
            "expected_revision": s.revision()
        });
        if !unconnected.is_empty() {
            assign["unconnected_pads"] = json!(unconnected);
        }
        s.apply(ASSIGN_FOOTPRINT, &assign).unwrap();
        s.apply(
            PLACE_ASSIGNED_FOOTPRINT,
            &json!({"component": component, "x_nm": x_nm + 10_000_000, "y_nm": 10_000_000, "expected_revision": s.revision()}),
        )
        .unwrap();
    }
    if accept {
        s.apply(INITIALIZE_BASELINE, &json!({"expected_revision": s.revision()})).unwrap();
    }
    s
}

fn findings(report: &Value) -> Vec<&Value> {
    report["violations"].as_array().unwrap().iter().filter(|v| v["kind"] == "jumper_nets").collect()
}

fn history(s: &Session) -> [Vec<Option<*const crate::Project>>; 2] {
    [&s.undo, &s.redo].map(|stack| stack.iter().map(|entry| entry.project().map(Arc::as_ptr)).collect())
}

fn accept_update(s: &mut Session) {
    let board = view(s).target.board;
    s.apply(PREVIEW_UPDATE, &json!({"board": board, "expected_revision": s.revision()})).unwrap();
    let token = s.cached_board_update().unwrap().plan_token;
    s.apply(APPLY_UPDATE, &json!({"board": board, "plan_token": token, "expected_revision": s.revision()})).unwrap();
}

/// Sync DRC and resumable `CheckJob` emit one structured `jumper_nets` finding naming both
/// conflicting nets, their terminals, and the jumper pads across configured/unconfigured boards
/// and both with and without an accepted PCB connectivity baseline, without mutating state.
#[test]
fn jumper_across_two_nets_is_one_finding_naming_both_nets_terminals_and_pads() {
    let footprint = two_pad_footprint("jumper-2", 5_000_000, true);
    for setup in [false, true] {
        for accept in [false, true] {
            let mut session = fixture(&footprint, &[["GND_A", "GND_B"]], setup, accept);
            let params = json!({"board": view(&session).target.board});
            let snapshot = session.snapshot().unwrap();
            let before = encode_documents(snapshot.clone()).unwrap();
            let revision = session.revision();
            let stacks = history(&session);

            let command = session.execute(CHECK_DESIGN, &params).unwrap();
            let report = &command["design_check"];
            assert!(
                !report["violations"].as_array().unwrap().iter().any(|v| v["kind"] == "unsupported_geometry"),
                "setup={setup} accept={accept}: {report}"
            );
            let found = findings(report);
            assert_eq!(found.len(), 1, "setup={setup} accept={accept}: {found:#?}");
            let finding = found[0];
            let fp = view(&session).footprints().next().unwrap();
            assert_eq!(finding["items"], json!([format!("{}:1", fp.id), format!("{}:2", fp.id)]));
            assert_eq!(finding["at"], json!(fp.pads[0].center));
            let nets = finding["nets"].as_array().unwrap();
            let mut names: Vec<_> = nets.iter().map(|net| net["name"].as_str().unwrap()).collect();
            names.sort_unstable();
            assert_eq!(names, ["GND_A", "GND_B"]);
            assert!(nets.iter().all(|net| net["terminals"].as_array().unwrap().len() == 1), "{nets:?}");
            let mut terminal_pins: Vec<_> =
                nets.iter().flat_map(|net| net["terminals"].as_array().unwrap()).map(|t| t["terminal"].as_str().unwrap()).collect();
            terminal_pins.sort_unstable();
            assert_eq!(terminal_pins, ["1", "2"]);
            let message = finding["message"].as_str().unwrap();
            assert!(
                message.starts_with("Internal jumper group j1 joins intended nets ") && message.contains("GND_A") && message.contains("GND_B"),
                "{message}"
            );
            assert_eq!(report["counts"]["jumper_nets"], 1);

            // Resumable DRC produces the exact same report and leaves state untouched.
            let mut job = session.design_check_job(&params).unwrap();
            assert!((0..1_000).any(|_| job.step(1)), "the two-pad check must finish");
            assert_eq!(json!(job.take_report().unwrap()), *report);
            assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
            assert_eq!(session.revision(), revision);
            assert_eq!(history(&session), stacks);
            assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);

            // ReadOnly scope and reopened snapshot match identically.
            let mut reader = Session::with_scope(SessionScope::ReadOnly);
            reader.open_snapshot(snapshot.clone());
            let reader_revision = reader.revision();
            let reader_report = reader.execute(CHECK_DESIGN, &params).unwrap();
            assert_eq!(reader_report["design_check"], *report);
            assert!(Arc::ptr_eq(&snapshot, &reader.snapshot().unwrap()));
            assert_eq!(reader.revision(), reader_revision);

            let reopened = decode_documents(&before).unwrap();
            let reopened_report = json!(reopened.board_view(view(&session).target).unwrap().check_design(Rules::default()));
            assert_eq!(reopened_report, *report);
        }
    }
}

#[test]
fn jumper_conflict_names_export_pads_and_clears_after_net_repair() {
    let mut s = fixture(&two_pad_footprint("jumper-2", 5_000_000, true), &[["GND", "+5V"]], true, true);
    let report = s.execute(CHECK_DESIGN, &json!({})).unwrap();
    let conflicts = findings(&report["design_check"]);
    assert_eq!(conflicts.len(), 1);
    let id = view(&s).footprints().next().unwrap().id;
    let error = view(&s).etched_footprint_copper().expect_err("export must refuse the short");
    for text in ["GND", "+5V", &format!("{id}:1"), &format!("{id}:2")] {
        assert!(conflicts[0]["message"].as_str().unwrap().contains(text), "{conflicts:?}");
        assert!(error.contains(text), "{error}");
    }
    let label = s.project().unwrap().net_labels()[1].clone();
    s.apply(
        net_labels::SET,
        &json!({"id":label.object_id(),"name":"GND","style":"global","x_nm":label.at.x_nm,"y_nm":label.at.y_nm,"expected_revision":s.revision()}),
    )
    .unwrap();
    accept_update(&mut s);
    let after = s.execute(CHECK_DESIGN, &json!({})).unwrap();
    assert!(findings(&after["design_check"]).is_empty());
    assert!(view(&s).etched_footprint_copper().is_ok());
}

/// Approval survives a round trip, but not a different short at the same pads and position,
/// even if the jumper briefly stopped shorting anything between accepted updates.
#[test]
fn jumper_waiver_is_bound_to_the_reported_conflict() {
    let mut s = fixture(&two_pad_footprint("jumper-2", 5_000_000, true), &[["GND", "+5V"]], true, true);
    super::tests::outline(&mut s);
    let board = view(&s).target.board;
    let before = s.check_design(&json!({})).unwrap();
    super::finding_tests::validate_report(&before);
    let original = findings(&before)[0];
    let plain = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = crate::persistence::test_board_path(&plain);
    assert_ne!(serde_json::from_slice::<Value>(&plain[&path]).unwrap()["format"], "pcbcraft-board/100");
    let waive = |s: &mut Session, finding: &Value| {
        s.apply(waivers::WAIVE_FINDING, &json!({"board":board,"finding":finding,"reason":"Reviewed","expected_revision":s.revision()}))
    };
    let mut missing = original.clone();
    missing.as_object_mut().unwrap().remove("nets");
    assert!(waive(&mut s, &missing).is_err());
    waive(&mut s, original).unwrap();
    let accepted = s.check_design(&json!({})).unwrap();
    super::finding_tests::validate_report(&accepted);
    assert_eq!(accepted["waived"][0]["finding"], *original);
    assert!(view(&s).etched_footprint_copper().is_err());
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let record: Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(record["format"], "pcbcraft-board/100");
    assert_eq!(record["waivers"][0]["jumper_conflict"].as_array().unwrap().len(), 32);
    for version in [97, 98, 99] {
        let mut earlier = saved.clone();
        let mut edited = record.clone();
        edited["format"] = json!(format!("pcbcraft-board/{version}"));
        earlier.insert(path.clone(), serde_json::to_vec(&edited).unwrap());
        assert!(decode_documents(&earlier).unwrap_err().contains("jumper waivers require board format pcbcraft-board/100"));
    }
    let mut reader = Session::default();
    reader.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(reader.check_design(&json!({})).unwrap(), accepted);
    let mut legacy = reader.project().unwrap().clone();
    Arc::make_mut(&mut Arc::make_mut(&mut legacy.board).waivers)[0].jumper_conflict = None;
    let unbound = encode_documents(Arc::new(legacy)).unwrap();
    reader.open_snapshot(decode_documents(&unbound).unwrap());
    let stale = reader.check_design(&json!({})).unwrap();
    super::finding_tests::validate_report(&stale);
    assert_eq!(stale["counts"]["jumper_nets"], 1);
    assert_eq!(stale["stale_waivers"][0]["status"], "nets_changed");

    for name in ["GND", "+3V3"] {
        let label = s.project().unwrap().net_labels()[1].clone();
        s.apply(
            net_labels::SET,
            &json!({"id":label.object_id(),"name":name,"style":"global","x_nm":label.at.x_nm,"y_nm":label.at.y_nm,"expected_revision":s.revision()}),
        )
        .unwrap();
        accept_update(&mut s);
        let report = s.check_design(&json!({})).unwrap();
        super::finding_tests::validate_report(&report);
        if name == "GND" {
            assert_eq!(report["stale_waivers"][0]["status"], "resolved", "{report}");
            let stale = encode_documents(s.snapshot().unwrap()).unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&stale[&path]).unwrap()["format"], "pcbcraft-board/100");
            reader.open_snapshot(decode_documents(&stale).unwrap());
            assert_eq!(reader.check_design(&json!({})).unwrap(), report);
            continue;
        }
        let changed = findings(&report)[0];
        assert_eq!(changed["items"], original["items"]);
        assert_eq!(changed["at"], original["at"]);
        assert_eq!(report["counts"]["jumper_nets"], 1);
        assert_eq!(report["stale_waivers"][0]["status"], "nets_changed");
        assert!(report.get("waived").is_none());
        let saved = encode_documents(s.snapshot().unwrap()).unwrap();
        reader.open_snapshot(decode_documents(&saved).unwrap());
        assert_eq!(reader.check_design(&json!({})).unwrap(), report);
        waive(&mut s, changed).unwrap();
        assert_eq!(s.check_design(&json!({})).unwrap()["waived"][0]["finding"], *changed);
    }
}

#[test]
fn jumper_waiver_and_blind_via_share_one_board_format() {
    let mut s = fixture_with_layers(&two_pad_footprint("jumper-2", 5_000_000, true), &[["GND", "+5V"]], Some(4), true);
    super::tests::outline(&mut s);
    let stack = crate::board::track::copper_stack(s.project().unwrap());
    let span = json!({"start": stack[0], "end": stack[1]});
    let via = json!({"at":{"x_nm":5_000_000,"y_nm":5_000_000},"span":span,"expected_revision":s.revision()});
    s.apply(crate::ADD_VIA, &via).unwrap();
    let board = view(&s).target.board;
    let report = s.check_design(&json!({})).unwrap();
    let finding = findings(&report)[0];
    let plain = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = crate::persistence::test_board_path(&plain);
    assert_eq!(serde_json::from_slice::<Value>(&plain[&path]).unwrap()["format"], "pcbcraft-board/99");
    let waiver = json!({"board":board,"finding":finding,"reason":"Reviewed","expected_revision":s.revision()});
    s.apply(waivers::WAIVE_FINDING, &waiver).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let record: Value = serde_json::from_slice(&saved[&path]).unwrap();
    assert_eq!(record["format"], "pcbcraft-board/100");
    assert_eq!(record["vias"][0]["span"], span);
    s.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
    let reopened = s.check_design(&json!({})).unwrap();
    assert_eq!(reopened["waived"][0]["finding"], *finding);
    let mut limited = Session::default();
    limited.open_snapshot(decode_documents(&saved).unwrap());
    let rules = crate::board::rules::Values { min_plated_drill_nm: 300_000, ..Default::default() };
    let params = json!({"board":board,"rules":rules,"expected_revision":limited.revision()});
    limited.apply(crate::SET_RULES, &params).unwrap();
    let combined = encode_documents(limited.snapshot().unwrap()).unwrap();
    let record: Value = serde_json::from_slice(&combined[&path]).unwrap();
    assert_eq!(record["format"], "pcbcraft-board/100");
    assert_eq!(record["rules"]["format"], "pcbcraft-rules/2");
    assert_eq!(encode_documents(decode_documents(&combined).unwrap()).unwrap(), combined);

    limited.apply(crate::SET_REMOVAL_LIMIT, &json!({"board":board,"limit":4,"expected_revision":limited.revision()})).unwrap();
    let with_limit = encode_documents(limited.snapshot().unwrap()).unwrap();
    let limit_record: Value = serde_json::from_slice(&with_limit[&path]).unwrap();
    assert_eq!(limit_record["format"], "pcbcraft-board/102");
    assert_eq!(limit_record["removal_limit"], 4);
    assert_eq!(limit_record["vias"][0]["span"], span);
    assert_eq!(limit_record["rules"]["format"], "pcbcraft-rules/2");
    assert_eq!(encode_documents(decode_documents(&with_limit).unwrap()).unwrap(), with_limit);
    limited.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(limited.snapshot().unwrap()).unwrap(), combined);

    let id = &reopened["waived"][0]["waiver"];
    s.apply(waivers::REMOVE_WAIVER, &json!({"board":board,"waiver":id,"expected_revision":s.revision()})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), plain);
}

/// Move the jumper from remote A to remote B, reusing A's label and accepted slot.
/// The original approval must not follow the label, including across save and reopen.
#[test]
fn jumper_waiver_distinguishes_remote_networks_with_the_same_name() {
    for accept in [false, true] {
        let mut s = fixture(&two_pad_footprint("jumper-2", 5_000_000, true), &[["GND", "A"], ["A", ""], ["B", ""]], true, accept);
        super::tests::outline(&mut s);
        let board = view(&s).target.board;
        let waive = |s: &mut Session, finding: &Value| {
            s.apply(waivers::WAIVE_FINDING, &json!({"board":board,"finding":finding,"reason":"Reviewed","expected_revision":s.revision()}))
        };
        let before = s.check_design(&json!({})).unwrap();
        let original = findings(&before)[0];
        let mut incomplete = original.clone();
        incomplete["nets"][0].as_object_mut().unwrap().remove("network");
        assert!(waive(&mut s, &incomplete).is_err());
        waive(&mut s, original).unwrap();
        let labels = s.project().unwrap().net_labels().to_vec();
        for (index, name) in [(1, "TEMP"), (2, "OLD"), (3, "A"), (1, "A")] {
            let label = &labels[index];
            s.apply(
                net_labels::SET,
                &json!({"id":label.object_id(),"name":name,"style":"global","x_nm":label.at.x_nm,"y_nm":label.at.y_nm,"expected_revision":s.revision()}),
            )
            .unwrap();
        }
        if accept {
            assert_eq!(s.check_design(&json!({})).unwrap()["waived"][0]["finding"], *original);
            accept_update(&mut s);
        }
        let report = s.check_design(&json!({})).unwrap();
        assert_eq!(report["counts"]["jumper_nets"], 1, "{report}");
        assert_eq!(report["stale_waivers"][0]["status"], "nets_changed");
        let changed = findings(&report)[0];
        assert_eq!(changed["items"], original["items"]);
        assert_eq!(changed["at"], original["at"]);
        let named_a = |v: &Value| v["nets"].as_array().unwrap().iter().find(|n| n["name"] == "A").unwrap().clone();
        let mut old = named_a(original);
        let mut new = named_a(changed);
        assert_ne!(old.as_object_mut().unwrap().remove("network"), new.as_object_mut().unwrap().remove("network"));
        if accept {
            assert_eq!(old, new, "same accepted slot, name, terminals and pads");
        }
        let mut reader = Session::default();
        reader.open_snapshot(decode_documents(&encode_documents(s.snapshot().unwrap()).unwrap()).unwrap());
        assert_eq!(reader.check_design(&json!({})).unwrap(), report);
        waive(&mut reader, changed).unwrap();
        assert_eq!(reader.check_design(&json!({})).unwrap()["waived"][0]["finding"], *changed);
    }
}

#[test]
fn only_the_conflicting_disjoint_jumper_group_is_reported() {
    let pads = [("1", -3_000_000, 0), ("2", -1_000_000, 0), ("3", 1_000_000, 0), ("4", 3_000_000, 0)];
    let def = footprint_def("jumper-fixture", "two-groups", &pads, &[("bad", &["1", "2"]), ("idle", &["3", "4"])]);
    let mut s = fixture(&def, &[["GND", "+5V"]], true, true);
    let report = s.execute(CHECK_DESIGN, &json!({})).unwrap();
    let conflicts = findings(&report["design_check"]);
    assert_eq!(conflicts.len(), 1);
    let id = view(&s).footprints().next().unwrap().id;
    assert_eq!(conflicts[0]["items"], json!([format!("{id}:1"), format!("{id}:2")]));
}

/// Overlapping jumper groups bridging two nets through a shared unassigned pad produce one
/// canonical `jumper_nets` finding naming both groups, both nets, both terminals, and all three
/// pads, identically with or without an accepted baseline and regardless of group/pad ordering.
#[test]
fn overlapping_jumper_groups_report_one_canonical_finding_with_and_without_baseline() {
    let pads = [("1", -5_000_000, 0), ("2", 5_000_000, 0), ("3", 0, 5_000_000)];
    let forward = footprint_def("jumper-fixture", "overlap-fwd", &pads, &[("first", &["3", "2"]), ("second", &["3", "1"])]);
    let reversed = footprint_def("jumper-fixture", "overlap-rev", &[pads[2], pads[1], pads[0]], &[("second", &["1", "3"]), ("first", &["2", "3"])]);

    for accept in [false, true] {
        let mut s_fwd = fixture(&forward, &[["GND_A", "GND_B"]], true, accept);
        let mut s_rev = fixture(&reversed, &[["GND_A", "GND_B"]], true, accept);

        let r_fwd = s_fwd.execute(CHECK_DESIGN, &json!({})).unwrap()["design_check"].clone();
        let r_rev = s_rev.execute(CHECK_DESIGN, &json!({})).unwrap()["design_check"].clone();

        let f_fwd = findings(&r_fwd);
        let f_rev = findings(&r_rev);
        assert_eq!(f_fwd.len(), 1, "accept={accept}: {f_fwd:#?}");
        assert_eq!(f_fwd, f_rev, "accept={accept}: group/pad ordering must not alter finding");

        let fp = view(&s_fwd).footprints().next().unwrap();
        let pad1 = fp.pads.iter().find(|pad| pad.number == "1").unwrap();
        assert_eq!(f_fwd[0]["items"], json!([format!("{}:1", fp.id), format!("{}:2", fp.id), format!("{}:3", fp.id)]));
        assert_eq!(f_fwd[0]["at"], json!(pad1.center));
        let msg = f_fwd[0]["message"].as_str().unwrap();
        assert!(msg.starts_with("Internal jumper groups first, second join intended nets "), "{msg}");
        assert!(msg.contains("GND_A") && msg.contains("GND_B"), "{msg}");

        // Resumable DRC matches sync DRC.
        let mut job = s_fwd.design_check_job(&json!({})).unwrap();
        assert!((0..1_000).any(|_| job.step(1)));
        assert_eq!(json!(job.take_report().unwrap()), r_fwd);
    }
}

/// Non-conflicting cases (independent single-net placements, plain footprints, single-netted or
/// completely unwired jumpers, and same-net jumpers joining two copper islands) emit zero
/// `jumper_nets` findings and never abort DRC.
#[test]
fn non_conflicting_and_unassigned_jumpers_do_not_create_findings_or_abort_drc() {
    let jumper = fixture(&two_pad_footprint("jumper-2", 5_000_000, true), &[["GND_A", "GND_A"], ["GND_B", "GND_B"]], true, true);
    let plain = fixture(&two_pad_footprint("plain-5", 5_000_000, false), &[["GND_A", "GND_B"]], true, true);
    let partial_unaccepted = fixture(&two_pad_footprint("jumper-2", 5_000_000, true), &[["GND_A", ""]], true, false);
    let partial_accepted = fixture(&two_pad_footprint("jumper-2", 5_000_000, true), &[["GND_A", ""]], true, true);
    let unwired_unaccepted = fixture(&two_pad_footprint("jumper-2", 5_000_000, true), &[["", ""]], true, false);
    let unwired_accepted = fixture(&two_pad_footprint("jumper-2", 5_000_000, true), &[["", ""]], true, true);

    for mut session in [jumper, plain, partial_unaccepted, partial_accepted, unwired_unaccepted, unwired_accepted] {
        let report = session.execute(CHECK_DESIGN, &json!({})).unwrap()["design_check"].clone();
        assert!(findings(&report).is_empty(), "{report}");
        assert!(!report["violations"].as_array().unwrap().iter().any(|v| v["kind"] == "unsupported_geometry"), "{report}");
        let mut job = session.design_check_job(&json!({})).unwrap();
        assert!((0..1_000).any(|_| job.step(1)));
        assert_eq!(json!(job.take_report().unwrap()), report);
    }

    // Same-net jumper bridging two routed stubs of GND_A has zero unrouted, short, or jumper findings.
    let mut bridged = fixture(&two_pad_footprint("jumper-2", 5_000_000, true), &[["GND_A", "GND_A"]], true, true);
    let layers = copper_layers(&bridged);
    let fp = view(&bridged).footprints().next().unwrap();
    let (a, b) = (fp.pads[0].center, fp.pads[1].center);
    for pad in [a, b] {
        let end = Point { x_nm: pad.x_nm, y_nm: pad.y_nm + 3_000_000 };
        bridged
            .apply(ADD_TRACKS, &json!({"layer": layers[0], "width_nm": 250_000, "points": [pad, end], "expected_revision": bridged.revision()}))
            .unwrap();
    }
    let report = bridged.execute(CHECK_DESIGN, &json!({})).unwrap()["design_check"].clone();
    assert!(findings(&report).is_empty(), "{report}");
    assert_eq!(report["counts"].get("unconnected"), None);
    assert_eq!(report["counts"].get("short"), None);
    assert_eq!(view(&bridged).copper_shorts().unwrap().total, 0);
}

/// Multi-pad pin mappings deduplicate terminals, rotated/back-side placements report the
/// transformed pad center, and multi-group footprints report only conflicting components.
#[test]
fn multi_pad_mapping_transform_and_mixed_groups() {
    let footprint = footprint_def(
        "mixed-lib",
        "mixed-6",
        &[
            ("4", 3_000_000, 0),
            ("2", -1_000_000, 2_000_000),
            ("1", -3_000_000, 0),
            ("3", 1_000_000, 2_000_000),
            ("5", -3_000_000, -3_000_000),
            ("6", 3_000_000, -3_000_000),
        ],
        &[("conflict", &["2", "1", "3"]), ("single", &["4", "5"]), ("unwired", &["6", "5"])],
    );
    let manifest = json!({"format": crate::library::LIBRARY_FORMAT, "id": "mixed-lib", "name": "Mixed", "license": "MIT OR Apache-2.0"});
    let documents = json!({"library.json": manifest.to_string(), "footprints/mixed-6.json": footprint.to_string()});
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply("library.load_source", &json!({"source": "mixed-lib", "documents": documents})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": s.revision()})).unwrap();
    s.apply(PLACE_RESISTOR, &json!({"x_nm": 0, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
    let symbol = &s.project().unwrap().symbols[0];
    let (component, pins) = (symbol.component_id(), symbol.pins());
    for (name, pin) in ["GND_A", "GND_B"].iter().zip(&pins) {
        s.apply(net_labels::ADD, &json!({"name": name, "style": "global", "x_nm": pin.x_nm, "y_nm": pin.y_nm, "expected_revision": s.revision()}))
            .unwrap();
    }
    // Pin 1 maps to pads ["1", "3", "4"] (multi-pad pin mapping!), pin 2 maps to pad "2", pads 5 and 6 are unconnected.
    s.apply(
        ASSIGN_FOOTPRINT,
        &json!({
            "component": component,
            "library": "mixed-lib",
            "definition": "mixed-6",
            "definition_revision": 1,
            "mapping": {"1": ["1", "3", "4"], "2": "2"},
            "unconnected_pads": ["5", "6"],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    s.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component": component, "x_nm": 15_000_000, "y_nm": 20_000_000, "expected_revision": s.revision()}))
        .unwrap();
    let fp_id = view(&s).footprints().next().unwrap().id;
    s.apply(
        SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint": fp_id, "x_nm": 15_000_000, "y_nm": 20_000_000, "rotation": 90, "side": "back", "expected_revision": s.revision()}),
    )
    .unwrap();
    s.apply(INITIALIZE_BASELINE, &json!({"expected_revision": s.revision()})).unwrap();

    let report = s.execute(CHECK_DESIGN, &json!({})).unwrap()["design_check"].clone();
    let found = findings(&report);
    // "conflict" spans GND_A (pads 1, 3) and GND_B (pad 2) -> 1 finding; "single"+"unwired" share pad 5 and only touch GND_A (pad 4) -> 0 findings.
    assert_eq!(found.len(), 1, "{found:#?}");
    let fp = view(&s).footprints().next().unwrap();
    let pad1 = fp.pads.iter().find(|pad| pad.number == "1").unwrap();
    assert_eq!(found[0]["at"], json!(pad1.center));
    assert_eq!(found[0]["items"], json!([format!("{fp_id}:1"), format!("{fp_id}:2"), format!("{fp_id}:3")]));
    // Pin "1" is mapped to both pads "1" and "3" in the conflict group, so terminals must be deduplicated to 1 entry.
    for net in found[0]["nets"].as_array().unwrap() {
        assert_eq!(net["terminals"].as_array().unwrap().len(), 1, "{net:?}");
    }
}

/// Accepted baseline findings ignore unaccepted schematic edits and deleted symbols until
/// reviewed Update PCB applies the change.
#[test]
fn accepted_baseline_ignores_unaccepted_schematic_edits_and_deletions_until_update() {
    let mut s = fixture(&two_pad_footprint("jumper-2", 5_000_000, true), &[["GND_A", "GND_B"]], true, true);
    let before = s.execute(CHECK_DESIGN, &json!({})).unwrap()["design_check"].clone();
    assert_eq!(findings(&before).len(), 1);

    // Edit schematic without accepting: replace pin 2's GND_B label with GND_A by deleting the symbol.
    let symbol_id = s.project().unwrap().symbols[0].id();
    s.apply(DELETE_SYMBOL, &json!({"symbol": symbol_id, "expected_revision": s.revision()})).unwrap();

    // Still reported from the accepted baseline until APPLY_UPDATE.
    let pending = s.execute(CHECK_DESIGN, &json!({})).unwrap()["design_check"].clone();
    assert_eq!(findings(&pending).len(), 1);

    accept_update(&mut s);
    let after = s.execute(CHECK_DESIGN, &json!({})).unwrap()["design_check"].clone();
    assert!(findings(&after).is_empty(), "{after}");
}

fn local_jumper() -> (Session, u64) {
    let mut s = fixture(&two_pad_footprint("jumper-2", 5_000_000, true), &[["GND_A", "GND_A"]], true, false);
    let mut project = s.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    let mut standalone = board.footprints()[0].clone();
    standalone.id += 1;
    standalone.component = 0;
    standalone.board_reference = Some("J1".into());
    standalone.mapping = Some(BTreeMap::new());
    standalone.unconnected_pads = vec!["1".into(), "2".into()];
    standalone.x_nm = 25_000_000;
    let fp_num = standalone.id;
    board.append(standalone).unwrap();
    let rows = vec![
        Row::Net { id: 1, name: "LOCAL_A".into() },
        Row::Net { id: 2, name: "LOCAL_B".into() },
        Row::Pad { footprint: fp_num, pad: "1".into(), net: 1 },
        Row::Pad { footprint: fp_num, pad: "2".into(), net: 2 },
    ];
    board.local_nets = Arc::new(LocalNets::from_rows(rows, board).unwrap());
    s.open_snapshot(Arc::new(project));
    (s, fp_num)
}

#[test]
fn local_jumper_waiver_tracks_remote_pad_and_copper_membership() {
    let (mut s, fp_num) = local_jumper();
    let layer = copper_layers(&s)[0];
    let points = json!([{"x_nm": 5_000_000, "y_nm": 5_000_000}, {"x_nm": 8_000_000, "y_nm": 5_000_000}]);
    s.apply(ADD_TRACKS, &json!({"layer":layer,"width_nm":250_000,"points":points,"expected_revision":s.revision()})).unwrap();
    let mut project = s.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    let mut remote = board.placement(fp_num).unwrap().clone();
    remote.id += 1;
    remote.board_reference = Some("J2".into());
    remote.x_nm = 40_000_000;
    let pad = Row::Pad { footprint: remote.id, pad: "1".into(), net: 1 };
    board.append(remote).unwrap();
    let copper = Row::Copper { object: board.tracks[0].id, net: 1 };
    let mut rows = board.local_nets.rows().to_vec();
    rows.extend([pad.clone(), copper.clone()]);
    board.local_nets = Arc::new(LocalNets::from_rows(rows.clone(), board).unwrap());
    s.open_snapshot(Arc::new(project));
    let target = view(&s).target.board;
    let before = s.check_design(&json!({})).unwrap();
    let original = findings(&before)[0];
    s.apply(waivers::WAIVE_FINDING, &json!({"board":target,"finding":original,"reason":"Reviewed","expected_revision":s.revision()})).unwrap();
    let saved = s.project().unwrap().clone();
    for removed in [None, Some(pad), Some(copper)] {
        let mut project = saved.clone();
        let board = Arc::make_mut(&mut project.board);
        let remaining = rows.iter().rev().filter(|row| Some(*row) != removed.as_ref()).cloned().collect();
        board.local_nets = Arc::new(LocalNets::from_rows(remaining, board).unwrap());
        s.open_snapshot(Arc::new(project));
        let report = s.check_design(&json!({})).unwrap();
        if removed.is_none() {
            assert_eq!(report["waived"][0]["finding"], *original);
        } else {
            assert_eq!(report["stale_waivers"][0]["status"], "nets_changed");
            let changed = findings(&report)[0];
            assert_ne!(changed["nets"][0]["network"], original["nets"][0]["network"]);
            assert_eq!(changed["nets"][1], original["nets"][1]);
        }
    }
}

/// A standalone board-only footprint with conflicting `local_nets` assignments across an internal
/// jumper group also emits `Kind::JumperNets` naming both local nets and pads.
#[test]
fn board_only_local_nets_conflict_across_jumper_group_emits_finding() {
    let (mut s, fp_num) = local_jumper();
    let report = s.execute(CHECK_DESIGN, &json!({})).unwrap()["design_check"].clone();
    let found = findings(&report);
    assert_eq!(found.len(), 1, "{found:#?}");
    let names: BTreeSet<_> = found[0]["nets"].as_array().unwrap().iter().map(|n| n["name"].as_str().unwrap()).collect();
    assert_eq!(names, BTreeSet::from(["LOCAL_A", "LOCAL_B"]));
    for net in found[0]["nets"].as_array().unwrap() {
        assert_eq!(net["pads"], if net["name"] == "LOCAL_A" { json!(["1"]) } else { json!(["2"]) });
    }
    assert_eq!(found[0]["items"], json!([format!("footprint-{fp_num}:1"), format!("footprint-{fp_num}:2")]));
    let mut job = s.design_check_job(&json!({})).unwrap();
    assert!((0..1_000).any(|_| job.step(1)));
    assert_eq!(json!(job.take_report().unwrap()), report);
}

/// On a board with a copper zone and a conflicting jumper group, sync DRC and resumable DRC
/// both complete without aborting, emit `JumperNets`, and report `ZoneFillUnavailable` identically.
#[test]
fn board_with_zone_and_conflicting_jumper_completes_identically_in_sync_and_resumable_drc() {
    let mut s = fixture(&two_pad_footprint("jumper-2", 5_000_000, true), &[["GND_A", "GND_B"]], true, true);
    let layers = copper_layers(&s);
    let nets = s.project().unwrap().inspect_net_registry().unwrap();
    let anchor = &nets["nets"].as_array().unwrap()[0]["anchor"];
    s.apply(
        crate::board::zones::ADD_ZONE,
        &json!({
            "layer": layers[0],
            "target": {"kind": "derived", "anchor": anchor},
            "points": [
                {"x_nm": 0, "y_nm": 0},
                {"x_nm": 30_000_000, "y_nm": 0},
                {"x_nm": 30_000_000, "y_nm": 30_000_000},
                {"x_nm": 0, "y_nm": 30_000_000}
            ],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();

    let sync = s.execute(CHECK_DESIGN, &json!({})).unwrap()["design_check"].clone();
    assert_eq!(findings(&sync).len(), 1, "{sync}");
    assert!(!sync["violations"].as_array().unwrap().iter().any(|v| v["kind"] == "unsupported_geometry"), "{sync}");
    assert_eq!(sync["counts"]["zone_fill_unavailable"], 1, "{sync}");

    let mut job = s.design_check_job(&json!({})).unwrap();
    assert!((0..2_000).any(|_| job.step(1)));
    assert_eq!(json!(job.take_report().unwrap()), sync);
}

/// Pad centers for a jumpered definition are indexed at most once per unique definition across
/// all placements, and boards without jumpered footprints perform zero pad-index visits.
#[test]
fn jumper_definition_pads_are_indexed_once_per_definition() {
    let plain = fixture(&two_pad_footprint("plain-2", 5_000_000, false), &[["GND_A", "GND_B"]], true, true);
    JUMPER_PAD_INDEX_VISITS.with(|v| v.set(0));
    let _ = view(&plain).check_design(Rules::default());
    assert_eq!(JUMPER_PAD_INDEX_VISITS.with(|v| v.get()), 0);

    let pad_names: Vec<String> = (1..=128).map(|i| i.to_string()).collect();
    let pad_specs: Vec<(&str, i64, i64)> = pad_names
        .iter()
        .enumerate()
        .map(|(i, name)| (name.as_str(), i64::try_from(i % 16).unwrap() * 2_000_000, i64::try_from(i / 16).unwrap() * 2_000_000))
        .collect();
    let group_members: Vec<&str> = pad_names.iter().map(String::as_str).collect();
    let wide = footprint_def("jumper-fixture", "jumper-128", &pad_specs, &[("wide", &group_members)]);
    let session = fixture(&wide, &[["GND_A", "GND_B"], ["GND_A", "GND_A"]], true, true);

    JUMPER_PAD_INDEX_VISITS.with(|v| v.set(0));
    let report = view(&session).check_design(Rules::default());
    assert_eq!(report.counts.get(&Kind::JumperNets), Some(&1));
    assert_eq!(JUMPER_PAD_INDEX_VISITS.with(|v| v.get()), 128);
}

/// A 1024-pad footprint joined by overlapping jumper groups keeps its complete pad list in the
/// `jumper_nets` finding while emitting a compact `next` cursor well below `MAX_CURSOR_LEN` that
/// resumes identically in sync and resumable DRC without skipping or duplicating findings.
#[test]
fn large_overlapping_jumper_component_paginates_within_cursor_limit() {
    let pad_names: Vec<String> = (1..=1024).map(|i| i.to_string()).collect();
    let pad_specs: Vec<(&str, i64, i64)> = pad_names
        .iter()
        .enumerate()
        .map(|(i, name)| (name.as_str(), i64::try_from(i % 32).unwrap() * 2_000_000, i64::try_from(i / 32).unwrap() * 2_000_000))
        .collect();
    let group_ranges = [(0, 128), (127, 255), (254, 382), (381, 509), (508, 636), (635, 763), (762, 890), (889, 1017), (1016, 1024)];
    let group_names: Vec<String> = (0..group_ranges.len()).map(|i| format!("g{i}")).collect();
    let group_slices: Vec<Vec<&str>> = group_ranges.iter().map(|&(start, end)| pad_names[start..end].iter().map(String::as_str).collect()).collect();
    let group_defs: Vec<(&str, &[&str])> = group_names.iter().zip(&group_slices).map(|(name, pads)| (name.as_str(), pads.as_slice())).collect();

    let wide = footprint_def("jumper-fixture", "jumper-1024", &pad_specs, &group_defs);
    let tail = two_pad_footprint("jumper-tail", 5_000_000, true);
    let manifest = json!({
        "format": crate::library::LIBRARY_FORMAT,
        "id": "jumper-fixture",
        "name": "Wire-jumper fixture",
        "license": "MIT OR Apache-2.0"
    });
    let documents = json!({
        "library.json": manifest.to_string(),
        "footprints/jumper-1024.json": wide.to_string(),
        "footprints/jumper-tail.json": tail.to_string()
    });
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply("library.load_source", &json!({"source": "jumper-fixture", "documents": documents})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": s.revision()})).unwrap();

    let unconnected_wide: Vec<&str> = pad_names[2..].iter().map(String::as_str).collect();
    for (index, (def_id, place_x, unconnected)) in
        [("jumper-1024", 10_000_000_i64, unconnected_wide.as_slice()), ("jumper-tail", 100_000_000, &[])].into_iter().enumerate()
    {
        let sym_x = i64::try_from(index).unwrap() * 20_000_000;
        s.apply(PLACE_RESISTOR, &json!({"x_nm": sym_x, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
        let symbol = &s.project().unwrap().symbols[index];
        let (component, pins) = (symbol.component_id(), symbol.pins());
        for (name, pin) in ["GND_A", "GND_B"].iter().zip(&pins) {
            s.apply(
                net_labels::ADD,
                &json!({"name": name, "style": "global", "x_nm": pin.x_nm, "y_nm": pin.y_nm, "expected_revision": s.revision()}),
            )
            .unwrap();
        }
        let mut assign = json!({
            "component": component,
            "library": "jumper-fixture",
            "definition": def_id,
            "definition_revision": 1,
            "mapping": {"1": "1", "2": "2"},
            "expected_revision": s.revision()
        });
        if !unconnected.is_empty() {
            assign["unconnected_pads"] = json!(unconnected);
        }
        s.apply(ASSIGN_FOOTPRINT, &assign).unwrap();
        s.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component": component, "x_nm": place_x, "y_nm": 10_000_000, "expected_revision": s.revision()}))
            .unwrap();
    }
    s.apply(INITIALIZE_BASELINE, &json!({"expected_revision": s.revision()})).unwrap();

    let full = s.execute(CHECK_DESIGN, &json!({})).unwrap()["design_check"].clone();
    assert_eq!(full["counts"]["jumper_nets"], 2, "{full}");
    let full_violations = full["violations"].as_array().unwrap();
    let large_idx = full_violations.iter().position(|v| v["kind"] == "jumper_nets" && v["items"].as_array().unwrap().len() == 1024).unwrap();
    assert!(large_idx + 1 < full_violations.len(), "1024-pad jumper finding must not be the last finding");
    let fp1 = view(&s).footprints().next().unwrap().id;
    let large_items = full_violations[large_idx]["items"].as_array().unwrap();
    assert_eq!(large_items.len(), 1024);
    assert!(large_items.contains(&json!(format!("{fp1}:1"))));
    assert!(large_items.contains(&json!(format!("{fp1}:1024"))));

    // Walk every page via `next` cursor in both sync and resumable DRC.
    let fingerprint = full["fingerprint"].as_str().unwrap().to_owned();
    let mut after: Option<String> = None;
    let mut collected = Vec::new();
    let mut saw_large_cursor = false;
    loop {
        let mut params = json!({"limit": 1, "fingerprint": fingerprint});
        if let Some(cursor) = &after {
            params["after"] = json!(cursor);
        }
        let page = s.execute(CHECK_DESIGN, &params).unwrap()["design_check"].clone();
        let mut job = s.design_check_job(&params).unwrap();
        assert!((0..2_000).any(|_| job.step(4096)), "resumable DRC page must finish");
        assert_eq!(json!(job.take_report().unwrap()), page);

        assert_eq!(page["stale"], json!(false), "{page}");
        assert_eq!(page["offset"], json!(collected.len()), "{page}");
        let items = page["violations"].as_array().unwrap();
        assert_eq!(items.len(), 1, "{page}");
        if collected.len() == large_idx {
            let cursor = page["next"].as_str().expect("1024-pad finding must emit a continuation cursor");
            assert!(cursor.len() <= MAX_CURSOR_LEN, "cursor len {} exceeds {MAX_CURSOR_LEN}", cursor.len());
            assert!(cursor.len() <= 154, "compact jumper cursor unexpectedly large: {} bytes", cursor.len());
            assert!(Cursor::parse(cursor).is_some(), "emitted jumper cursor must parse");
            saw_large_cursor = true;
        }
        collected.push(items[0].clone());
        match page["next"].as_str() {
            Some(cursor) => {
                assert!(cursor.len() <= MAX_CURSOR_LEN);
                assert!(Cursor::parse(cursor).is_some());
                after = Some(cursor.to_owned());
            }
            None => break,
        }
    }
    assert!(saw_large_cursor);
    assert_eq!(collected, *full_violations);

    // Offset pagination remains available for early pages.
    let by_offset = s.execute(CHECK_DESIGN, &json!({"offset": large_idx + 1, "limit": 1, "fingerprint": fingerprint})).unwrap();
    assert_eq!(by_offset["design_check"]["violations"], json!([full_violations[large_idx + 1]]));
    assert_eq!(by_offset["design_check"]["stale"], json!(false));
}

/// Compact jumper cursors recover the full pad list before streaming jumper findings (preserving
/// tie-breaker order when equal-anchor findings are discovered in reverse canonical order) and
/// fail closed with `stale: true` when the component ordinal shifts, coordinates are tampered,
/// the ordinal is out of range, or no jumpered footprints remain.
#[test]
fn jumper_cursor_resumes_equal_anchor_order_and_marks_stale_on_shift() {
    // Pad 1 at local (0, 0) stays at (10mm, 10mm) on both top and bottom placements.
    let fp_def = footprint_def("jumper-fixture", "jumper-anchor", &[("1", 0, 0), ("2", 5_000_000, 0)], &[("j1", &["1", "2"])]);
    let build = |clean_prefix_count: usize| -> Session {
        let clean: Vec<[&str; 2]> = (0..clean_prefix_count).map(|_| ["GND_A", "GND_A"]).collect();
        let mut s = fixture(&fp_def, &clean, true, false);
        for index in 0..clean_prefix_count {
            let fp_id = view(&s).footprints().nth(index).unwrap().id;
            let x_nm = 50_000_000 + i64::try_from(index).unwrap() * 20_000_000;
            s.apply(
                SET_FOOTPRINT_TRANSFORM,
                &json!({"footprint": fp_id, "x_nm": x_nm, "y_nm": 50_000_000, "rotation": 0, "side": "front", "expected_revision": s.revision()}),
            )
            .unwrap();
        }
        let mut project = s.project().unwrap().clone();
        let board = Arc::make_mut(&mut project.board);
        let template = board.footprints()[0].clone();
        for (id, bottom, reference) in [(20_u64, false, "J20"), (100_u64, true, "J100")] {
            let mut standalone = template.clone();
            standalone.id = id;
            standalone.component = 0;
            standalone.board_reference = Some(reference.into());
            standalone.mapping = Some(BTreeMap::new());
            standalone.unconnected_pads = vec!["1".into(), "2".into()];
            standalone.x_nm = 10_000_000;
            standalone.y_nm = 10_000_000;
            standalone.bottom = bottom;
            board.append(standalone).unwrap();
        }
        let rows = vec![
            Row::Net { id: 1, name: "LOCAL_A".into() },
            Row::Net { id: 2, name: "LOCAL_B".into() },
            Row::Pad { footprint: 20, pad: "1".into(), net: 1 },
            Row::Pad { footprint: 20, pad: "2".into(), net: 2 },
            Row::Pad { footprint: 100, pad: "1".into(), net: 1 },
            Row::Pad { footprint: 100, pad: "2".into(), net: 2 },
        ];
        board.local_nets = Arc::new(LocalNets::from_rows(rows, board).unwrap());
        s.open_snapshot(Arc::new(project));
        s
    };

    let mut base = build(1);
    let full = base.execute(CHECK_DESIGN, &json!({"kinds":[]})).unwrap()["design_check"].clone();
    let violations = full["violations"].as_array().unwrap();
    let first_jumper_idx = violations.iter().position(|v| v["kind"] == "jumper_nets").unwrap();
    let pair = &violations[first_jumper_idx..];
    assert_eq!(pair.len(), 2, "{full}");
    // Equal anchor `(10mm, 10mm)`: footprint-100 (discovered second) sorts before footprint-20.
    assert_eq!(pair[0]["at"], pair[1]["at"]);
    assert_eq!(pair[0]["items"], json!(["footprint-100:1", "footprint-100:2"]));
    assert_eq!(pair[1]["items"], json!(["footprint-20:1", "footprint-20:2"]));

    let first = base.execute(CHECK_DESIGN, &json!({"offset": first_jumper_idx, "limit": 1})).unwrap()["design_check"].clone();
    assert_eq!(first["violations"], json!([pair[0]]));
    let cursor = first["next"].as_str().expect("equal-anchor page must return next cursor").to_owned();
    let next_params = json!({"after": cursor, "limit": 1, "fingerprint": full["fingerprint"]});

    let second = base.execute(CHECK_DESIGN, &next_params).unwrap()["design_check"].clone();
    assert_eq!(second["violations"], json!([pair[1]]));
    assert_eq!(second["offset"], json!(first_jumper_idx + 1));
    assert_eq!(second["stale"], json!(false));
    assert!(second["next"].is_null());

    let mut job = base.design_check_job(&next_params).unwrap();
    assert!((0..1_000).any(|_| job.step(1)));
    assert_eq!(json!(job.take_report().unwrap()), second);

    // Shifting a non-conflicting jumpered footprint ahead changes the ordinal without changing
    // the fingerprint; recovery must fail closed with `stale: true` even without `fingerprint`.
    let mut shifted = build(2);
    let shifted_report = shifted.execute(CHECK_DESIGN, &json!({"after": cursor, "limit": 1})).unwrap()["design_check"].clone();
    assert_eq!(shifted_report["fingerprint"], full["fingerprint"]);
    assert_eq!(shifted_report["stale"], json!(true));

    // Tampered coordinates or out-of-range ordinal fail closed without panicking.
    let parsed = Cursor::parse(&cursor).unwrap();
    let mut bad_coord = parsed.clone();
    bad_coord.0.1 = bad_coord.0.1.wrapping_add(1);
    let bad_coord_report = base.execute(CHECK_DESIGN, &json!({"after": bad_coord, "limit": 1})).unwrap()["design_check"].clone();
    assert_eq!(bad_coord_report["stale"], json!(true));

    let mut huge_ord = parsed;
    huge_ord.0.4 = usize::MAX;
    let huge_ord_report = base.execute(CHECK_DESIGN, &json!({"after": huge_ord, "limit": 1})).unwrap()["design_check"].clone();
    assert_eq!(huge_ord_report["stale"], json!(true));

    // Removing all jumpered footprints also marks the compact jumper cursor stale.
    let mut plain = fixture(&two_pad_footprint("plain-only", 5_000_000, false), &[["GND_A", "GND_B"]], true, false);
    let plain_report = plain.execute(CHECK_DESIGN, &json!({"after": cursor, "limit": 1})).unwrap()["design_check"].clone();
    assert_eq!(plain_report["stale"], json!(true));

    // Filtered jumper paging emits the compact jumper cursor, continues across equal-anchor rows
    // in both sync and resumable checks, and fails closed on ordinal shift while preserving
    // overall board totals and failing status.
    let filter_params = json!({"kinds": ["jumper_nets"], "nets": ["LOCAL_A"], "limit": 1});
    let filtered_first = base.execute(CHECK_DESIGN, &filter_params).unwrap()["design_check"].clone();
    assert_eq!(filtered_first["violations"], json!([pair[0]]));
    assert_eq!(filtered_first["total"], json!(2));
    assert_eq!(filtered_first["overall"], full["overall"]);
    assert_eq!(filtered_first["overall"]["passed"], json!(false));
    let filtered_cursor = filtered_first["next"].as_str().expect("filtered jumper page must return next cursor").to_owned();
    let parsed_filtered = Cursor::parse(&filtered_cursor).unwrap();
    assert!(!parsed_filtered.compact(), "jumper_nets must use specialized compact tag, not oversized @finding replay");
    assert_eq!(parsed_filtered.0.3.len(), 1);

    let filtered_next_params = json!({
        "kinds": ["jumper_nets"],
        "nets": ["LOCAL_A"],
        "after": filtered_cursor,
        "limit": 1,
        "fingerprint": filtered_first["fingerprint"]
    });
    let filtered_second = base.execute(CHECK_DESIGN, &filtered_next_params).unwrap()["design_check"].clone();
    assert_eq!(filtered_second["violations"], json!([pair[1]]));
    assert_eq!(filtered_second["offset"], json!(1));
    assert_eq!(filtered_second["total"], json!(2));
    assert_eq!(filtered_second["overall"], full["overall"]);
    assert_eq!(filtered_second["stale"], json!(false));
    assert!(filtered_second["next"].is_null());

    let mut filtered_job = base.design_check_job(&filtered_next_params).unwrap();
    assert!((0..1_000).any(|_| filtered_job.step(1)));
    assert_eq!(json!(filtered_job.take_report().unwrap()), filtered_second);

    let shifted_params = json!({"kinds": ["jumper_nets"], "nets": ["LOCAL_A"], "after": filtered_cursor, "limit": 1});
    let shifted_filtered = shifted.execute(CHECK_DESIGN, &shifted_params).unwrap()["design_check"].clone();
    assert_eq!(shifted_filtered["fingerprint"], filtered_first["fingerprint"]);
    assert_eq!(shifted_filtered["stale"], json!(true));
    assert_eq!(shifted_filtered["overall"], full["overall"]);
    assert_eq!(shifted_filtered["overall"]["passed"], json!(false));

    let empty_params = json!({"kinds": ["jumper_nets"], "nets": ["NO_SUCH_NET"], "limit": 1});
    let empty_filtered = base.execute(CHECK_DESIGN, &empty_params).unwrap()["design_check"].clone();
    assert_eq!(empty_filtered["violations"], json!([]));
    assert_eq!(empty_filtered["total"], json!(0));
    assert_eq!(empty_filtered["overall"], full["overall"]);
    assert_eq!(empty_filtered["overall"]["passed"], json!(false));
}
