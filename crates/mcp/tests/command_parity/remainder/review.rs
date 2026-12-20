use super::{Cases, FreshIds, Pair, Value, boards, check_edit, exact, execute, json, project, seed};

/// Compare the entire review except its per-session capability and (for board updates)
/// fresh source-capture ID. Return the original capabilities for subsequent requests.
fn previews(pair: &mut Pair, before: &Value, command: &str, params: &Value, field: &str, capture: bool) -> [Value; 2] {
    let [a, b] = execute(pair, command, [params, params]);
    let canonical = |report: &Value| {
        let mut ids = FreshIds::new(before);
        ids.bind(&report[field]["plan_token"]);
        if capture {
            ids.bind(&report[field]["source"]["capture_id"]);
        }
        ids.canonical(report)
    };
    assert_eq!(canonical(&a), canonical(&b), "{command} review payload");
    assert_eq!(a["revision"], before["revision"]);
    assert_eq!(a[field]["can_apply"], true);
    assert_ne!(a[field]["plan_token"], b[field]["plan_token"]);
    let (headless, live) = pair.call("project.inspect", json!({}));
    for (state, report) in [headless.unwrap(), live.unwrap()].into_iter().zip([&a, &b]) {
        let mut state = state;
        if capture {
            assert_eq!(state.as_object_mut().unwrap().remove(field).unwrap()["plan_token"], report[field]["plan_token"]);
        }
        assert_eq!(state, *before, "preview authored an edit");
    }
    [a[field]["plan_token"].clone(), b[field]["plan_token"].clone()]
}

/// A real cancel consumes each side's own capability without changing the document.
fn cancel(cases: &mut Cases, pair: &mut Pair, before: &Value, command: &'static str, tokens: [Value; 2]) {
    let [a, b] = tokens.map(|token| json!({"plan_token":token}));
    assert_eq!(execute(pair, command, [&a, &b]), [before.clone(), before.clone()]);
    assert_eq!(pair.inspect(), *before);
    for params in [a, b] {
        let (headless, live) = pair.call("engine.execute", json!({"command":command,"params":params}));
        assert_eq!(headless.unwrap_err().code(), "unavailable", "headless accepted a canceled capability");
        assert_eq!(live.unwrap_err().code(), "unavailable", "live accepted a canceled capability");
    }
    cases.record(command);
}

/// Preview a real layer-topology change and revoke each adapter's own setup capability.
fn board_setup(cases: &mut Cases) {
    let mut s = project(true);
    seed(&mut s, "pcb.initialize_board_setup", json!({"copper_layers":4}));
    let setup = s.project().unwrap().board_setup().unwrap().with_copper_count(2).unwrap();
    let mut pair = Pair::open(&s);
    let before = pair.inspect();
    let params = json!({"setup":setup,"expected_revision":before["revision"]});
    let tokens = previews(&mut pair, &before, "pcb.preview_board_setup", &params, "board_setup_preview", false);
    cases.record("pcb.preview_board_setup");
    cancel(cases, &mut pair, &before, "pcb.cancel_board_setup_preview", tokens);
}

/// Preview a nonempty update, cancel it, review again and accept exactly the newly issued plan.
fn board_update(cases: &mut Cases) {
    let mut s = project(true);
    let placed = seed(&mut s, "schematic.place_resistor", json!({"x_nm":0,"y_nm":0}));
    let component = &placed["project"]["components"][0]["id"];
    let package = s.project().unwrap().footprint_catalog().into_iter().find(|definition| definition.id == "resistor-0402").unwrap();
    seed(
        &mut s,
        "pcb.assign_footprint",
        json!({"component":component,"library":package.library,"definition":package.id,"definition_revision":package.revision,"mapping":{"1":"1","2":"2"}}),
    );
    let mut pair = Pair::open(&s);
    let before = pair.inspect();
    let revision = &before["revision"];
    let params = json!({"expected_revision":revision});
    let tokens = previews(&mut pair, &before, "pcb.preview_update", &params, "board_update_preview", true);
    cases.record("pcb.preview_update");
    cancel(cases, &mut pair, &before, "pcb.cancel_update", tokens);
    let [a, b] = previews(&mut pair, &before, "pcb.preview_update", &params, "board_update_preview", true)
        .map(|token| json!({"plan_token":token,"expected_revision":revision}));
    let reply = execute(&mut pair, "pcb.apply_update", [&a, &b]);
    let applied = check_edit(&mut pair, &before, "pcb.apply_update", reply, |before, after| {
        let mut ids = FreshIds::new(before);
        ids.bind(&after["project"]["board"]["accepted_baseline"]["source"]["capture_id"]);
        ids.canonical(after)
    });
    assert_eq!(applied["project"]["board"]["accepted_baseline"]["component_count"], 1);
    assert!(applied["board_update_preview"].is_null());
    cases.record("pcb.apply_update");
}

/// Review and adopt the same immutable profile revision, using each query's own acceptance.
fn assembly(cases: &mut Cases) {
    let s = boards::profile_fixture();
    let board = s.project().unwrap().board_target().unwrap().board;
    let mut pair = Pair::open(&s);
    let before = pair.inspect();
    let params = json!({"board":board,"expected_revision":before["revision"],"profile":boards::PROFILE,"revision":1});
    let [a, b] = execute(&mut pair, "pcb.preview_assembly_profile", [&params, &params]);
    assert_eq!(a, b);
    assert_eq!(a["acceptance"].as_str().unwrap().len(), 64);
    assert_eq!(pair.inspect(), before);
    cases.record("pcb.preview_assembly_profile");
    let [a, b] = [a, b].map(|report| {
        let mut request = params.clone();
        request["acceptance"] = report["acceptance"].clone();
        request
    });
    let reply = execute(&mut pair, "pcb.adopt_assembly_profile", [&a, &b]);
    let adopted = check_edit(&mut pair, &before, "pcb.adopt_assembly_profile", reply, exact);
    assert_eq!(adopted["project"]["boards"][0]["assembly_profiles"], json!([{"profile":boards::PROFILE,"revision":1}]));
    cases.record("pcb.adopt_assembly_profile");
}

/// These three reviews run in the ordinary session dispatcher, with no fake authority.
pub(super) fn run(cases: &mut Cases) {
    board_setup(cases);
    board_update(cases);
    assembly(cases);
}
