use super::*;
use crate::{
    Session,
    board::{
        clipboard::{BoardFragment, BoardPasteOptions, BoardSelection},
        drc::{Kind, Rules},
        track::tests::{copper_layers, routed_fixture, view},
    },
    persistence::{decode_documents, encode_documents},
    schematic::Point,
};
use std::sync::Arc;

/// Production commands keep fixture histories and targets identical to ordinary clients.
fn run(s: &mut Session, command: &str, mut params: Value) -> Result<u64, CommandError> {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params)
}
/// Pick two distinct meaningful nets from the shared identity inspection, never display text.
fn targets(s: &Session) -> Vec<Value> {
    s.project().unwrap().inspect_net_registry().unwrap()["nets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| json!({"kind":"derived","anchor":row["anchor"]}))
        .collect()
}
/// Place a via well outside the fixture's pad envelope, returning its fresh identity.
fn via(s: &mut Session, target: Option<&Value>, x: i64) -> Uuid {
    let before: BTreeSet<_> = view(s).vias().iter().map(|v| v.id).collect();
    let mut params = json!({"at":{"x_nm":x,"y_nm":-30_000_000}});
    if let Some(target) = target {
        params["target"] = target.clone();
    }
    run(s, crate::ADD_VIA, params).unwrap();
    view(s).vias().iter().find(|v| !before.contains(&v.id)).unwrap().id
}

/// Authored identity survives disconnection, relocation, native codecs and exact Undo/Redo.
#[test]
fn explicit_via_isolated_intent_persistence_and_history() {
    let mut s = routed_fixture();
    let target = targets(&s).remove(0);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let id = via(&mut s, Some(&target), -30_000_000);
    let assigned = view(&s).vias()[0].net_assignment.unwrap();
    let inspect = view(&s).inspect_vias();
    assert_eq!(inspect[0]["assignment_mode"], "explicit");
    assert_eq!(inspect[0]["net_state"], "active");
    assert_eq!(inspect[0]["connected_to_pad"], false);
    assert!(inspect[0]["net"].is_string());
    assert!(view(&s).copper_nets().unwrap().contains_key(&id));
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    assert_eq!(reopened.board.vias[0].net_assignment, Some(assigned));
    assert!(saved.values().any(|b| String::from_utf8_lossy(b).contains(crate::persistence::CURRENT_BOARD_FORMAT)));
    run(&mut s, crate::MOVE_TRACKS, json!({"vias":[id],"dx_nm":3_000_000,"dy_nm":0})).unwrap();
    assert_eq!(view(&s).vias()[0].net_assignment, Some(assigned));
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
}

/// Default inspection from prepared contacts preserves physical pad contact and explicit
/// isolated intent, and cannot publish if preparation did not capture the requested inspection.
#[test]
fn prepared_array_inspection_matches_ordinary_via_intent_projection() {
    for explicit in [false, true] {
        let mut s = routed_fixture();
        let explicit_id = if explicit {
            let target = targets(&s).remove(0);
            Some(via(&mut s, Some(&target), -30_000_000))
        } else {
            None
        };
        let board = view(&s);
        let center = board.footprints().flat_map(|f| f.pads).find(|pad| pad.net.is_some()).unwrap().center;
        let params = json!({"board":board.target.board,"origin":center,"step":{"x_nm":0,"y_nm":10_000_000},"count":2,
            "via_diameter_nm":300_000,"via_drill_nm":150_000,"expected_revision":s.revision()});
        let prepare = |s: &Session, inspect: bool| {
            let job = s.prepare_copper_edit(crate::ADD_VIA_ARRAY, &params).unwrap();
            let mut job = if inspect { job.with_via_inspection() } else { job };
            while !job.step(32) {}
            job.take_result().unwrap().unwrap()
        };
        let before = s.snapshot().unwrap();
        let plain = prepare(&s, false);
        let err = s.commit_copper_edit_with_via_inspection(plain).unwrap_err();
        assert_eq!(err.code(), crate::error_codes::ErrorCode::Unavailable);
        assert!(err.to_string().contains("via inspection was not prepared"));
        assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &before));
        let prepared = prepare(&s, true);
        let result = s.commit_copper_edit_with_via_inspection(prepared).unwrap();
        assert_eq!(result, s.inspect());
        let vias = result["project"]["boards"][0]["vias"].as_array().unwrap();
        assert!(vias.iter().any(|via| via["assignment_mode"] == "automatic" && via["connected_to_pad"] == true && via["net"].is_string()));
        if let Some(id) = explicit_id {
            let via = vias.iter().find(|via| via["id"] == json!(id)).unwrap();
            assert_eq!(via["net_state"], "active");
            assert_eq!(via["connected_to_pad"], false);
            assert!(via["net"].is_string());
        }
    }
}

/// Effectful copper edits that add no copper (such as deletions) still capture prepared
/// inspection on the bounded worker path, while no-op edits leave inspection unset and fail
/// before publication.
#[test]
fn prepared_deletion_and_noop_inspection_follow_effectful_contract() {
    for explicit in [false, true] {
        let mut s = routed_fixture();
        let target = explicit.then(|| targets(&s).remove(0));
        let first = via(&mut s, None, -30_000_000);
        let second = via(&mut s, target.as_ref(), -26_000_000);
        let prepare = |s: &Session, command: &str, params: &Value| {
            let mut job = s.prepare_copper_edit(command, params).unwrap().with_via_inspection();
            while !job.step(1) {}
            job.take_result().unwrap().unwrap()
        };

        let delete_one = json!({"board":view(&s).target.board,"vias":[first],"expected_revision":s.revision()});
        let prepared = prepare(&s, crate::DELETE_TRACKS, &delete_one);
        assert!(prepared.is_effectful());
        let result = s.commit_copper_edit_with_via_inspection(prepared).unwrap();
        assert_eq!(result, s.inspect());
        let vias = result["project"]["boards"][0]["vias"].as_array().unwrap();
        assert_eq!(vias.len(), 1);
        assert_eq!(vias[0]["id"], json!(second));
        assert_eq!(vias[0]["assignment_mode"], if explicit { "explicit" } else { "automatic" });

        let before = s.snapshot().unwrap();
        let revision = s.revision();
        let noop = json!({"board":view(&s).target.board,"vias":[second],"dx_nm":0,"dy_nm":0,"expected_revision":revision});
        let prepared = prepare(&s, crate::MOVE_TRACKS, &noop);
        assert!(!prepared.is_effectful());
        let err = s.commit_copper_edit_with_via_inspection(prepared).unwrap_err();
        assert_eq!(err.code(), crate::error_codes::ErrorCode::Unavailable);
        assert!(err.to_string().contains("via inspection was not prepared"));
        assert_eq!(s.revision(), revision);
        assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &before));

        let remaining_tracks: Vec<_> = view(&s).tracks().iter().map(|track| track.id).collect();
        let remaining_vias: Vec<_> = view(&s).vias().iter().map(|via| via.id).collect();
        let mut delete_all = json!({"board":view(&s).target.board,"expected_revision":s.revision()});
        if !remaining_tracks.is_empty() {
            delete_all["tracks"] = json!(remaining_tracks);
        }
        if !remaining_vias.is_empty() {
            delete_all["vias"] = json!(remaining_vias);
        }
        let prepared = prepare(&s, crate::DELETE_TRACKS, &delete_all);
        assert!(prepared.is_effectful());
        let result = s.commit_copper_edit_with_via_inspection(prepared).unwrap();
        assert_eq!(result, s.inspect());
        assert!(result["project"]["boards"][0]["tracks"].as_array().unwrap().is_empty());
        assert!(result["project"]["boards"][0]["vias"].as_array().unwrap().is_empty());
    }
}

/// Automatic mode stays unassigned in free space and clearing intent is one revision-checked edit.
#[test]
fn automatic_clear_noop_and_rejected_requests_are_atomic() {
    let mut s = routed_fixture();
    let target = targets(&s).remove(0);
    let id = via(&mut s, None, -30_000_000);
    assert_eq!(view(&s).inspect_vias()[0]["net"], Value::Null);
    run(&mut s, SET_VIA_NET, json!({"vias":[id],"target":target})).unwrap();
    let address = view(&s).vias()[0].net_assignment.unwrap();
    let persistent = json!({"kind":"persistent","project":address.project,"scope":address.scope,"net":address.net});
    let snapshot = s.snapshot().unwrap();
    let revision = s.revision();
    run(&mut s, SET_VIA_NET, json!({"vias":[id],"target":persistent})).unwrap();
    assert_eq!(s.revision(), revision);
    for params in [
        json!({"vias":[id]}),
        json!({"vias":[id,id],"automatic":true}),
        json!({"vias":[id],"automatic":false}),
        json!({"vias":[id],"target":persistent,"automatic":true}),
        json!({"vias":[id],"target":{"kind":"persistent","project":Uuid::from_u128(22),"scope":address.scope,"net":address.net}}),
    ] {
        assert!(run(&mut s, SET_VIA_NET, params).is_err());
        assert_eq!(s.revision(), revision);
        assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    }
    assert!(s.apply(SET_VIA_NET, &json!({"vias":[id],"automatic":true,"expected_revision":revision-1})).is_err());
    run(&mut s, SET_VIA_NET, json!({"vias":[id],"automatic":true})).unwrap();
    assert!(view(&s).vias()[0].net_assignment.is_none());
    assert!(!view(&s).copper_nets().unwrap().contains_key(&id));
}

/// Two differently assigned via-only islands must refuse joins even without any pad in either.
#[test]
fn via_only_shorts_and_reassignment_are_refused_without_publication() {
    let mut s = routed_fixture();
    let targets = targets(&s);
    assert!(targets.len() >= 2);
    let a = via(&mut s, Some(&targets[0]), -30_000_000);
    let b = via(&mut s, Some(&targets[1]), -28_000_000);
    let snapshot = s.snapshot().unwrap();
    let revision = s.revision();
    for (command, params) in [
        (crate::MOVE_TRACKS, json!({"vias":[b],"dx_nm":-1_600_000,"dy_nm":0})),
        (
            crate::ADD_TRACKS,
            json!({"layer":copper_layers(&s)[0],"points":[{"x_nm":-30_000_000,"y_nm":-30_000_000},{"x_nm":-28_000_000,"y_nm":-30_000_000}]}),
        ),
    ] {
        assert!(run(&mut s, command, params).is_err());
        assert_eq!(s.revision(), revision);
        assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    }
    // Existing conflicting geometry can be reopened and diagnosed, without choosing either net.
    let mut invalid = snapshot.as_ref().clone();
    Arc::make_mut(&mut invalid.board).vias.iter_mut().find(|v| v.id == b).unwrap().at.x_nm = -29_600_000;
    s.open_snapshot(Arc::new(invalid));
    assert!(!view(&s).copper_nets().unwrap().contains_key(&a));
    let report = view(&s).check_design(Rules::default());
    let short = report.violations.iter().find(|v| v.kind == Kind::Short).unwrap();
    assert!(short.items.contains(&a.to_string()) && short.items.contains(&b.to_string()));
    assert_eq!(short.nets.len(), 2);
    assert!(short.nets.iter().all(|n| n.terminals.is_empty()));
    assert!(run(&mut s, SET_VIA_NET, json!({"vias":[a],"target":targets[0]})).is_ok()); // unchanged intent is a no-op
}

/// Pad and routed-track contacts inherit automatically; explicit incompatible assignment fails.
#[test]
fn automatic_pad_and_track_inheritance_and_explicit_conflict() {
    let mut s = routed_fixture();
    let pad = view(&s).footprints().flat_map(|f| f.pads).find(|p| p.net.is_some()).unwrap();
    run(&mut s, crate::ADD_VIA, json!({"at":pad.center})).unwrap();
    let id = view(&s).vias()[0].id;
    assert_eq!(view(&s).copper_nets().unwrap().get(&id), pad.net.as_ref());
    let current = view(&s).net_class_target_for_copper(&id.to_string()).unwrap().unwrap();
    let target = targets(&s)
        .into_iter()
        .find(|t| {
            let (p, a) = s.project().unwrap().with_via_target(t).unwrap();
            let _ = p;
            let (_, addressed) = s.project().unwrap().with_via_target(&json!(current)).unwrap();
            a.net != addressed.net
        })
        .unwrap();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(run(&mut s, SET_VIA_NET, json!({"vias":[id],"target":target})).is_err());
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// The new vocabulary cannot be smuggled into legacy headers or represented by explicit null.
#[test]
fn native_assignment_version_and_null_guards_preserve_legacy_bytes() {
    let mut s = routed_fixture();
    let id = via(&mut s, None, -30_000_000);
    let legacy = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&legacy).unwrap()).unwrap(), legacy);
    let target = targets(&s).remove(0);
    run(&mut s, SET_VIA_NET, json!({"vias":[id],"target":target})).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let key = saved.iter().find(|(_, b)| String::from_utf8_lossy(b).contains(crate::persistence::CURRENT_BOARD_FORMAT)).unwrap().0.clone();
    for format in ["pcbcraft-board/13", "pcbcraft-board/19", "pcbcraft-board/21", "pcbcraft-board/22", "pcbcraft-board/23", "pcbcraft-board/25"] {
        let mut bad = saved.clone();
        bad.insert(
            key.clone(),
            String::from_utf8(saved[&key].clone()).unwrap().replace(crate::persistence::CURRENT_BOARD_FORMAT, format).into_bytes(),
        );
        assert!(decode_documents(&bad).is_err());
    }
    let mut value: Value = serde_json::from_slice(&saved[&key]).unwrap();
    value["vias"][0]["net_assignment"] = Value::Null;
    let mut bad = saved.clone();
    bad.insert(key, serde_json::to_vec(&value).unwrap());
    assert!(decode_documents(&bad).is_err());
}

/// Assigned vias and stack fields keep the current header when either feature is cleared.
#[test]
fn native_assignment_accepts_optional_extended_stack_in_format_24() {
    let mut s = routed_fixture();
    let target = targets(&s).remove(0);
    let id = via(&mut s, Some(&target), -30_000_000);
    let original_setup = serde_json::to_value(view(&s).setup().unwrap()).unwrap();
    let original = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut stack = original_setup.clone();
    stack["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    run(&mut s, crate::SET_BOARD_SETUP, json!({"setup":stack})).unwrap();
    let combined = encode_documents(s.snapshot().unwrap()).unwrap();
    let key = combined.iter().find(|(_, b)| String::from_utf8_lossy(b).contains(crate::persistence::CURRENT_BOARD_FORMAT)).unwrap().0.clone();
    let reopened = decode_documents(&combined).unwrap();
    assert_eq!(reopened.board_setup().unwrap().stackup().finished_thickness_nm, Some(1_600_000));
    assert_eq!(reopened.board.vias[0].net_assignment, view(&s).vias()[0].net_assignment);
    assert_eq!(encode_documents(reopened).unwrap(), combined);
    for format in ["pcbcraft-board/21", "pcbcraft-board/22", "pcbcraft-board/23"] {
        let mut bad = combined.clone();
        bad.insert(
            key.clone(),
            String::from_utf8(combined[&key].clone()).unwrap().replace(crate::persistence::CURRENT_BOARD_FORMAT, format).into_bytes(),
        );
        assert!(decode_documents(&bad).is_err(), "{format} must not accept both vocabularies");
    }
    run(&mut s, SET_VIA_NET, json!({"vias":[id],"automatic":true})).unwrap();
    let stacked = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(String::from_utf8_lossy(&stacked[&key]).contains(crate::persistence::CURRENT_BOARD_FORMAT));
    assert_eq!(encode_documents(decode_documents(&stacked).unwrap()).unwrap(), stacked);
    let mut missing_assignment = stacked.clone();
    missing_assignment.insert(
        key.clone(),
        String::from_utf8(stacked[&key].clone()).unwrap().replace(crate::persistence::CURRENT_BOARD_FORMAT, "pcbcraft-board/24").into_bytes(),
    );
    assert!(decode_documents(&missing_assignment).is_err());
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), combined);
    run(&mut s, crate::SET_BOARD_SETUP, json!({"setup":original_setup})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), original);
    assert_eq!(encode_documents(decode_documents(&original).unwrap()).unwrap(), original);
}

/// Via intent coexists with pinned assembly adoptions, with or without extended stack fields;
/// clearing intent restores the published profile/stack envelope without losing its content.
#[test]
fn native_assignment_retains_profiles_and_optional_stack_in_format_24() {
    use crate::board::assembly_profile::{ADOPT_ASSEMBLY_PROFILE, PREVIEW_ASSEMBLY_PROFILE, SET_ASSEMBLY_PROFILE};
    for extended_stack in [false, true] {
        let mut s = routed_fixture();
        let target = targets(&s).remove(0);
        let id = via(&mut s, None, -30_000_000);
        if extended_stack {
            let mut setup = serde_json::to_value(view(&s).setup().unwrap()).unwrap();
            setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
            run(&mut s, crate::SET_BOARD_SETUP, json!({"setup":setup})).unwrap();
        }
        run(&mut s, SET_ASSEMBLY_PROFILE, json!({"content":{"name":"Via compatibility","revision":1,"provenance":{"kind":"authored"}}})).unwrap();
        let profile = s.project().unwrap().assembly_profiles().heads[0].profile;
        let mut adoption = json!({"board":view(&s).target.board,"profile":profile,"revision":1,"expected_revision":s.revision()});
        adoption["acceptance"] = s.execute(PREVIEW_ASSEMBLY_PROFILE, &adoption).unwrap()["acceptance"].clone();
        run(&mut s, ADOPT_ASSEMBLY_PROFILE, adoption).unwrap();
        let legacy = encode_documents(s.snapshot().unwrap()).unwrap();
        let format = if extended_stack { "pcbcraft-board/23" } else { "pcbcraft-board/22" };
        let key = crate::persistence::test_board_path(&legacy);
        assert_eq!(encode_documents(decode_documents(&legacy).unwrap()).unwrap(), legacy);
        run(&mut s, SET_VIA_NET, json!({"vias":[id],"target":target})).unwrap();
        let assigned = encode_documents(s.snapshot().unwrap()).unwrap();
        assert!(String::from_utf8_lossy(&assigned[&key]).contains(crate::persistence::CURRENT_BOARD_FORMAT));
        let reopened = decode_documents(&assigned).unwrap();
        assert_eq!(reopened.board.assembly_profiles, s.project().unwrap().board.assembly_profiles);
        assert_eq!(reopened.assembly_profiles(), s.project().unwrap().assembly_profiles());
        assert_eq!(encode_documents(reopened).unwrap(), assigned);
        let mut old_header = assigned.clone();
        old_header.insert(
            key.clone(),
            String::from_utf8(assigned[&key].clone()).unwrap().replace(crate::persistence::CURRENT_BOARD_FORMAT, format).into_bytes(),
        );
        assert!(decode_documents(&old_header).is_err());
        run(&mut s, SET_VIA_NET, json!({"vias":[id],"automatic":true})).unwrap();
        let cleared = encode_documents(s.snapshot().unwrap()).unwrap();
        assert_eq!(cleared[&key], legacy[&key]);
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), assigned);
    }
}

/// Same-board clipboard copies retain intent; foreign destinations cannot silently reuse IDs.
#[test]
fn clipboard_same_board_preserves_assignment_and_foreign_paste_is_atomic() {
    let mut s = routed_fixture();
    let target = targets(&s).remove(0);
    let id = via(&mut s, Some(&target), -30_000_000);
    let fragment = BoardFragment::capture(s.project().unwrap(), &BoardSelection { vias: BTreeSet::from([id]), ..Default::default() }, false).unwrap();
    let text = fragment.to_text().unwrap();
    assert!(text.contains("pcbcraft-clipboard/4"));
    let fragment = BoardFragment::from_text(&text).unwrap();
    let options = BoardPasteOptions::default();
    let (candidate, selected) = fragment.placed(s.project().unwrap(), Point { x_nm: -20_000_000, y_nm: -30_000_000 }, 10_000, &options).unwrap();
    let copy = candidate.board.vias.iter().find(|v| selected.vias.contains(&v.id)).unwrap();
    assert_eq!(copy.net_assignment, view(&s).vias()[0].net_assignment);
    let foreign = routed_fixture();
    assert!(fragment.placed(foreign.project().unwrap(), Point { x_nm: -20_000_000, y_nm: -30_000_000 }, 10_000, &options).is_err());
}

/// Renames retain identity, while retirement and missing/foreign references stay readable and diagnosed.
#[test]
fn rename_retirement_and_unresolved_native_targets_never_retarget() {
    let mut s = routed_fixture();
    run(&mut s, crate::net_labels::ADD, json!({"name":"GND","style":"global","x_nm":-50_000_000,"y_nm":0})).unwrap();
    let label = s.project().unwrap().net_labels().iter().find(|l| l.name == "GND").unwrap().id;
    let target = s.project().unwrap().inspect_net_registry().unwrap()["nets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "GND")
        .map(|r| json!({"kind":"derived","anchor":r["anchor"]}))
        .unwrap();
    let id = via(&mut s, Some(&target), -30_000_000);
    let address = view(&s).vias()[0].net_assignment.unwrap();
    run(&mut s, crate::net_labels::SET, json!({"id":format!("net-label-{label}"),"name":"GROUND","style":"global","x_nm":-50_000_000,"y_nm":0}))
        .unwrap();
    assert_eq!(view(&s).vias()[0].net_assignment, Some(address));
    assert_eq!(view(&s).copper_nets().unwrap()[&id], "GROUND");
    run(&mut s, crate::net_labels::DELETE, json!({"id":format!("net-label-{label}")})).unwrap();
    assert_eq!(view(&s).inspect_vias()[0]["net_state"], "retired");
    assert!(!view(&s).copper_nets().unwrap().contains_key(&id));
    let report = view(&s).check_design(Rules::default());
    assert!(report.violations.iter().any(|v| v.kind == Kind::ViaNetUnresolved && v.items.contains(&id.to_string())));
    let mut job = s.design_check_job(&json!({})).unwrap();
    while !job.step(3) {}
    assert_eq!(job.take_report().unwrap(), report);
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    for (address, status) in [
        (crate::nets::NetAddress { net: Uuid::from_u128(9876), ..address }, "missing"),
        (crate::nets::NetAddress { project: Uuid::from_u128(9876), ..address }, "foreign"),
    ] {
        let mut project = s.snapshot().unwrap().as_ref().clone();
        Arc::make_mut(&mut project.board).vias[0].net_assignment = Some(address);
        let docs = encode_documents(Arc::new(project)).unwrap();
        let p = decode_documents(&docs).unwrap();
        assert_eq!(p.via_net_state(p.board.vias[0].net_assignment.unwrap()), status);
        assert_eq!(encode_documents(p).unwrap(), docs);
    }
}

/// An assigned island receives class defaults and hard limits without requiring a pad contact.
#[test]
fn isolated_assignment_applies_class_defaults_targets_and_probe_rules() {
    let mut s = routed_fixture();
    let target = targets(&s).remove(0);
    run(&mut s, crate::net_classes::CREATE, json!({"name":"Power via","rules":{"min_via_diameter_nm":800_000,"preferred_via_diameter_nm":1_000_000,"preferred_via_drill_nm":400_000,"clearance_nm":650_000}})).unwrap();
    let class = s.project().unwrap().net_classes().definitions.last().unwrap().id;
    run(&mut s, crate::nets::SET_CLASSES, json!({"target":target,"classes":[class]})).unwrap();
    let id = via(&mut s, Some(&target), -30_000_000);
    let v = &view(&s).vias()[0];
    assert_eq!((v.diameter_nm, v.drill_nm), (1_000_000, 400_000));
    let policy = view(&s).route_rules_at(v.at, None).unwrap().unwrap();
    assert_eq!(policy.nets[0], v.net_assignment.unwrap());
    assert_eq!(policy.clearance_nm().unwrap(), 650_000);
    let query = s.clearance_query(view(&s).target, 200_000).unwrap();
    assert!(query.authority().class_rules().unwrap().rules_for(&id.to_string()).is_some());
    let before = s.snapshot().unwrap();
    assert!(run(&mut s, crate::SET_VIA_SIZE, json!({"vias":[id],"via_diameter_nm":600_000,"via_drill_nm":300_000})).is_err());
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert!(view(&s).check_design(Rules::default()).violations.iter().any(|v| v.kind == Kind::Unconnected && v.items.contains(&id.to_string())));
}

/// An assigned via island without a pad reports the via's intended membership in `nets` and
/// names it in the message, using the same index and name as the board's intent memberships.
#[test]
fn isolated_assigned_via_finding_names_its_net() {
    let mut s = routed_fixture();
    let target = targets(&s).remove(0);
    let id = via(&mut s, Some(&target), -30_000_000);
    let project = s.project().unwrap();
    let intent = project.board_intent_memberships();
    let member = intent.ids[&view(&s).vias()[0].net_assignment.unwrap().net];
    let name = intent.names[&member].clone();
    let report = view(&s).check_design(Rules::default());
    let finding = report.violations.iter().find(|v| v.kind == Kind::Unconnected && v.items.contains(&id.to_string())).unwrap();
    assert_eq!(finding.message, format!("Assigned via island on net {name} has no physical pad connection."));
    assert_eq!(finding.nets.len(), 1, "{finding:#?}");
    assert_eq!((finding.nets[0].net, finding.nets[0].name.as_str()), (member, name.as_str()));
    assert!(finding.nets[0].terminals.is_empty());
}

/// Preparation can be dropped or finished after a peer revision/reopen without granting publication.
#[test]
fn prepared_assignment_cancellation_revision_and_replacement_keep_history() {
    let mut s = routed_fixture();
    let target = targets(&s).remove(0);
    let id = via(&mut s, None, -30_000_000);
    let snapshot = s.snapshot().unwrap();
    let params = json!({"vias":[id],"target":target,"expected_revision":s.revision()});
    let mut canceled = s.prepare_copper_edit(SET_VIA_NET, &params).unwrap();
    assert!(!canceled.step(1));
    drop(canceled);
    assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    for reopen in [false, true] {
        let params = json!({"vias":[id],"target":target,"expected_revision":s.revision()});
        let mut job = s.prepare_copper_edit(SET_VIA_NET, &params).unwrap();
        while !job.step(1) {}
        let prepared = job.take_result().unwrap().unwrap();
        if reopen {
            s.open_snapshot(snapshot.clone());
        } else {
            s.apply("project.rename", &json!({"name":"Peer edit"})).unwrap();
        }
        let current = s.snapshot().unwrap();
        assert!(s.commit_copper_edit(prepared).is_err());
        assert!(Arc::ptr_eq(&current, &s.snapshot().unwrap()));
        assert!(view(&s).vias()[0].net_assignment.is_none());
    }
}

/// A pending split cannot alias explicit identity to old accepted copper by a surviving name.
#[test]
fn pending_schematic_split_keeps_accepted_copper_separate_until_review() {
    let mut s = routed_fixture();
    let pad = view(&s).footprints().flat_map(|f| f.pads.into_iter().map(move |p| (f.id.clone(), p))).find(|(_, p)| p.net.is_some()).unwrap();
    let selected = format!("{}:{}", pad.0, pad.1.number);
    let target = json!(view(&s).net_class_target_for_copper(&selected).unwrap().unwrap());
    let id = via(&mut s, Some(&target), -30_000_000);
    let assignment = view(&s).vias()[0].net_assignment;
    let wires: Vec<_> = s.project().unwrap().wires().iter().map(|w| w.id()).collect();
    for wire in wires {
        run(&mut s, crate::DELETE_WIRE, json!({"wire":wire})).unwrap();
    }
    assert_eq!(view(&s).vias()[0].net_assignment, assignment);
    if s.project().unwrap().via_net_state(assignment.unwrap()) == "active" {
        let p = s.project().unwrap();
        let geometry = super::super::clearance::BoardGeometry::new(view(&s));
        let via = geometry.items.iter().find(|i| i.name == id.to_string()).unwrap();
        let pad_item = geometry.items.iter().find(|i| i.name == selected).unwrap();
        assert_ne!(via.intended_nets, pad_item.intended_nets);
        assert!(p.board_intent_memberships().ids[&assignment.unwrap().net] >= p.board.baseline.as_ref().unwrap().nets.len());
    }
}

/// Assignment changes names/intent without changing the physical copper island projection.
#[test]
fn assignment_never_changes_physical_island_groups() {
    let mut s = routed_fixture();
    let mut project = s.snapshot().unwrap().as_ref().clone();
    let board = Arc::make_mut(&mut project.board);
    let first = board.footprints[0].clone();
    board.footprints[1].x_nm = first.x_nm;
    board.footprints[1].y_nm = first.y_nm;
    s.open_snapshot(Arc::new(project));
    let id = via(&mut s, None, -30_000_000);
    let copper = view(&s).copper().unwrap();
    assert_eq!(view(&s).copper_with_nets().unwrap().0, copper);
    let target = targets(&s).remove(0);
    run(&mut s, SET_VIA_NET, json!({"vias":[id],"target":target})).unwrap();
    assert_eq!(view(&s).copper().unwrap(), copper);
    assert_eq!(view(&s).copper_with_nets().unwrap().0, copper);
}

/// Tracks and routing-inserted/standalone automatic vias inherit a via-only island's explicit seed.
#[test]
fn route_and_automatic_vias_inherit_assigned_island_without_pads() {
    let mut s = routed_fixture();
    let target = targets(&s).remove(0);
    let seed = via(&mut s, Some(&target), -30_000_000);
    let net = view(&s).copper_nets().unwrap()[&seed].clone();
    let layers = copper_layers(&s);
    run(&mut s,crate::ADD_TRACKS,json!({"layer":layers[0],"points":[{"x_nm":-30_000_000,"y_nm":-30_000_000},{"x_nm":-32_000_000,"y_nm":-30_000_000},{"x_nm":-34_000_000,"y_nm":-30_000_000}],"layer_changes":[{"at":1,"layer":layers[1]}]})).unwrap();
    run(&mut s, crate::ADD_VIA, json!({"at":{"x_nm":-34_000_000,"y_nm":-30_000_000}})).unwrap();
    let view = view(&s);
    let nets = view.copper_nets().unwrap();
    assert_eq!(view.vias().len(), 3);
    assert!(view.vias().iter().filter(|v| v.id != seed).all(|v| v.net_assignment.is_none()));
    assert!(view.vias().iter().all(|v| nets[&v.id] == net));
    assert!(view.tracks().iter().all(|t| nets[&t.id] == net));
    assert!(view.inspect_vias().iter().all(|v| v["connected_to_pad"] == false));
}

/// Add an authored zone outline for `target` on `layer`, returning the zone's persistent net.
fn zone(s: &mut Session, target: &Value, layer: Uuid, points: &[(i64, i64)]) -> Uuid {
    let points: Vec<_> = points.iter().map(|&(x, y)| json!({"x_nm":x,"y_nm":y})).collect();
    let before: BTreeSet<_> = view(s).zones().iter().map(|zone| zone.id).collect();
    run(s, crate::board::zones::ADD_ZONE, json!({"layer":layer,"target":target,"points":points})).unwrap();
    view(s).zones().iter().find(|zone| !before.contains(&zone.id)).unwrap().net
}

/// The registry's display name for a persistent net, as error messages show it.
fn net_name(s: &Session, net: Uuid) -> String {
    let rows = s.project().unwrap().inspect_net_registry().unwrap();
    rows["nets"].as_array().unwrap().iter().find(|row| row["id"] == json!(net)).unwrap()["name"].as_str().unwrap().to_owned()
}

/// A current target for any net other than `net`, read after earlier promotions.
fn other_target(s: &Session, net: Uuid) -> Value {
    let rows = s.project().unwrap().inspect_net_registry().unwrap();
    let row = rows["nets"].as_array().unwrap().iter().find(|row| row["id"] != json!(net)).unwrap().clone();
    json!({"kind":"derived","anchor":row["anchor"]})
}

/// A square around (x, -30 mm), well below the fixture's pads.
fn square(x: i64, half: i64) -> Vec<(i64, i64)> {
    let y = -30_000_000;
    vec![(x - half, y - half), (x + half, y - half), (x + half, y + half), (x - half, y + half)]
}

/// A via dropped with no explicit net inside one zone, or inside overlapping zones of the same
/// net on different layers, takes that net as a retained assignment. Outside every zone it stays
/// automatic. Undo removes the via and its assignment in one step.
#[test]
fn a_via_dropped_in_a_zone_takes_the_zone_net() {
    let mut s = routed_fixture();
    let layers = copper_layers(&s);
    let target = targets(&s).remove(0);
    let net = zone(&mut s, &target, layers[0], &square(-30_000_000, 5_000_000));
    assert_eq!(zone(&mut s, &target, layers[1], &square(-28_000_000, 5_000_000)), net);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();

    let inside = via(&mut s, None, -29_000_000);
    let placed = view(&s).vias().iter().find(|v| v.id == inside).unwrap().clone();
    assert_eq!(placed.net_assignment.map(|a| a.net), Some(net));
    let row = view(&s).inspect_vias().into_iter().find(|row| row["id"] == json!(inside)).unwrap();
    assert_eq!((row["assignment_mode"].as_str(), row["net_state"].as_str()), (Some("explicit"), Some("active")));
    assert_eq!(row["connected_to_pad"], false, "an unfilled outline is no physical connection");
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);

    let outside = via(&mut s, None, 10_000_000);
    assert_eq!(view(&s).vias().iter().find(|v| v.id == outside).unwrap().net_assignment, None);
}

/// Overlapping zones of different nets never pick one: placement without a net is refused with
/// both readable names and changes nothing, and an explicit choice places the via on that net.
#[test]
fn different_zone_nets_are_refused_until_one_is_chosen() {
    let mut s = routed_fixture();
    let layers = copper_layers(&s);
    let first_target = targets(&s).remove(0);
    let first = zone(&mut s, &first_target, layers[0], &square(-30_000_000, 5_000_000));
    let second_target = other_target(&s, first);
    let second = zone(&mut s, &second_target, layers[1], &square(-30_000_000, 5_000_000));
    assert_ne!(first, second);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();

    let error = run(&mut s, crate::ADD_VIA, json!({"at":{"x_nm":-30_000_000,"y_nm":-30_000_000}})).unwrap_err().to_string();
    for net in [first, second] {
        assert!(error.contains(&format!("{} (net {net})", net_name(&s, net))), "{error}");
    }
    assert_target_hint(&s, &error);
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);

    let chosen = via(&mut s, Some(&second_target), -30_000_000);
    assert_eq!(view(&s).vias().iter().find(|v| v.id == chosen).unwrap().net_assignment.map(|a| a.net), Some(second));
}

/// The nets offered for a blind via are those of zones it reaches, each with the reached layers only.
#[test]
fn a_blind_via_is_offered_only_the_zones_it_reaches() {
    let mut s = routed_fixture();
    let layers = copper_layers(&s);
    let first_target = targets(&s).remove(0);
    let first = zone(&mut s, &first_target, layers[0], &square(-30_000_000, 5_000_000));
    let second_target = other_target(&s, first);
    let second = zone(&mut s, &second_target, layers[1], &square(-30_000_000, 5_000_000));
    let id = via(&mut s, Some(&first_target), -30_000_000);
    let project = s.project().unwrap();
    let mut placed = project.board.vias.iter().find(|via| via.id == id).unwrap().clone();
    let offered = |via: &super::super::track::Via| {
        super::zone_net_choices(project, via, &Default::default(), |_| None)
            .iter()
            .map(|choice| json!(choice)["target"]["net"].clone())
            .collect::<Vec<_>>()
    };
    let mut both = vec![json!(first), json!(second)];
    both.sort_by_key(|net| net.to_string());
    assert_eq!(offered(&placed), both);
    let inner = Uuid::from_u128(9);
    placed.span = super::super::via_span::ViaSpan::between(layers[0], inner, &[layers[0], inner, layers[1]]).unwrap();
    assert_eq!(offered(&placed), [json!(first)]);
}

/// The several-nets refusal carries one typed choice per net with its persistent `target`, its
/// readable name and each containing zone with that zone's copper layer, so a chooser never
/// reads the message. A choice's `target` places the via on that net.
#[test]
fn the_several_nets_refusal_lists_typed_choices() {
    let mut s = routed_fixture();
    let layers = copper_layers(&s);
    let first_target = targets(&s).remove(0);
    let first = zone(&mut s, &first_target, layers[0], &square(-30_000_000, 5_000_000));
    let first_zone = view(&s).zones()[0].id;
    run(&mut s, crate::board::zones::SET_ZONE, json!({"zone":first_zone,"layers":layers})).unwrap();
    let second_target = other_target(&s, first);
    let second = zone(&mut s, &second_target, layers[1], &square(-30_000_000, 5_000_000));
    let names: BTreeMap<_, _> = view(&s).layers().into_iter().map(|layer| (layer.id, layer.name)).collect();
    let project = s.project().unwrap();
    let expected: Vec<_> = BTreeSet::from([first, second])
        .into_iter()
        .map(|net| {
            let zones: Vec<_> = view(&s)
                .zones()
                .iter()
                .filter(|zone| zone.net == net)
                .flat_map(|zone| zone.layers.iter().map(|layer| json!({"zone":zone.id,"layer":layer,"layer_name":names[layer]})))
                .collect();
            json!({
                "target":{"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":net},
                "name":net_name(&s, net),
                "zones":zones,
            })
        })
        .collect();

    let error = run(&mut s, crate::ADD_VIA, json!({"at":{"x_nm":-30_000_000,"y_nm":-30_000_000}})).unwrap_err();
    assert_eq!(error.code(), crate::error_codes::ErrorCode::InvalidParams);
    assert_eq!(error.details(), json!({"reason":"choose_via_net","choices":expected}));
    assert_eq!(expected[0]["zones"].as_array().map(Vec::len), Some(if first < second { 2 } else { 1 }));

    let at = json!({"x_nm":-30_000_000,"y_nm":-30_000_000});
    let revision = s.revision();
    let gone = view(&s).zones()[0].id;
    run(&mut s, crate::board::zones::DELETE_ZONES, json!({"zones":[gone]})).unwrap();
    let stale = s.apply(crate::ADD_VIA, &json!({"at":at,"target":expected[1]["target"],"expected_revision":revision}));
    assert!(matches!(stale, Err(CommandError::StaleRevision { .. })), "{stale:?}");
    s.apply("edit.undo", &Value::Null).unwrap();

    let chosen = run(&mut s, crate::ADD_VIA, json!({"at":at,"target":expected[1]["target"]}));
    assert!(chosen.is_ok(), "{chosen:?}");
    let placed = view(&s).vias()[0].net_assignment.map(|a| a.net);
    assert_eq!(placed, Some(first.max(second)));
}

/// A retired zone net is never offered: zones of a retired and an active net offer only the
/// active one, and a retired net alone offers no choice.
#[test]
fn a_retired_zone_net_is_not_offered() {
    let mut s = routed_fixture();
    let layers = copper_layers(&s);
    run(&mut s, crate::net_labels::ADD, json!({"name":"GND","style":"global","x_nm":-50_000_000,"y_nm":0})).unwrap();
    let label = s.project().unwrap().net_labels().iter().find(|l| l.name == "GND").unwrap().id;
    let rows = s.project().unwrap().inspect_net_registry().unwrap();
    let ground =
        rows["nets"].as_array().unwrap().iter().find(|r| r["name"] == "GND").map(|r| json!({"kind":"derived","anchor":r["anchor"]})).unwrap();
    let retired = zone(&mut s, &ground, layers[0], &square(-30_000_000, 5_000_000));
    run(&mut s, crate::net_labels::DELETE, json!({"id":format!("net-label-{label}")})).unwrap();
    let at = json!({"at":{"x_nm":-30_000_000,"y_nm":-30_000_000}});
    assert_eq!(run(&mut s, crate::ADD_VIA, at.clone()).unwrap_err().details(), json!({}));

    let target = other_target(&s, retired);
    let active = zone(&mut s, &target, layers[1], &square(-30_000_000, 5_000_000));
    let details = run(&mut s, crate::ADD_VIA, at).unwrap_err().details();
    let offered: Vec<_> = details["choices"].as_array().unwrap().iter().map(|choice| choice["target"]["net"].clone()).collect();
    assert_eq!(offered, vec![json!(active)]);
}

/// The refusal names the real `pcb.add_via` parameter, `target`, with its persistent shape filled
/// in for this project and board scope, since `pcb.add_via` has no `net` parameter.
fn assert_target_hint(s: &Session, error: &str) {
    let project = s.project().unwrap();
    let scope = serde_json::to_value(project.net_scope()).unwrap().to_string();
    assert!(error.contains("pass `target` to `pcb.add_via` as {\"kind\":\"persistent\""), "{error}");
    assert!(error.contains(&format!("\"project\":\"{}\"", project.id)), "{error}");
    assert!(error.contains(&format!("\"scope\":{scope}")), "{error}");
}

/// A zone whose net was retired cannot lend it to a via: placement is refused without changes,
/// identifying the retired net by UUID (the registry keeps no name for it) and showing `target`.
#[test]
fn a_retired_zone_net_refusal_names_the_net_and_the_target_parameter() {
    let mut s = routed_fixture();
    let layers = copper_layers(&s);
    run(&mut s, crate::net_labels::ADD, json!({"name":"GND","style":"global","x_nm":-50_000_000,"y_nm":0})).unwrap();
    let label = s.project().unwrap().net_labels().iter().find(|l| l.name == "GND").unwrap().id;
    let target = s.project().unwrap().inspect_net_registry().unwrap()["nets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "GND")
        .map(|r| json!({"kind":"derived","anchor":r["anchor"]}))
        .unwrap();
    let net = zone(&mut s, &target, layers[0], &square(-30_000_000, 5_000_000));
    run(&mut s, crate::net_labels::DELETE, json!({"id":format!("net-label-{label}")})).unwrap();
    assert_eq!(s.project().unwrap().zone_net_state(net), "retired");
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();

    let error = run(&mut s, crate::ADD_VIA, json!({"at":{"x_nm":-30_000_000,"y_nm":-30_000_000}})).unwrap_err().to_string();
    assert!(error.contains(&format!("has a net that is retired: net {net}")), "{error}");
    assert!(!error.contains("unnamed"), "{error}");
    assert_target_hint(&s, &error);
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// Copper the via touches decides first: a via dropped on a pad inside a zone of another net
/// keeps automatic mode and the pad's net instead of taking the zone's.
#[test]
fn a_contacted_pad_net_wins_over_the_zone() {
    let mut s = routed_fixture();
    let layers = copper_layers(&s);
    let pad = view(&s)
        .footprints()
        .flat_map(|f| f.pads.clone())
        .find(|p| p.net.is_some() && p.through_hole)
        .or_else(|| view(&s).footprints().flat_map(|f| f.pads.clone()).find(|p| p.net.is_some()));
    let pad = pad.unwrap();
    let pad_net = pad.net.clone().unwrap();
    let other = targets(&s)
        .into_iter()
        .find(|t| {
            let anchor = &t["anchor"];
            s.project().unwrap().inspect_net_registry().unwrap()["nets"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| &row["anchor"] == anchor && row["name"].as_str() != Some(pad_net.as_str()))
        })
        .unwrap();
    let c = pad.center;
    let half = 3_000_000;
    let points = [(c.x_nm - half, c.y_nm - half), (c.x_nm + half, c.y_nm - half), (c.x_nm + half, c.y_nm + half), (c.x_nm - half, c.y_nm + half)];
    for layer in &layers {
        zone(&mut s, &other, *layer, &points);
    }
    let before: BTreeSet<_> = view(&s).vias().iter().map(|v| v.id).collect();
    run(&mut s, crate::ADD_VIA, json!({"at":c})).unwrap();
    let id = view(&s).vias().iter().find(|v| !before.contains(&v.id)).unwrap().id;
    assert_eq!(view(&s).vias().iter().find(|v| v.id == id).unwrap().net_assignment, None);
    assert_eq!(view(&s).copper_nets().unwrap().get(&id), Some(&pad_net));
}

/// A via that takes a zone's net gets that net's class default size, the same via an explicit
/// target for the net gives, even when the class limits exclude the board default. Explicit
/// sizes that weaken the class limits stay refused.
#[test]
fn a_zone_net_via_takes_the_class_default_size() {
    let mut s = routed_fixture();
    let layers = copper_layers(&s);
    let target = targets(&s).remove(0);
    run(
        &mut s,
        crate::net_classes::CREATE,
        json!({"name":"Power via","rules":{"min_via_diameter_nm":800_000,"preferred_via_diameter_nm":1_000_000,"preferred_via_drill_nm":400_000}}),
    )
    .unwrap();
    let class = s.project().unwrap().net_classes().definitions.last().unwrap().id;
    run(&mut s, crate::nets::SET_CLASSES, json!({"target":target,"classes":[class]})).unwrap();
    let net = zone(&mut s, &target, layers[0], &square(-30_000_000, 5_000_000));
    let revision = s.revision();
    let weak = run(&mut s, crate::ADD_VIA, json!({"at":{"x_nm":-31_000_000,"y_nm":-30_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    assert!(weak.is_err(), "{weak:?}");
    assert_eq!(s.revision(), revision);

    let inherited = via(&mut s, None, -30_000_000);
    let explicit = via(&mut s, Some(&target), -29_000_000);
    let size = |id: Uuid| view(&s).vias().iter().find(|v| v.id == id).map(|v| (v.diameter_nm, v.drill_nm, v.net_assignment.map(|a| a.net))).unwrap();
    assert_eq!(size(inherited), (1_000_000, 400_000, Some(net)));
    assert_eq!(size(inherited), size(explicit));
}

/// Taking a zone net in empty copper adds no whole-board work to placement: no island pass and
/// no extra footprint projection. The via is checked against the copper it could touch.
#[test]
fn a_zone_via_in_empty_copper_adds_no_whole_board_work() {
    use crate::board::{track::WHOLE_BOARD_ISLANDS, view::FOOTPRINT_GEOMETRY_RESOLUTIONS};
    let mut s = routed_fixture();
    let layers = copper_layers(&s);
    let target = targets(&s).remove(0);
    let net = zone(&mut s, &target, layers[0], &square(-30_000_000, 5_000_000));
    let work = || (WHOLE_BOARD_ISLANDS.get(), FOOTPRINT_GEOMETRY_RESOLUTIONS.with(|count| count.get()));
    let passes = |s: &mut Session, x: i64| {
        let before = work();
        let id = via(s, None, x);
        let after = work();
        ((after.0 - before.0, after.1 - before.1), view(s).vias().iter().find(|v| v.id == id).unwrap().net_assignment.map(|a| a.net))
    };
    let (outside, unassigned) = passes(&mut s, 10_000_000);
    let (inside, assigned) = passes(&mut s, -30_000_000);
    assert_eq!((unassigned, assigned), (None, Some(net)));
    assert_eq!(inside, outside, "placing inside the zone added (island passes, footprint projections)");
}

/// The active registry records for the routed fixture's two nets: the first holds a stored anchor
/// on `component`, the second holds none. Identity comes from typed record anchors, not names,
/// display order or the order in which components were allocated.
fn nets_by_component(s: &Session, component: u64) -> (Uuid, Uuid) {
    let project = s.project().unwrap();
    let active: Vec<_> = project.net_registry.records.iter().filter(|record| matches!(record.state, State::Active {})).collect();
    assert_eq!(active.len(), 2, "{active:?}");
    let holds = |record: &&&crate::nets::Record| std::iter::once(&record.primary).chain(&record.fallbacks).any(|anchor| anchor.object == component);
    let with = active.iter().find(holds).unwrap().id;
    let without = active.iter().find(|record| !holds(record)).unwrap().id;
    (with, without)
}

/// A persistent chooser target for `net` in the session's current project and scope.
fn persistent_target(s: &Session, net: Uuid) -> Value {
    let project = s.project().unwrap();
    json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":net})
}

/// Every zone and explicit via sits on the active `net`, and the design check reports no zone
/// or via net left on an unusable identity.
fn assert_board_follows(s: &Session, net: Uuid) {
    assert_eq!(s.project().unwrap().zone_net_state(net), "active");
    assert!(view(s).zones().iter().all(|zone| zone.net == net));
    assert!(view(s).vias().iter().all(|via| via.net_assignment.is_some_and(|address| address.net == net)));
    assert!(view(s).inspect_vias().iter().all(|row| row["net_state"] == "active"));
    let report = view(s).check_design(Rules::default());
    let unresolved: Vec<_> =
        report.violations.iter().filter(|v| matches!(v.kind, Kind::ViaNetUnresolved | Kind::ZoneNetUnavailable)).map(|v| &v.message).collect();
    assert!(unresolved.is_empty(), "{unresolved:?}");
}

/// #842: deleting the symbol that holds a net's primary anchor, while the net continues through
/// other terminals, keeps its zone and explicit via on a live identity. Undo restores the earlier
/// board itself and every saved document apart from the retained numeric-ID watermark.
#[test]
fn deleting_a_symbol_on_a_continuing_net_keeps_zones_and_vias_live() {
    let mut s = routed_fixture();
    let layers = copper_layers(&s);
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    // Close the triangle on the shared net so it continues whichever symbol is deleted.
    run(&mut s, crate::CONNECT_PINS, json!({"from":{"symbol":symbols[1].0,"terminal":"1"},"to":{"symbol":symbols[2].0,"terminal":"1"}})).unwrap();
    let (net, _) = nets_by_component(&s, symbols[0].1);
    let target = persistent_target(&s, net);
    assert_eq!(zone(&mut s, &target, layers[0], &square(-30_000_000, 5_000_000)), net);
    via(&mut s, Some(&target), -30_000_000);
    let primary = s.project().unwrap().net_registry.record(net).unwrap().primary.object;
    let holder = symbols.iter().find(|(_, component)| *component == primary).unwrap().0.clone();
    let before_delete = s.snapshot().unwrap();
    let before = encode_documents(before_delete.clone()).unwrap();
    run(&mut s, crate::DELETE_SYMBOL, json!({"symbol":holder})).unwrap();
    assert_board_follows(&s, net);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&s.snapshot().unwrap().board, &before_delete.board));
    crate::board::net_successors::assert_restored_documents(&encode_documents(s.snapshot().unwrap()).unwrap(), &before);
}

/// #853: joining two meaningful nets retires both identities in favor of a fresh merged one.
/// Their zones and explicit vias follow the recorded successor in the same edit. Undo restores the
/// earlier board itself and both original targets (only the numeric-ID watermark stays raised);
/// Redo restores the merged state byte for byte.
#[test]
fn merging_two_nets_moves_their_zones_and_vias_to_the_merged_net() {
    let mut s = routed_fixture();
    let layers = copper_layers(&s);
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let (a, b) = nets_by_component(&s, symbols[0].1);
    let (first, second) = (persistent_target(&s, a), persistent_target(&s, b));
    assert_eq!(zone(&mut s, &first, layers[0], &square(-30_000_000, 5_000_000)), a);
    assert_eq!(zone(&mut s, &second, layers[0], &square(10_000_000, 5_000_000)), b);
    via(&mut s, Some(&first), -30_000_000);
    via(&mut s, Some(&second), 10_000_000);
    let before_merge = s.snapshot().unwrap();
    let before = encode_documents(before_merge.clone()).unwrap();
    // The first symbol's terminal 1 is on the first net; the second symbol's terminal 2 on the other.
    run(&mut s, crate::CONNECT_PINS, json!({"from":{"symbol":symbols[0].0,"terminal":"1"},"to":{"symbol":symbols[1].0,"terminal":"2"}})).unwrap();
    let merged = view(&s).zones()[0].net;
    assert!(![a, b].contains(&merged));
    for source in [a, b] {
        let record = s.project().unwrap().net_registry.record(source).unwrap();
        assert!(matches!(&record.state, State::Retired { successors, .. } if successors == &vec![merged]), "{:?}", record.state);
    }
    assert_board_follows(&s, merged);
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&s.snapshot().unwrap().board, &before_merge.board));
    crate::board::net_successors::assert_restored_documents(&encode_documents(s.snapshot().unwrap()).unwrap(), &before);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
}

/// A locked via keeps its saved assignment when a merge retires its net: the assignment is part
/// of the locked record, so it stays on the retired identity and keeps its review finding, while
/// the unlocked via and the zones follow the merged successor in the same edit.
#[test]
fn merging_nets_leaves_a_locked_via_on_its_saved_target() {
    let mut s = routed_fixture();
    let layers = copper_layers(&s);
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    let (a, b) = nets_by_component(&s, symbols[0].1);
    let (first, second) = (persistent_target(&s, a), persistent_target(&s, b));
    zone(&mut s, &first, layers[0], &square(-30_000_000, 5_000_000));
    let locked = via(&mut s, Some(&first), -30_000_000);
    let free = via(&mut s, Some(&second), 10_000_000);
    let board = view(&s).target.board;
    run(&mut s, crate::SET_COPPER_LOCKED, json!({"board":board,"vias":[locked],"locked":true})).unwrap();
    run(&mut s, crate::CONNECT_PINS, json!({"from":{"symbol":symbols[0].0,"terminal":"1"},"to":{"symbol":symbols[1].0,"terminal":"2"}})).unwrap();
    let merged = view(&s).zones()[0].net;
    assert!(![a, b].contains(&merged));
    let net_of = |s: &Session, id: Uuid| view(s).vias().iter().find(|via| via.id == id).unwrap().net_assignment.unwrap().net;
    assert_eq!(net_of(&s, locked), a, "a locked via keeps its saved target");
    assert_eq!(net_of(&s, free), merged);
    let report = view(&s).check_design(Rules::default());
    let unresolved: Vec<_> = report.violations.iter().filter(|v| v.kind == Kind::ViaNetUnresolved).collect();
    assert_eq!(unresolved.len(), 1, "{unresolved:?}");
    assert_eq!(unresolved[0].items, vec![locked.to_string()]);
    assert!(unresolved[0].message.contains("continues as") && unresolved[0].message.contains(&merged.to_string()), "{}", unresolved[0].message);
}

/// A board whose outline layer also carries a stray open line cannot resolve strict stock:
/// the row keeps the authored net but reports the physical refusal, not a made-up verdict.
/// Boards with no authored outline at all keep the authored contact answer unchanged.
#[test]
fn an_unresolvable_profile_refuses_physical_contact_honestly() {
    let mut s = routed_fixture();
    let target = targets(&s).remove(0);
    let outline = {
        let layers = view(&s).layers();
        layers.iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id
    };
    let rect = |x: i64, y: i64, x2: i64, y2: i64| {
        vec![Point { x_nm: x, y_nm: y }, Point { x_nm: x2, y_nm: y }, Point { x_nm: x2, y_nm: y2 }, Point { x_nm: x, y_nm: y2 }]
    };
    let via_id = via(&mut s, Some(&target), -30_000_000);
    // The legacy gate: with no outline drawing at all, the row answers from the authored model.
    let authored = view(&s).inspect_vias().into_iter().find(|row| row["id"] == json!(via_id)).unwrap();
    assert_eq!(authored["connected_to_pad"], false, "an outline-less board keeps the authored answer");

    run(
        &mut s,
        crate::board::drawing::ADD_DRAWING,
        json!({"layer":outline,"points":rect(-40_000_000, -40_000_000, 40_000_000, 40_000_000),"closed":true}),
    )
    .unwrap();
    run(
        &mut s,
        crate::board::drawing::ADD_DRAWING,
        json!({"layer":outline,"points":vec![Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 5_000_000, y_nm: 0 }],"closed":false}),
    )
    .unwrap();
    let refused = s.execute(super::INSPECT_VIA_CONTACTS, &json!({"vias":[via_id]})).unwrap()["vias"][0].clone();
    assert_eq!(refused["connected_to_pad"], Value::Null);
    assert!(refused["geometry_error"].as_str().unwrap().contains("Cannot resolve strict Board Outline"), "{}", refused["geometry_error"]);
    let row = view(&s).inspect_vias().into_iter().find(|row| row["id"] == json!(via_id)).unwrap();
    assert!(row["net"].is_string(), "the authored net channel is unaffected");
    assert!(row.get("geometry_error").is_none());
}
