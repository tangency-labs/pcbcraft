use super::*;
use crate::{DETACH_JUNCTION_BRANCH, DRAW_WIRE, HEAL_WIRES, PLACE_SYMBOL, net_labels, persistence};
use serde_json::json;

/// Build a model point in schematic grid units.
fn p(x: i64, y: i64) -> Point {
    Point { x_nm: x * crate::schematic::GRID_NM, y_nm: y * crate::schematic::GRID_NM }
}

/// Execute a fixture edit against the session's current revision.
fn run(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"));
}

/// A T: a trunk (0,0)–(10,0) with a branch from (5,0) down and across to a resistor pin, beside an
/// unrelated crossing at (20,0) that has no junction. Returns the session, the T's junction and
/// the branch wire's ID.
fn tee() -> (Session, u64, String) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Branches"})).unwrap();
    run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":p(15,12).x_nm,"y_nm":p(15,12).y_nm}));
    run(&mut s, DRAW_WIRE, json!({"from":p(0,0),"to":p(10,0),"bends":[]}));
    let trunk = s.project().unwrap().wires()[0].id();
    // The upper (or left) pin, so the route reaches it without passing the other pin.
    let pins = s.project().unwrap().symbols()[0].terminals();
    let pin = *pins.iter().min_by_key(|pin| s.project().unwrap().terminal_position(**pin).map(|at| (at.y_nm, at.x_nm))).unwrap();
    let at = s.project().unwrap().terminal_position(pin).unwrap();
    // Down from the trunk, then across to the pin when it is not directly below.
    let corner = Point { x_nm: p(5, 0).x_nm, y_nm: at.y_nm };
    let bends = if corner == at { vec![] } else { vec![corner] };
    run(&mut s, DRAW_WIRE, json!({"from":{"wire":trunk,"at":p(5,0)},"to":WireEndpoint::Terminal(pin).inspect(),"bends":bends}));
    run(&mut s, DRAW_WIRE, json!({"from":p(20,-5),"to":p(20,5),"bends":[]}));
    run(&mut s, DRAW_WIRE, json!({"from":p(15,0),"to":p(25,0),"bends":[]}));
    let project = s.project().unwrap();
    let (junction, _) = project.junctions().find(|(id, _)| project.junction_degree(*id) == 3).unwrap();
    let branch = project
        .wires()
        .iter()
        .find(|w| w.endpoints.contains(&WireEndpoint::Junction(junction)) && w.endpoints.contains(&WireEndpoint::Terminal(pin)))
        .unwrap()
        .id();
    (s, junction, branch)
}

/// A generated midpoint can round onto either endpoint. Only visible legs have a heading.
#[test]
fn heading_skips_coincident_bends_from_either_end() {
    let (s, _, _) = tee();
    let mut wire = s.project().unwrap().wires()[0].clone();
    wire.bends = None;
    let origin = p(0, 0);
    let offset = Point { x_nm: 1, y_nm: 1_270_000 };
    let forward = crate::wire::wire_path(&wire, origin, offset);
    let backward = crate::wire::wire_path(&wire, offset, origin);
    assert_eq!(Heading::along(forward.into_iter()), Some(Heading::Down));
    assert_eq!(Heading::along(backward.into_iter().rev()), Some(Heading::Down));
    assert_eq!(Heading::along([origin; 3].into_iter()), None);
}

/// Branch rows and the split preview use the same expanded text as the canvas.
#[test]
fn branch_and_side_names_resolve_project_variables() {
    for hierarchical in [false, true] {
        let (mut s, junction, _) = tee();
        let y = p(5, -4).y_nm;
        let x = p(5, -4).x_nm;
        let (far, expected) = if hierarchical {
            run(&mut s, crate::hierarchy::ADD_LABEL, json!({"name":"${PROJECTNAME}","direction":"input","x_nm":x,"y_nm":y}));
            (WireEndpoint::Label(s.project().unwrap().hierarchical_labels()[0].id), "hierarchical label Branches")
        } else {
            run(&mut s, net_labels::ADD, json!({"name":"${PROJECTNAME}","style":"local","x_nm":x,"y_nm":y}));
            (WireEndpoint::NetLabel(s.project().unwrap().net_labels()[0].id), "net label Branches")
        };
        let from = WireEndpoint::Junction(junction).inspect();
        run(&mut s, DRAW_WIRE, json!({"from":from,"to":far.inspect(),"bends":[],"auto_heal":false}));
        let row = s.project().unwrap().junction_branches(junction).into_iter().find(|row| row.far_end == far).unwrap();
        assert_eq!(row.far_label, expected);
        let params = json!({"junction":format!("junction-{junction}"),"wire":row.wire});
        let preview = s.inspect_junction(&params).unwrap().detach.unwrap();
        assert_eq!(preview.separates.names, [expected]);
    }
}

/// `revision_exact` preserves 64-bit revisions above the IEEE-754 safe integer limit, rejects
/// non-canonical or out-of-range strings, and refuses a float-rounded revision while accepting
/// the exact decimal string.
#[test]
fn exact_revision_survives_a_lossy_json_number_round_trip() {
    let (mut s, junction, branch) = tee();
    s.revision = 9_007_199_254_740_993;
    let mut params = json!({"junction":format!("junction-{junction}"),"wire":branch});
    let inspection = s.execute(INSPECT_JUNCTION, &params).unwrap();
    assert_eq!(inspection["revision_exact"], "9007199254740993");
    for invalid in ["+1", "01", "1e2", "18446744073709551616"] {
        params["expected_revision"] = json!(invalid);
        assert!(matches!(s.inspect_junction(&params), Err(CommandError::InvalidParams(_))));
        assert!(matches!(s.apply(DETACH_JUNCTION_BRANCH, &params), Err(CommandError::InvalidParams(_))));
    }
    params["expected_revision"] = json!(inspection["revision"].as_f64().unwrap() as u64);
    assert!(matches!(s.apply(DETACH_JUNCTION_BRANCH, &params), Err(CommandError::StaleRevision { .. })));
    params["expected_revision"] = inspection["revision_exact"].clone();
    assert_eq!(s.execute(INSPECT_JUNCTION, &params).unwrap(), inspection);
    s.apply(DETACH_JUNCTION_BRANCH, &params).unwrap();
    assert!(matches!(s.apply(DETACH_JUNCTION_BRANCH, &params), Err(CommandError::StaleRevision { .. })));
}

/// Adopting a saved project name leaves an open detach preview valid when resolved net names
/// are unchanged, and advances the revision to retire the preview when `${PROJECTNAME}` changes
/// electrical connectivity.
#[test]
fn save_adoption_retires_a_preview_only_when_electrical_names_change() {
    for name in ["Branches", "${PROJECTNAME}"] {
        let (mut s, junction, branch) = tee();
        run(&mut s, net_labels::ADD, json!({"name":name,"style":"global","x_nm":p(5,2).x_nm,"y_nm":p(5,2).y_nm}));
        run(&mut s, net_labels::ADD, json!({"name":"Branches","style":"global","x_nm":p(2,0).x_nm,"y_nm":0}));
        let params = json!({"junction":format!("junction-{junction}"),"wire":branch,"expected_revision":s.revision()});
        assert!(s.inspect_junction(&params).unwrap().detach.unwrap().still_connected);
        let before = s.snapshot().unwrap();
        let saved = Arc::new(before.renamed("Board").unwrap());
        assert!(s.adopt_saved_name(&before, &saved));
        if name == "Branches" {
            s.apply(DETACH_JUNCTION_BRANCH, &params).unwrap();
        } else {
            assert!(matches!(s.apply(DETACH_JUNCTION_BRANCH, &params), Err(CommandError::StaleRevision { .. })));
            assert!(Arc::ptr_eq(&saved, &s.snapshot().unwrap()));
            let fresh = json!({"junction":format!("junction-{junction}"),"wire":branch});
            assert!(!s.inspect_junction(&fresh).unwrap().detach.unwrap().still_connected);
        }
    }
}

/// When the net identity registry is full, inspecting a split that requires a new net identity
/// returns the same refusal as applying the detach, leaving the snapshot and revision unchanged.
#[test]
fn full_registry_refuses_the_same_split_during_inspection_and_apply() {
    use crate::nets::{MAX_RECORDS, Record, Retirement, State};

    let (mut s, junction, branch) = tee();
    run(&mut s, net_labels::ADD, json!({"name":"Tap","style":"local","x_nm":p(5,2).x_nm,"y_nm":p(5,2).y_nm}));
    run(&mut s, net_labels::ADD, json!({"name":"Trunk","style":"local","x_nm":p(2,0).x_nm,"y_nm":0}));
    let mut project = s.project().unwrap().clone();
    let mut template = project.net_registry.records[0].clone();
    template.state =
        State::Retired { snapshot: crate::board::update::capture_source(&project).unwrap(), reason: Retirement::Removed, successors: Vec::new() };
    let records = Arc::make_mut(&mut Arc::make_mut(&mut project.net_registry).records);
    for n in records.len() + 1..=MAX_RECORDS {
        records.push(Record { id: uuid::Uuid::from_u128(n as u128), generated_number: Some(n as u32), ..template.clone() });
    }
    records.sort_by_key(|record| record.id);
    project.net_registry.validate(&project).unwrap();
    s.open_snapshot(Arc::new(project));
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let params = json!({"junction":format!("junction-{junction}"),"wire":branch,"expected_revision":revision});
    let refusal = s.inspect_junction(&params).unwrap_err();
    let expected = format!("limit net_records ({MAX_RECORDS}) exceeded: count {}", MAX_RECORDS + 1);
    assert!(matches!(&refusal, CommandError::Unavailable(reason) if reason == &expected), "{refusal:?}");
    assert_eq!(s.apply(DETACH_JUNCTION_BRANCH, &params).unwrap_err(), refusal);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), revision);
}

/// Only a successful split reports the connected pair losing the trunk's sole name.
#[test]
fn detaching_a_connected_pair_reports_the_lost_trunk_name() {
    let (mut s, junction, branch) = tee();
    run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":p(35,12).x_nm,"y_nm":p(35,12).y_nm}));
    let project = s.project().unwrap();
    let row = project.junction_branches(junction).into_iter().find(|row| row.wire == branch).unwrap();
    let WireEndpoint::Terminal(a) = row.far_end else { panic!("expected a pin") };
    let b = project.symbols()[1].terminals()[0];
    run(&mut s, crate::CONNECT_PINS, json!({"from":a.inspect(),"to":b.inspect()}));
    run(&mut s, net_labels::ADD, json!({"name":"SIG","style":"local","x_nm":p(2,0).x_nm,"y_nm":0}));
    let mut params = json!({"junction":format!("junction-{junction}"),"wire":branch,"expected_revision":s.revision()});
    let inspection = s.execute(crate::INSPECT_JUNCTION, &params).unwrap();
    assert!(inspection.get("net_names_lost").is_none());
    params["expected_revision"] = json!(s.revision() - 1);
    assert!(s.execute(DETACH_JUNCTION_BRANCH, &params).is_err());
    assert!(s.take_net_names_lost().is_empty());
    params["expected_revision"] = json!(s.revision());
    let reply = s.execute(DETACH_JUNCTION_BRANCH, &params).unwrap();
    assert_eq!(reply["net_names_lost"][0]["net"], "SIG", "{reply}");
}

/// The pin number of a terminal endpoint.
fn pin_number(end: WireEndpoint) -> String {
    match end {
        WireEndpoint::Terminal(pin) => pin.number().to_owned(),
        _ => panic!("not a pin"),
    }
}

/// Every wire's ID with its endpoints and drawn route.
fn wiring(project: &Project) -> Vec<(String, [WireEndpoint; 2], Vec<Point>)> {
    project.wires().iter().map(|w| (w.id(), w.endpoints, project.wire_path(w))).collect()
}

/// Detaching the branch gives only its junction end a new free endpoint at the same point. The
/// branch keeps its pin, the trunk halves keep the junction, the unrelated crossing is untouched
/// and nothing moves; the schematic gains exactly one net.
#[test]
fn detaching_a_branch_keeps_its_far_end_and_the_other_branches() {
    let (mut s, junction, branch) = tee();
    let before = s.snapshot().unwrap();
    let nets = before.connectivity().nets.len();
    let inspected = s.inspect_junction(&json!({"junction":format!("junction-{junction}")})).unwrap();
    assert_eq!(inspected.branches.len(), 3);
    let row = inspected.branches.iter().find(|b| b.wire == branch).unwrap();
    assert_eq!(row.heading, Some(Heading::Down));
    assert!(matches!(row.far_end, WireEndpoint::Terminal(_)));
    assert!(row.far_label.ends_with(&format!(" pin {}", pin_number(row.far_end))), "{}", row.far_label);
    let mut headings: Vec<_> = inspected.branches.iter().filter_map(|b| b.heading).map(Heading::name).collect();
    headings.sort_unstable();
    assert_eq!(headings, ["down", "left", "right"]);

    run(&mut s, DETACH_JUNCTION_BRANCH, json!({"junction":format!("junction-{junction}"),"wire":branch}));
    let after = s.snapshot().unwrap();
    let moved = after.wires().iter().find(|w| w.id() == branch).unwrap();
    let old = before.wires().iter().find(|w| w.id() == branch).unwrap();
    let end = old.endpoints.iter().position(|e| *e == WireEndpoint::Junction(junction)).unwrap();
    let WireEndpoint::Junction(fresh) = moved.endpoints[end] else { panic!("the detached end is a free endpoint") };
    assert_ne!(fresh, junction);
    assert_eq!(after.endpoint_position(moved.endpoints[end]), before.endpoint_position(WireEndpoint::Junction(junction)));
    assert_eq!(moved.endpoints[1 - end], old.endpoints[1 - end]);
    assert_eq!(after.junction_degree(junction), 2);
    assert_eq!(after.junction_degree(fresh), 1);
    for ((id, ends, path), (old_id, old_ends, old_path)) in wiring(&after).into_iter().zip(wiring(&before)) {
        assert_eq!((&id, &path), (&old_id, &old_path));
        if id != branch {
            assert_eq!(ends, old_ends, "{id}");
        }
    }
    assert_eq!(after.connectivity().nets.len(), nets + 1);
}

/// Points where fewer than two wire ends meet, missing IDs, a wire that does not end at the
/// junction and a stale revision are refused with the revision, history and snapshot unchanged.
#[test]
fn refusals_leave_the_revision_history_and_snapshot_unchanged() {
    let (mut s, junction, branch) = tee();
    let before = s.snapshot().unwrap();
    let project = s.project().unwrap();
    let (free, _) = project.junctions().find(|(id, _)| project.junction_degree(*id) == 1).unwrap();
    let crossing = project.wires().last().unwrap().id();
    let (revision, history) = (s.revision(), s.undo.len());
    let junction = format!("junction-{junction}");
    let cases = [
        (
            json!({"junction":format!("junction-{free}"),"wire":project.wires().iter().find(|w| w.endpoints.contains(&WireEndpoint::Junction(free))).unwrap().id()}),
            "not a junction",
        ),
        (json!({"junction":"junction-999999","wire":branch}), "junction does not exist"),
        (json!({"junction":junction,"wire":"wire-999999"}), "wire does not exist"),
        (json!({"junction":junction,"wire":crossing}), "does not end at the junction"),
    ];
    for (mut params, message) in cases {
        params["expected_revision"] = json!(revision);
        let error = s.apply(DETACH_JUNCTION_BRANCH, &params).unwrap_err();
        assert!(error.to_string().contains(message), "{error}");
        assert_eq!(s.inspect_junction(&params).unwrap_err().to_string(), error.to_string());
        assert_eq!((s.revision(), s.undo.len()), (revision, history));
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }
    let stale = json!({"junction":junction,"wire":branch,"expected_revision":revision - 1});
    assert!(matches!(s.apply(DETACH_JUNCTION_BRANCH, &stale), Err(CommandError::StaleRevision { .. })));
    assert!(matches!(s.inspect_junction(&stale), Err(CommandError::StaleRevision { .. })));
    assert_eq!((s.revision(), s.undo.len()), (revision, history));
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// The read-only preview names the same new endpoint and the same two sides as the committed
/// edit, and computing it changes nothing.
#[test]
fn the_preview_matches_the_committed_result() {
    let (mut s, junction, branch) = tee();
    let before = s.snapshot().unwrap();
    let params = json!({"junction":format!("junction-{junction}"),"wire":branch,"expected_revision":s.revision()});
    let preview = s.inspect_junction(&params).unwrap().detach.unwrap();
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(preview.separates.wires, vec![branch.clone()]);
    assert_eq!(preview.separates.terminals.len(), 1);
    assert_eq!(preview.stays.wires.len(), 2);
    assert!(preview.stays.terminals.is_empty());
    assert!(!preview.still_connected);
    assert_eq!(s.execute(INSPECT_JUNCTION, &params).unwrap(), s.inspect_junction(&params).unwrap().inspect());

    s.apply(DETACH_JUNCTION_BRANCH, &params).unwrap();
    let after = s.project().unwrap();
    let moved = after.wires().iter().find(|w| w.id() == branch).unwrap();
    assert!(moved.endpoints.contains(&WireEndpoint::Junction(preview.new_end)));
    assert_eq!(after.side_from(WireEndpoint::Junction(junction)), preview.stays);
    assert_eq!(after.side_from(WireEndpoint::Junction(preview.new_end)), preview.separates);
}

/// A branch that also reaches the junction through another route is reported as still
/// connected, and detaching it changes no net.
#[test]
fn a_branch_with_another_route_stays_connected() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Loop"})).unwrap();
    run(&mut s, DRAW_WIRE, json!({"from":p(0,0),"to":p(10,0),"bends":[]}));
    let trunk = s.project().unwrap().wires()[0].id();
    run(&mut s, DRAW_WIRE, json!({"from":{"wire":trunk,"at":p(5,0)},"to":p(5,6),"bends":[]}));
    let project = s.project().unwrap();
    let (junction, _) = project.junctions().find(|(id, _)| project.junction_degree(*id) == 3).unwrap();
    let (corner, _) = project.junctions().find(|(_, at)| *at == p(10, 0)).unwrap();
    let (foot, _) = project.junctions().find(|(_, at)| *at == p(5, 6)).unwrap();
    run(
        &mut s,
        DRAW_WIRE,
        json!({"from":{"junction":format!("junction-{foot}")},"to":{"junction":format!("junction-{corner}")},"bends":[p(10,6)],"auto_heal":false}),
    );
    let project = s.project().unwrap();
    let rows = project.junction_branches(junction);
    assert_eq!(rows.iter().filter(|row| row.far_label == "a junction").count(), 2);
    assert_eq!(rows.iter().filter(|row| row.far_label == "a free end").count(), 1);
    let nets = project.connectivity().nets.len();
    let branch = project
        .wires()
        .iter()
        .find(|w| project.wire_path(w).contains(&p(5, 6)) && w.endpoints.contains(&WireEndpoint::Junction(junction)))
        .unwrap()
        .id();
    let params = json!({"junction":format!("junction-{junction}"),"wire":branch,"expected_revision":s.revision()});
    let preview = s.inspect_junction(&params).unwrap().detach.unwrap();
    assert!(preview.still_connected);
    s.apply(DETACH_JUNCTION_BRANCH, &params).unwrap();
    assert_eq!(s.project().unwrap().connectivity().nets.len(), nets);
}

/// The detach is one undo step, and redo restores the same snapshot.
#[test]
fn undo_and_redo_restore_the_detach_in_one_step() {
    let (mut s, junction, branch) = tee();
    let before = s.snapshot().unwrap();
    run(&mut s, DETACH_JUNCTION_BRANCH, json!({"junction":format!("junction-{junction}"),"wire":branch}));
    let after = s.snapshot().unwrap();
    s.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before, &s.snapshot().unwrap());
    s.apply("edit.redo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&after, &s.snapshot().unwrap()));
}

/// The new free end survives save and reopen and is not merged back by healing: coincident
/// endpoints stay separate unless joined explicitly. Healing may join the two trunk halves,
/// which now meet straight at a two-wire joint, but the trunk still runs end to end.
#[test]
fn the_detached_end_survives_save_reopen_and_healing() {
    let (mut s, junction, branch) = tee();
    run(&mut s, DETACH_JUNCTION_BRANCH, json!({"junction":format!("junction-{junction}"),"wire":branch}));
    let after = s.snapshot().unwrap();
    let fresh = after
        .wires()
        .iter()
        .find(|w| w.id() == branch)
        .unwrap()
        .endpoints
        .into_iter()
        .find_map(|end| match end {
            WireEndpoint::Junction(id) => Some(id),
            _ => None,
        })
        .unwrap();
    assert_ne!(fresh, junction);
    let saved = persistence::encode_documents(after.clone()).unwrap();
    let reopened = persistence::decode_documents(&saved).unwrap();
    assert_eq!(persistence::encode_documents(reopened.clone()).unwrap(), saved);
    assert_eq!(wiring(&reopened), wiring(&after));
    assert_eq!(reopened.connectivity().nets.len(), after.connectivity().nets.len());
    let mut reopened_session = Session::default();
    reopened_session.open_snapshot(reopened);
    let wires: Vec<_> = reopened_session.project().unwrap().wires().iter().map(|w| w.id()).collect();
    run(&mut reopened_session, HEAL_WIRES, json!({"items":{"symbols":[],"wires":wires}}));
    let healed = reopened_session.project().unwrap();
    let moved = healed.wires().iter().find(|w| w.id() == branch).unwrap();
    assert!(!moved.endpoints.contains(&WireEndpoint::Junction(junction)));
    assert!(moved.endpoints.contains(&WireEndpoint::Junction(fresh)));
    assert!(moved.endpoints.iter().any(|end| matches!(end, WireEndpoint::Terminal(_))), "the branch keeps its pin");
    assert_eq!(healed.endpoint_position(WireEndpoint::Junction(fresh)), Some(p(5, 0)), "the free end stays in place");
    assert_eq!(healed.junction_degree(fresh), 1, "nothing joins the free end");
    assert_eq!(healed.connectivity().nets.len(), after.connectivity().nets.len());
    // The trunk is one wire from (0,0) to (10,0), or still two halves meeting at the junction.
    let trunk: Vec<_> =
        healed.wires().iter().filter(|w| healed.wire_path(w).iter().all(|at| at.y_nm == 0 && (0..=p(10, 0).x_nm).contains(&at.x_nm))).collect();
    match trunk.as_slice() {
        [whole] => {
            let mut ends = whole.endpoints.map(|end| healed.endpoint_position(end));
            ends.sort_by_key(|at| at.map(|at| at.x_nm));
            assert_eq!(ends, [Some(p(0, 0)), Some(p(10, 0))]);
        }
        [left, right] => {
            assert!(left.endpoints.contains(&WireEndpoint::Junction(junction)));
            assert!(right.endpoints.contains(&WireEndpoint::Junction(junction)));
            assert_eq!(healed.junction_degree(junction), 2);
        }
        other => panic!("the trunk lost its run: {} wires", other.len()),
    }
}

/// Two wires joined end to end meet the default threshold, so the joint can be pulled apart;
/// both ends then stay where they were as separate free ends.
#[test]
fn a_two_wire_joint_can_be_pulled_apart() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Joint"})).unwrap();
    run(&mut s, DRAW_WIRE, json!({"from":p(0,0),"to":p(10,0),"bends":[]}));
    let wire = s.project().unwrap().wires()[0].id();
    run(&mut s, crate::SLICE_WIRE, json!({"wire":wire,"at":p(4,0)}));
    let project = s.project().unwrap();
    let (joint, _) = project.junctions().find(|(id, _)| project.junction_degree(*id) == MIN_DETACH_BRANCHES).unwrap();
    let second = project.wires().iter().find(|w| w.id() != wire).unwrap().id();
    run(&mut s, DETACH_JUNCTION_BRANCH, json!({"junction":format!("junction-{joint}"),"wire":second}));
    let project = s.project().unwrap();
    assert_eq!(project.junction_degree(joint), 1);
    assert_eq!(project.junctions().filter(|(_, at)| *at == p(4, 0)).count(), 2);
}

/// Detaching one wire at an explicit two-wire join leaves the detached end in place with its far
/// end still attached, keeps the other wire and unrelated connections intact, and stays
/// electrically separate after Heal and save/reopen.
#[test]
fn detach_two_wire_join_keeps_end_in_place_and_separate_after_heal_and_reopen() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"TwoWireJoin"})).unwrap();
    run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":p(0,0).x_nm,"y_nm":p(0,0).y_nm}));
    run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":p(20,0).x_nm,"y_nm":p(20,0).y_nm}));

    let project = s.project().unwrap();
    let pin_key = |pin: &Terminal| project.terminal_position(*pin).map(|at| (at.y_nm, at.x_nm));
    let r1_pins = project.symbols()[0].terminals();
    let r2_pins = project.symbols()[1].terminals();
    let pin_a = *r1_pins.iter().min_by_key(|pin| pin_key(pin)).unwrap();
    let other_a = *r1_pins.iter().max_by_key(|pin| pin_key(pin)).unwrap();
    let pin_b = *r2_pins.iter().min_by_key(|pin| pin_key(pin)).unwrap();
    let other_b = *r2_pins.iter().max_by_key(|pin| pin_key(pin)).unwrap();
    let at_a = project.terminal_position(pin_a).unwrap();
    let at_b = project.terminal_position(pin_b).unwrap();
    let other_a_at = project.terminal_position(other_a).unwrap();
    let other_b_at = project.terminal_position(other_b).unwrap();
    let join_y = at_a.y_nm.min(at_b.y_nm) - p(0, 6).y_nm;
    let join_at = Point { x_nm: p(10, 0).x_nm, y_nm: join_y };
    let other_y = other_a_at.y_nm.max(other_b_at.y_nm) + p(0, 6).y_nm;

    run(
        &mut s,
        DRAW_WIRE,
        json!({
            "from":WireEndpoint::Terminal(pin_a).inspect(),
            "to":join_at,
            "bends":[Point { x_nm: at_a.x_nm, y_nm: join_y }],
        }),
    );
    let joint = s.project().unwrap().junctions().find(|(_, at)| *at == join_at).unwrap().0;
    run(
        &mut s,
        DRAW_WIRE,
        json!({
            "from":{"junction":format!("junction-{joint}")},
            "to":WireEndpoint::Terminal(pin_b).inspect(),
            "bends":[Point { x_nm: at_b.x_nm, y_nm: join_y }],
            "auto_heal":false,
        }),
    );
    run(
        &mut s,
        DRAW_WIRE,
        json!({
            "from":WireEndpoint::Terminal(other_a).inspect(),
            "to":WireEndpoint::Terminal(other_b).inspect(),
            "bends":[
                Point { x_nm: other_a_at.x_nm, y_nm: other_y },
                Point { x_nm: other_b_at.x_nm, y_nm: other_y },
            ],
            "auto_heal":false,
        }),
    );

    let before = s.snapshot().unwrap();
    assert_eq!(before.junction_degree(joint), MIN_DETACH_BRANCHES);
    assert_eq!(before.connectivity().net_index_for(pin_a), before.connectivity().net_index_for(pin_b));
    assert!(before.connectivity().net_index_for(pin_a).is_some());
    assert_eq!(before.connectivity().net_index_for(other_a), before.connectivity().net_index_for(other_b));
    assert_ne!(before.connectivity().net_index_for(pin_a), before.connectivity().net_index_for(other_a));
    let nets_before = before.connectivity().nets.len();

    let first = before
        .wires()
        .iter()
        .find(|w| w.endpoints.contains(&WireEndpoint::Junction(joint)) && w.endpoints.contains(&WireEndpoint::Terminal(pin_a)))
        .unwrap()
        .id();
    let second = before
        .wires()
        .iter()
        .find(|w| w.endpoints.contains(&WireEndpoint::Junction(joint)) && w.endpoints.contains(&WireEndpoint::Terminal(pin_b)))
        .unwrap()
        .id();

    run(&mut s, DETACH_JUNCTION_BRANCH, json!({"junction":format!("junction-{joint}"),"wire":second}));
    let after = s.snapshot().unwrap();
    let old = before.wires().iter().find(|w| w.id() == second).unwrap();
    let moved = after.wires().iter().find(|w| w.id() == second).unwrap();
    let end = old.endpoints.iter().position(|e| *e == WireEndpoint::Junction(joint)).unwrap();
    let WireEndpoint::Junction(fresh) = moved.endpoints[end] else { panic!("the detached end is a free endpoint") };
    assert_ne!(fresh, joint);
    assert_eq!(after.endpoint_position(WireEndpoint::Junction(fresh)), Some(join_at));
    assert_eq!(after.endpoint_position(WireEndpoint::Junction(joint)), Some(join_at));
    assert_eq!(moved.endpoints[1 - end], WireEndpoint::Terminal(pin_b));
    for ((id, ends, path), (old_id, old_ends, old_path)) in wiring(&after).into_iter().zip(wiring(&before)) {
        assert_eq!((&id, &path), (&old_id, &old_path));
        if id != second {
            assert_eq!(ends, old_ends, "{id}");
        }
    }

    let assert_separated = |project: &Project| {
        let conn = project.connectivity();
        assert_eq!(conn.nets.len(), nets_before + 1);
        assert!(conn.net_index_for(pin_a).is_some());
        assert!(conn.net_index_for(pin_b).is_some());
        assert_ne!(conn.net_index_for(pin_a), conn.net_index_for(pin_b));
        assert_eq!(conn.net_index_for(other_a), conn.net_index_for(other_b));
        assert_ne!(conn.net_index_for(other_a), conn.net_index_for(pin_a));
        assert_ne!(conn.net_index_for(other_a), conn.net_index_for(pin_b));
        assert_eq!(project.junction_degree(joint), 1);
        assert_eq!(project.junction_degree(fresh), 1);
        assert_eq!(project.endpoint_position(WireEndpoint::Junction(fresh)), Some(join_at));
        let wire_first = project.wires().iter().find(|w| w.id() == first).unwrap();
        assert!(wire_first.endpoints.contains(&WireEndpoint::Junction(joint)));
        assert!(wire_first.endpoints.contains(&WireEndpoint::Terminal(pin_a)));
        let wire_second = project.wires().iter().find(|w| w.id() == second).unwrap();
        assert!(wire_second.endpoints.contains(&WireEndpoint::Junction(fresh)));
        assert!(wire_second.endpoints.contains(&WireEndpoint::Terminal(pin_b)));
        assert!(!wire_second.endpoints.contains(&WireEndpoint::Junction(joint)));
    };
    assert_separated(&after);

    let all_wires: Vec<_> = s.project().unwrap().wires().iter().map(|w| w.id()).collect();
    run(&mut s, HEAL_WIRES, json!({"items":{"symbols":[],"wires":all_wires}}));
    let healed = s.snapshot().unwrap();
    assert_eq!(wiring(&healed), wiring(&after));
    assert_separated(&healed);

    let saved = persistence::encode_documents(healed.clone()).unwrap();
    let reopened = persistence::decode_documents(&saved).unwrap();
    assert_eq!(persistence::encode_documents(reopened.clone()).unwrap(), saved);
    assert_eq!(wiring(&reopened), wiring(&healed));
    assert_separated(&reopened);

    let mut reopened_session = Session::default();
    reopened_session.open_snapshot(reopened);
    let reopened_wires: Vec<_> = reopened_session.project().unwrap().wires().iter().map(|w| w.id()).collect();
    run(&mut reopened_session, HEAL_WIRES, json!({"items":{"symbols":[],"wires":reopened_wires}}));
    let healed_after_reopen = reopened_session.snapshot().unwrap();
    assert_eq!(wiring(&healed_after_reopen), wiring(&healed));
    assert_separated(&healed_after_reopen);
}

/// A contact-style net label placed at a T-junction joins every wire touching that coordinate
/// in the committed connectivity builder, so detaching one branch still leaves it connected to
/// the trunk. The preview must report `still_connected = true` and include the label and branch
/// on both sides, matching the committed project.
#[test]
fn a_contact_net_label_at_the_junction_keeps_the_branch_connected() {
    let (mut s, junction, branch) = tee();
    run(&mut s, net_labels::ADD, json!({"name":"SIG","style":"local","x_nm":p(5,0).x_nm,"y_nm":p(5,0).y_nm}));
    let before = s.snapshot().unwrap();
    let label = before.net_labels()[0].id;
    let nets = before.connectivity().nets.len();
    let params = json!({"junction":format!("junction-{junction}"),"wire":branch,"expected_revision":s.revision()});
    let preview = s.inspect_junction(&params).unwrap().detach.unwrap();
    assert!(preview.still_connected);
    assert_eq!(preview.stays, preview.separates);
    assert!(preview.stays.wires.contains(&branch));
    assert!(preview.stays.interfaces.contains(&WireEndpoint::NetLabel(label)));
    assert!(preview.stays.names.iter().any(|name| name == "net label SIG"), "{:?}", preview.stays.names);
    assert_eq!(preview.stays.terminals.len(), 1);
    let pin = preview.stays.terminals[0];

    // Direct `with_detached_branch` must also invalidate `named_graph` so callers reading
    // `connectivity()` on the candidate do not see stale cached nets.
    let wire_id = parse_id(&branch, "wire-").unwrap();
    let candidate = before.with_detached_branch(junction, wire_id, preview.new_end).unwrap();
    let candidate_conn = candidate.connectivity();
    assert_eq!(
        candidate_conn.net_index_for_endpoint(WireEndpoint::Junction(junction)),
        candidate_conn.net_index_for_endpoint(WireEndpoint::Junction(preview.new_end)),
    );

    s.apply(DETACH_JUNCTION_BRANCH, &params).unwrap();
    let after = s.project().unwrap();
    let conn = after.connectivity();
    assert_eq!(conn.nets.len(), nets);
    let trunk_net = conn.net_index_for_endpoint(WireEndpoint::Junction(junction)).unwrap();
    assert_eq!(conn.net_index_for_endpoint(WireEndpoint::Junction(preview.new_end)), Some(trunk_net));
    assert_eq!(conn.net_index_for_endpoint(WireEndpoint::NetLabel(label)), Some(trunk_net));
    assert_eq!(conn.net_index_for(pin), Some(trunk_net));
    assert_eq!(after.side_from(WireEndpoint::Junction(junction)), preview.stays);
    assert_eq!(after.side_from(WireEndpoint::Junction(preview.new_end)), preview.separates);
}

/// A contact-style net label on an unbroken wire passing through the branch's far end bridges
/// the detached branch back to the trunk in committed connectivity; the preview must follow
/// that passing-wire contact, while the same layout without the label must still separate.
#[test]
fn a_contact_net_label_on_a_passing_wire_joins_the_preview_to_the_trunk() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"PassingLabel"})).unwrap();
    run(&mut s, DRAW_WIRE, json!({"from":p(0,0),"to":p(10,0),"bends":[]}));
    let trunk = s.project().unwrap().wires()[0].id();
    run(&mut s, DRAW_WIRE, json!({"from":{"wire":trunk,"at":p(5,0)},"to":p(5,6),"bends":[],"auto_heal":false}));
    let project = s.project().unwrap();
    let (junction, _) = project.junctions().find(|(id, _)| project.junction_degree(*id) == 3).unwrap();
    let (right_end, _) = project.junctions().find(|(_, at)| *at == p(10, 0)).unwrap();
    // Run a wire from the trunk's right end down to (10, 6) and straight past (5, 6) to (0, 6),
    // with no junction at (5, 6) so only a contact label can join the branch foot to it.
    let pass_wire = json!({"from":{"junction":format!("junction-{right_end}")},"to":p(0,6),"bends":[p(10,6)],"auto_heal":false});
    run(&mut s, DRAW_WIRE, pass_wire);
    let project = s.project().unwrap();
    let branch = project
        .wires()
        .iter()
        .find(|w| w.endpoints.contains(&WireEndpoint::Junction(junction)) && project.wire_path(w).contains(&p(5, 6)))
        .unwrap()
        .id();
    let passing = project
        .wires()
        .iter()
        .find(|w| w.endpoints.contains(&WireEndpoint::Junction(right_end)) && project.wire_path(w).contains(&p(0, 6)))
        .unwrap()
        .id();

    // Without a contact marker at (5, 6), the coincident branch foot and passing wire stay separate.
    let params = json!({"junction":format!("junction-{junction}"),"wire":branch,"expected_revision":s.revision()});
    let separate = s.inspect_junction(&params).unwrap().detach.unwrap();
    assert!(!separate.still_connected);
    assert_eq!(separate.separates.wires, vec![branch.clone()]);
    assert!(!separate.separates.wires.contains(&passing));

    // Adding a contact-style net label at (5, 6) links the branch foot to the passing wire.
    run(&mut s, net_labels::ADD, json!({"name":"BRIDGE","style":"global","x_nm":p(5,6).x_nm,"y_nm":p(5,6).y_nm}));
    let label = s.project().unwrap().net_labels()[0].id;
    let nets = s.project().unwrap().connectivity().nets.len();
    let params = json!({"junction":format!("junction-{junction}"),"wire":branch,"expected_revision":s.revision()});
    let linked = s.inspect_junction(&params).unwrap().detach.unwrap();
    assert!(linked.still_connected);
    assert!(linked.separates.wires.contains(&passing));
    assert!(linked.separates.interfaces.contains(&WireEndpoint::NetLabel(label)));
    assert!(linked.separates.names.iter().any(|name| name == "net label BRIDGE"), "{:?}", linked.separates.names);

    s.apply(DETACH_JUNCTION_BRANCH, &params).unwrap();
    let after = s.project().unwrap();
    let conn = after.connectivity();
    assert_eq!(conn.nets.len(), nets);
    let trunk_net = conn.net_index_for_endpoint(WireEndpoint::Junction(junction));
    assert_eq!(trunk_net, conn.net_index_for_endpoint(WireEndpoint::Junction(linked.new_end)));
}

/// A contact-style net label mid-way along the detached branch (away from the junction) is listed
/// on the separating side only, while a non-contact bus label at the junction does not prevent
/// separation.
#[test]
fn contact_label_on_branch_separates_and_bus_label_at_junction_makes_no_contact() {
    let (mut s, junction, branch) = tee();
    run(&mut s, net_labels::ADD, json!({"name":"TAP","style":"local","x_nm":p(5,2).x_nm,"y_nm":p(5,2).y_nm}));
    run(&mut s, net_labels::ADD, json!({"name":"D[0..3]","style":"bus","x_nm":p(5,0).x_nm,"y_nm":p(5,0).y_nm}));
    let project = s.project().unwrap();
    let tap = project.net_labels().iter().find(|l| l.name == "TAP").unwrap().id;
    let bus = project.net_labels().iter().find(|l| l.name == "D[0..3]").unwrap().id;
    let nets = project.connectivity().nets.len();

    let params = json!({"junction":format!("junction-{junction}"),"wire":branch,"expected_revision":s.revision()});
    let preview = s.inspect_junction(&params).unwrap().detach.unwrap();
    assert!(!preview.still_connected);
    assert!(preview.separates.interfaces.contains(&WireEndpoint::NetLabel(tap)));
    assert!(preview.separates.names.iter().any(|name| name == "net label TAP"), "{:?}", preview.separates.names);
    assert!(!preview.stays.interfaces.contains(&WireEndpoint::NetLabel(tap)));
    assert!(!preview.stays.interfaces.contains(&WireEndpoint::NetLabel(bus)));
    assert!(!preview.separates.interfaces.contains(&WireEndpoint::NetLabel(bus)));

    s.apply(DETACH_JUNCTION_BRANCH, &params).unwrap();
    let after = s.project().unwrap();
    let conn = after.connectivity();
    assert_eq!(conn.nets.len(), nets + 1);
    let branch_net = conn.net_index_for_endpoint(WireEndpoint::Junction(preview.new_end)).unwrap();
    let trunk_net = conn.net_index_for_endpoint(WireEndpoint::Junction(junction)).unwrap();
    assert_ne!(branch_net, trunk_net);
    assert_eq!(conn.net_index_for_endpoint(WireEndpoint::NetLabel(tap)), Some(branch_net));
}

/// Rewrite the saved resistor symbol in `documents` into a valid `pcbcraft-symbol/7` definition
/// whose pins `"1"` and `"2"` share a declared contact at `[-6.35 mm, 0]` while pin `"3"` sits
/// separately at `[+6.35 mm, 0]`.
fn with_shared_contact_symbol(project: Arc<Project>) -> Arc<Project> {
    let mut saved = persistence::encode_documents(project).unwrap();
    let (_, bytes) = saved.iter_mut().find(|(path, _)| path.starts_with("library/symbols/")).unwrap();
    let mut symbol: Value = serde_json::from_slice(bytes).unwrap();
    symbol["format"] = json!(crate::library::SYMBOL_FORMAT_V7);
    symbol["terminals"].as_array_mut().unwrap().push(json!({"id":"3","electrical_type":"passive"}));
    let pins = symbol["units"][0]["pins"].as_array_mut().unwrap();
    let shared_at = pins[0]["at_nm"].clone();
    let other_at = pins[1]["at_nm"].clone();
    pins[1]["at_nm"] = shared_at;
    pins.push(json!({"terminal":"3","at_nm":other_at}));
    *bytes = serde_json::to_vec(&symbol).unwrap();
    persistence::decode_documents(&saved).unwrap()
}

/// Assert that a preview `Side` carries the exact terminals, junctions and interfaces of one net
/// in the committed connectivity graph.
fn assert_side_matches_committed_net(project: &Project, side: &Side, net_index: usize) {
    let conn = project.connectivity();
    assert_eq!(side.terminals, conn.nets[net_index]);
    let mut junctions = Vec::new();
    let mut interfaces = Vec::new();
    for end in conn.endpoints(net_index) {
        match end {
            WireEndpoint::Terminal(_) => {}
            WireEndpoint::Junction(id) => junctions.push(id),
            other => interfaces.push(other),
        }
    }
    junctions.sort_unstable();
    interfaces.sort_unstable();
    assert_eq!(side.junctions, junctions);
    assert_eq!(side.interfaces, interfaces);
}

/// A version-7 symbol with two pins at one declared shared contact bridges wires attached to
/// those pins in the committed connectivity builder, so detaching one branch at the junction
/// leaves it connected. The preview must include symbol-declared shared contacts and match the
/// committed connectivity both when the shared contact bridges the detach and when only one pin
/// of the shared contact is wired.
#[test]
fn shared_symbol_contacts_keep_the_branch_connected_and_match_committed_connectivity() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"SharedContact"})).unwrap();
    run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":p(15,10).x_nm,"y_nm":p(15,10).y_nm}));
    let loaded = with_shared_contact_symbol(s.snapshot().unwrap());
    s.open_snapshot(loaded);

    let pins = s.project().unwrap().symbols()[0].terminals();
    let pin = |number: &str| *pins.iter().find(|t| t.number() == number).unwrap();
    let (pin1, pin2, pin3) = (pin("1"), pin("2"), pin("3"));
    let shared_at = s.project().unwrap().terminal_position(pin1).unwrap();
    let pin3_at = s.project().unwrap().terminal_position(pin3).unwrap();
    assert_eq!(s.project().unwrap().terminal_position(pin2), Some(shared_at));
    assert_ne!(shared_at, pin3_at);

    // Build a T-junction at (4, 0) with two branches to the symbol's shared contact: J–pin1 and J–pin2.
    run(&mut s, DRAW_WIRE, json!({"from":p(0,0),"to":p(8,0),"bends":[]}));
    let trunk = s.project().unwrap().wires()[0].id();
    run(
        &mut s,
        DRAW_WIRE,
        json!({
            "from":{"wire":trunk,"at":p(4,0)},
            "to":WireEndpoint::Terminal(pin1).inspect(),
            "bends":[Point { x_nm: p(4, 0).x_nm, y_nm: shared_at.y_nm }],
            "auto_heal":false,
        }),
    );
    let junction = s.project().unwrap().junctions().find(|(id, _)| s.project().unwrap().junction_degree(*id) == 3).unwrap().0;
    run(
        &mut s,
        DRAW_WIRE,
        json!({
            "from":{"junction":format!("junction-{junction}")},
            "to":WireEndpoint::Terminal(pin2).inspect(),
            "bends":[p(4,-4), Point { x_nm: shared_at.x_nm, y_nm: p(4, -4).y_nm }],
            "auto_heal":false,
        }),
    );

    // Confirm this schematic round-trips cleanly through persistence as a valid loaded project.
    let reloaded = persistence::decode_documents(&persistence::encode_documents(s.snapshot().unwrap()).unwrap()).unwrap();
    s.open_snapshot(reloaded);

    let project = s.project().unwrap();
    let nets_before = project.connectivity().nets.len();
    let wire_a = project
        .wires()
        .iter()
        .find(|w| w.endpoints.contains(&WireEndpoint::Junction(junction)) && w.endpoints.contains(&WireEndpoint::Terminal(pin1)))
        .unwrap()
        .id();
    let wire_b = project
        .wires()
        .iter()
        .find(|w| w.endpoints.contains(&WireEndpoint::Junction(junction)) && w.endpoints.contains(&WireEndpoint::Terminal(pin2)))
        .unwrap()
        .id();

    let params = json!({"junction":format!("junction-{junction}"),"wire":wire_a,"expected_revision":s.revision()});
    let preview = s.inspect_junction(&params).unwrap().detach.unwrap();
    assert!(preview.still_connected, "shared symbol contact keeps J–pin1 connected via pin2–J");
    assert_eq!(preview.stays, preview.separates);
    assert!(preview.stays.wires.contains(&wire_a));
    assert!(preview.stays.wires.contains(&wire_b));
    assert_eq!(preview.stays.terminals, vec![pin1, pin2]);

    s.apply(DETACH_JUNCTION_BRANCH, &params).unwrap();
    let after = s.project().unwrap();
    let conn = after.connectivity();
    assert_eq!(conn.nets.len(), nets_before);
    let stay_net = conn.net_index_for_endpoint(WireEndpoint::Junction(junction)).unwrap();
    let sep_net = conn.net_index_for_endpoint(WireEndpoint::Junction(preview.new_end)).unwrap();
    assert_eq!(stay_net, sep_net);
    assert_side_matches_committed_net(after, &preview.stays, stay_net);
    assert_side_matches_committed_net(after, &preview.separates, sep_net);
    assert_eq!(after.side_from(WireEndpoint::Junction(junction)), preview.stays);
    assert_eq!(after.side_from(WireEndpoint::Junction(preview.new_end)), preview.separates);

    // When only one pin of the shared contact is wired (and the other branch goes to pin 3),
    // detaching J–pin1 separates both shared-contact pins (pin1 and unwired pin2) from pin3.
    let mut s2 = Session::default();
    s2.apply("project.new", &json!({"name":"SharedContactOneWired"})).unwrap();
    run(&mut s2, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":p(15,10).x_nm,"y_nm":p(15,10).y_nm}));
    let loaded2 = with_shared_contact_symbol(s2.snapshot().unwrap());
    s2.open_snapshot(loaded2);
    let pins2 = s2.project().unwrap().symbols()[0].terminals();
    let p2 = |number: &str| *pins2.iter().find(|t| t.number() == number).unwrap();
    let (s2_pin1, s2_pin2, s2_pin3) = (p2("1"), p2("2"), p2("3"));
    let s2_shared = s2.project().unwrap().terminal_position(s2_pin1).unwrap();
    let s2_other = s2.project().unwrap().terminal_position(s2_pin3).unwrap();

    run(
        &mut s2,
        DRAW_WIRE,
        json!({"from":p(15,0),"to":WireEndpoint::Terminal(s2_pin1).inspect(),"bends":[Point { x_nm: s2_shared.x_nm, y_nm: 0 }],"auto_heal":false}),
    );
    let j2 = s2.project().unwrap().junctions().find(|(_, at)| *at == p(15, 0)).unwrap().0;
    run(
        &mut s2,
        DRAW_WIRE,
        json!({
            "from":{"junction":format!("junction-{j2}")},
            "to":WireEndpoint::Terminal(s2_pin3).inspect(),
            "bends":[Point { x_nm: s2_other.x_nm, y_nm: 0 }],
            "auto_heal":false,
        }),
    );
    let project2 = s2.project().unwrap();
    let nets2 = project2.connectivity().nets.len();
    let w1 = project2.wires().iter().find(|w| w.endpoints.contains(&WireEndpoint::Terminal(s2_pin1))).unwrap().id();
    let params2 = json!({"junction":format!("junction-{j2}"),"wire":w1,"expected_revision":s2.revision()});
    let preview2 = s2.inspect_junction(&params2).unwrap().detach.unwrap();
    assert!(!preview2.still_connected);
    assert_eq!(preview2.separates.terminals, vec![s2_pin1, s2_pin2]);
    assert_eq!(preview2.stays.terminals, vec![s2_pin3]);

    s2.apply(DETACH_JUNCTION_BRANCH, &params2).unwrap();
    let after2 = s2.project().unwrap();
    let conn2 = after2.connectivity();
    assert_eq!(conn2.nets.len(), nets2 + 1);
    let stay_net2 = conn2.net_index_for_endpoint(WireEndpoint::Junction(j2)).unwrap();
    let sep_net2 = conn2.net_index_for_endpoint(WireEndpoint::Junction(preview2.new_end)).unwrap();
    assert_ne!(stay_net2, sep_net2);
    assert_side_matches_committed_net(after2, &preview2.stays, stay_net2);
    assert_side_matches_committed_net(after2, &preview2.separates, sep_net2);
}

/// Symbol-declared shared contacts are scoped to each symbol placement: unrelated pins on two
/// different symbols sitting at the exact same sheet coordinate stay separate in both the preview
/// and committed connectivity.
#[test]
fn unrelated_coincident_symbol_pins_stay_separate_in_preview_and_committed_result() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"CoincidentSymbols"})).unwrap();
    let c1 = p(15, 10);
    run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":c1.x_nm,"y_nm":c1.y_nm}));
    let loaded = with_shared_contact_symbol(s.snapshot().unwrap());
    let r1_pins = loaded.symbols()[0].terminals();
    let r1_pin1_at = loaded.terminal_position(*r1_pins.iter().find(|t| t.number() == "1").unwrap()).unwrap();
    let r1_pin3_at = loaded.terminal_position(*r1_pins.iter().find(|t| t.number() == "3").unwrap()).unwrap();
    // Place R2 so its pin 3 sits at the exact same sheet coordinate as R1's shared pins 1 & 2.
    let c2 = Point { x_nm: r1_pin1_at.x_nm - (r1_pin3_at.x_nm - c1.x_nm), y_nm: c1.y_nm };
    run(&mut s, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":c2.x_nm,"y_nm":c2.y_nm,"connect_pins":false}));
    let loaded = with_shared_contact_symbol(s.snapshot().unwrap());
    s.open_snapshot(loaded);

    let project = s.project().unwrap();
    let r1 = &project.symbols()[0];
    let r2 = &project.symbols()[1];
    let r1_pin1 = r1.terminals().into_iter().find(|t| t.number() == "1").unwrap();
    let r1_pin2 = r1.terminals().into_iter().find(|t| t.number() == "2").unwrap();
    let r2_pin3 = r2.terminals().into_iter().find(|t| t.number() == "3").unwrap();
    let shared = project.terminal_position(r1_pin1).unwrap();
    // R1's shared contact (pins 1 & 2) and R2's pin 3 occupy the exact same sheet point,
    // but belong to different symbols and have no contact marker or wire between them.
    assert_eq!(project.terminal_position(r1_pin2), Some(shared));
    assert_eq!(project.terminal_position(r2_pin3), Some(shared));

    let j_at = Point { x_nm: shared.x_nm, y_nm: 0 };
    let right_x = shared.x_nm + p(4, 0).x_nm;
    let left_x = shared.x_nm - p(4, 0).x_nm;
    run(
        &mut s,
        DRAW_WIRE,
        json!({
            "from":j_at,
            "to":WireEndpoint::Terminal(r1_pin1).inspect(),
            "bends":[Point { x_nm: right_x, y_nm: 0 }, Point { x_nm: right_x, y_nm: shared.y_nm }],
            "auto_heal":false,
        }),
    );
    let junction = s.project().unwrap().junctions().find(|(_, at)| *at == j_at).unwrap().0;
    run(
        &mut s,
        DRAW_WIRE,
        json!({
            "from":{"junction":format!("junction-{junction}")},
            "to":WireEndpoint::Terminal(r2_pin3).inspect(),
            "bends":[Point { x_nm: left_x, y_nm: 0 }, Point { x_nm: left_x, y_nm: shared.y_nm }],
            "auto_heal":false,
        }),
    );

    let project = s.project().unwrap();
    let nets_before = project.connectivity().nets.len();
    let wire_r1 = project.wires().iter().find(|w| w.endpoints.contains(&WireEndpoint::Terminal(r1_pin1))).unwrap().id();
    let params = json!({"junction":format!("junction-{junction}"),"wire":wire_r1,"expected_revision":s.revision()});
    let preview = s.inspect_junction(&params).unwrap().detach.unwrap();
    assert!(!preview.still_connected, "coincident pins on different symbols must not bridge the detach");
    assert_eq!(preview.separates.terminals, vec![r1_pin1, r1_pin2]);
    assert_eq!(preview.stays.terminals, vec![r2_pin3]);

    s.apply(DETACH_JUNCTION_BRANCH, &params).unwrap();
    let after = s.project().unwrap();
    let conn = after.connectivity();
    assert_eq!(conn.nets.len(), nets_before + 1);
    let stay_net = conn.net_index_for_endpoint(WireEndpoint::Junction(junction)).unwrap();
    let sep_net = conn.net_index_for_endpoint(WireEndpoint::Junction(preview.new_end)).unwrap();
    assert_ne!(stay_net, sep_net);
    assert_side_matches_committed_net(after, &preview.stays, stay_net);
    assert_side_matches_committed_net(after, &preview.separates, sep_net);
}

/// Two units of one multi-unit part on this sheet repeat the same supply terminal. The committed
/// builder joins those appearances, so when both are wired to one junction, detaching one of
/// the wires leaves the branch connected through the other unit. The preview must say so and
/// list exactly the committed nets on both sides.
#[test]
fn a_terminal_repeated_across_units_keeps_the_branch_connected_like_the_committed_result() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"SharedSupply"})).unwrap();
    s.execute(
        "library.load_source",
        &json!({"source":"junction-fixture","documents":{
            "library.json":include_str!("../../../../../examples/native-parts/library.json"),
            "symbols/dual-amplifier.json":include_str!("../../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    )
    .unwrap();
    let definition = s.libraries.symbol("parts-demo", "dual-amplifier", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    run(
        &mut s,
        PLACE_SYMBOL,
        json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"unit":"a","x_nm":0,"y_nm":0}),
    );
    let part = s.project().unwrap().symbols()[0].component_id();
    run(&mut s, crate::PLACE_UNIT, json!({"component":part,"unit":"b","x_nm":p(20,0).x_nm,"y_nm":0}));

    let project = s.project().unwrap();
    let units = project.symbols();
    assert_eq!(units.len(), 2);
    // The supply terminal drawn on top of each unit, so a route from above reaches it directly.
    let top = |symbol: &crate::schematic::SymbolPlacement| {
        symbol
            .terminals()
            .into_iter()
            .filter(|t| t.number() == "3" || t.number() == "4")
            .min_by_key(|t| project.terminal_position(*t).map(|at| at.y_nm))
            .unwrap()
    };
    let (pin_a, pin_b) = (top(&units[0]), top(&units[1]));
    assert_eq!(pin_a.number(), pin_b.number());
    assert_ne!(pin_a, pin_b);
    let at_a = project.terminal_position(pin_a).unwrap();
    let at_b = project.terminal_position(pin_b).unwrap();
    assert_eq!(at_a.y_nm, at_b.y_nm);

    // A two-wire join J above the units with one wire down to each appearance of the terminal.
    let row = at_a.y_nm - p(0, 4).y_nm;
    let j_at = Point { x_nm: (at_a.x_nm + at_b.x_nm) / 2, y_nm: row };
    run(
        &mut s,
        DRAW_WIRE,
        json!({"from":j_at,"to":WireEndpoint::Terminal(pin_a).inspect(),"bends":[Point { x_nm: at_a.x_nm, y_nm: row }],"auto_heal":false}),
    );
    let junction = s.project().unwrap().junctions().find(|(_, at)| *at == j_at).unwrap().0;
    run(
        &mut s,
        DRAW_WIRE,
        json!({
            "from":{"junction":format!("junction-{junction}")},
            "to":WireEndpoint::Terminal(pin_b).inspect(),
            "bends":[Point { x_nm: at_b.x_nm, y_nm: row }],
            "auto_heal":false,
        }),
    );

    let project = s.project().unwrap();
    assert_eq!(project.junction_degree(junction), 2);
    let nets_before = project.connectivity().nets.len();
    let wire_a = project.wires().iter().find(|w| w.endpoints.contains(&WireEndpoint::Terminal(pin_a))).unwrap().id();
    let wire_b = project.wires().iter().find(|w| w.endpoints.contains(&WireEndpoint::Terminal(pin_b))).unwrap().id();
    let params = json!({"junction":format!("junction-{junction}"),"wire":wire_a,"expected_revision":s.revision()});
    let preview = s.inspect_junction(&params).unwrap().detach.unwrap();
    assert!(preview.still_connected, "the repeated terminal keeps J–unit A connected through unit B");
    assert_eq!(preview.stays, preview.separates);
    assert!(preview.stays.wires.contains(&wire_a));
    assert!(preview.stays.wires.contains(&wire_b));
    let mut both = vec![pin_a, pin_b];
    both.sort_unstable();
    assert_eq!(preview.stays.terminals, both);

    s.apply(DETACH_JUNCTION_BRANCH, &params).unwrap();
    let after = s.project().unwrap();
    let conn = after.connectivity();
    assert_eq!(conn.nets.len(), nets_before);
    let stay_net = conn.net_index_for_endpoint(WireEndpoint::Junction(junction)).unwrap();
    let sep_net = conn.net_index_for_endpoint(WireEndpoint::Junction(preview.new_end)).unwrap();
    assert_eq!(stay_net, sep_net);
    assert_side_matches_committed_net(after, &preview.stays, stay_net);
    assert_side_matches_committed_net(after, &preview.separates, sep_net);
}

/// When a multi-unit part's units sit on different sheets and the other sheet bridges two
/// repeated supply terminals, detaching a branch on the first sheet leaves it connected through
/// the second sheet. The preview must report `still_connected = true` and match committed
/// connectivity on the inspected sheet, while keeping the unwired second-sheet case separate.
#[test]
fn cross_sheet_unit_aliases_keep_the_branch_connected_like_the_committed_result() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"CrossSheetAlias"})).unwrap();
    s.execute(
        "library.load_source",
        &json!({"source":"junction-fixture","documents":{
            "library.json":include_str!("../../../../../examples/native-parts/library.json"),
            "symbols/dual-amplifier.json":include_str!("../../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    )
    .unwrap();
    let definition = s.libraries.symbol("parts-demo", "dual-amplifier", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    run(
        &mut s,
        PLACE_SYMBOL,
        json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,"definition_digest":digest,"unit":"a","x_nm":0,"y_nm":0}),
    );
    let part = s.project().unwrap().symbols()[0].component_id();
    run(&mut s, crate::sheets::CREATE_SHEET, json!({"name":"Second"}));
    let sheet1 = s.project().unwrap().sheets().next().unwrap().target;
    let sheet2 = s.project().unwrap().sheets().nth(1).unwrap().target;
    run(&mut s, crate::PLACE_UNIT, json!({"sheet":sheet2.id(),"component":part,"unit":"b","x_nm":0,"y_nm":0}));

    let s1 = s.project().unwrap().for_sheet(sheet1).unwrap();
    let pin = |project: &Project, number: &str| project.symbols()[0].terminals().into_iter().find(|t| t.number() == number).unwrap();
    let (u1a_pin3, u1a_pin4) = (pin(&s1, "3"), pin(&s1, "4"));
    let (at_a3, at_a4) = (s1.terminal_position(u1a_pin3).unwrap(), s1.terminal_position(u1a_pin4).unwrap());
    let j_at = p(-8, 0);
    run(
        &mut s,
        DRAW_WIRE,
        json!({
            "sheet":sheet1.id(),
            "from":j_at,
            "to":WireEndpoint::Terminal(u1a_pin3).inspect(),
            "bends":[Point { x_nm: j_at.x_nm, y_nm: at_a3.y_nm }],
            "auto_heal":false,
        }),
    );
    let junction = s.project().unwrap().for_sheet(sheet1).unwrap().junctions().find(|(_, at)| *at == j_at).unwrap().0;
    run(
        &mut s,
        DRAW_WIRE,
        json!({
            "sheet":sheet1.id(),
            "from":{"junction":format!("junction-{junction}")},
            "to":WireEndpoint::Terminal(u1a_pin4).inspect(),
            "bends":[Point { x_nm: j_at.x_nm, y_nm: at_a4.y_nm }],
            "auto_heal":false,
        }),
    );

    let s1 = s.project().unwrap().for_sheet(sheet1).unwrap();
    let branch = s1.wires().iter().find(|w| w.endpoints.contains(&WireEndpoint::Terminal(u1a_pin3))).unwrap().id();
    let trunk = s1.wires().iter().find(|w| w.endpoints.contains(&WireEndpoint::Terminal(u1a_pin4))).unwrap().id();
    let inspect_params = |rev: u64| json!({"sheet":sheet1.id(),"junction":format!("junction-{junction}"),"wire":branch,"expected_revision":rev});

    // Before sheet 2 bridges U1B.3 and U1B.4, detaching the branch separates U1A.3 from U1A.4.
    let before_bridge = s.inspect_junction(&inspect_params(s.revision())).unwrap().detach.unwrap();
    assert!(!before_bridge.still_connected);
    assert_eq!(before_bridge.separates.terminals, vec![u1a_pin3]);
    assert_eq!(before_bridge.stays.terminals, vec![u1a_pin4]);
    assert!(before_bridge.separates.interfaces.is_empty());

    // Bridge U1B.3 and U1B.4 on sheet 2 so the two pins stay joined across sheets.
    let s2 = s.project().unwrap().for_sheet(sheet2).unwrap();
    let (u1b_pin3, u1b_pin4) = (pin(&s2, "3"), pin(&s2, "4"));
    let (at_b3, at_b4) = (s2.terminal_position(u1b_pin3).unwrap(), s2.terminal_position(u1b_pin4).unwrap());
    run(
        &mut s,
        DRAW_WIRE,
        json!({
            "sheet":sheet2.id(),
            "from":WireEndpoint::Terminal(u1b_pin3).inspect(),
            "to":WireEndpoint::Terminal(u1b_pin4).inspect(),
            "bends":[Point { x_nm: j_at.x_nm, y_nm: at_b3.y_nm }, Point { x_nm: j_at.x_nm, y_nm: at_b4.y_nm }],
            "auto_heal":false,
        }),
    );

    let nets_before = s.project().unwrap().for_sheet(sheet1).unwrap().connectivity().nets.len();
    let params = inspect_params(s.revision());
    let preview = s.inspect_junction(&params).unwrap().detach.unwrap();
    assert!(preview.still_connected, "unit B on sheet 2 bridges U1A.3 to U1A.4 across sheets");
    assert_eq!(preview.stays, preview.separates);
    assert_eq!(preview.stays.wires.len(), 2);
    assert!(preview.stays.wires.contains(&branch));
    assert!(preview.stays.wires.contains(&trunk));
    let mut sheet1_pins = vec![u1a_pin3, u1a_pin4];
    sheet1_pins.sort_unstable();
    assert_eq!(preview.stays.terminals, sheet1_pins);

    s.apply(DETACH_JUNCTION_BRANCH, &params).unwrap();
    let after = s.project().unwrap().for_sheet(sheet1).unwrap();
    let conn = after.connectivity();
    assert_eq!(conn.nets.len(), nets_before);
    let stay_net = conn.net_index_for_endpoint(WireEndpoint::Junction(junction)).unwrap();
    let sep_net = conn.net_index_for_endpoint(WireEndpoint::Junction(preview.new_end)).unwrap();
    assert_eq!(stay_net, sep_net);
    assert_side_matches_committed_net(&after, &preview.stays, stay_net);
    assert_side_matches_committed_net(&after, &preview.separates, sep_net);
    assert_eq!(after.side_from(WireEndpoint::Junction(junction)), preview.stays);
    assert_eq!(after.side_from(WireEndpoint::Junction(preview.new_end)), preview.separates);
    let whole = after.electrical_connectivity();
    assert_eq!(whole.net_index_for(u1a_pin3), whole.net_index_for(u1a_pin4));
    assert_eq!(whole.net_index_for(u1a_pin3), whole.net_index_for(u1b_pin3));
    assert_eq!(whole.net_index_for(u1a_pin3), whole.net_index_for(u1b_pin4));
}
