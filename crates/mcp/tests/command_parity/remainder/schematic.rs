use super::{Cases, FreshIds, Session, Value, exact, json, project, seed};

/// Command-generated geometry is on the schematic grid.
fn at(x: i64, y: i64) -> Value {
    use pcbcraft_engine::schematic::GRID_NM;
    json!({"x_nm":x*GRID_NM,"y_nm":y*GRID_NM})
}

/// Draw an orthogonal free wire and reuse its endpoint handles in actual edits.
fn wires(cases: &mut Cases) {
    let mut s = project(false);
    let draw = json!({"from":at(0,0),"to":at(10,10),"bends":[at(10,0)],"expected_revision":null});
    cases.edit(&s, "schematic.draw_wire", draw.clone(), exact);
    let state = seed(&mut s, "schematic.draw_wire", draw);
    let wire = &state["project"]["schematic"]["wires"][0]["id"];
    let junction = s.project().unwrap().wires()[0].endpoints()[1].inspect()["junction"].clone();
    for (id, params) in [
        ("schematic.slice_wire", json!({"wire":wire,"at":at(4,0),"expected_revision":null})),
        ("schematic.break_wire", json!({"wire":wire,"at":at(4,0),"expected_revision":null})),
        ("schematic.delete_wire_segment", json!({"wire":wire,"at":at(5,0),"expected_revision":null})),
        ("schematic.move_wire_segment", json!({"wire":wire,"at":at(10,5),"to":at(14,5),"expected_revision":null})),
        ("schematic.move_wire_corner", json!({"wire":wire,"at":at(10,0),"to":at(6,4),"expected_revision":null})),
        ("schematic.move_junction", json!({"junction":junction,"to":at(12,13),"expected_revision":null})),
    ] {
        cases.edit(&s, id, params, exact);
    }
    seed(&mut s, "schematic.draw_wire", json!({"from":at(20,14),"to":at(20,22),"bends":[]}));
    let target = s.project().unwrap().wires()[1].endpoints()[0].inspect();
    cases.edit(&s, "schematic.attach_junction", json!({"junction":junction,"to":target,"expected_revision":null}), exact);

    let mut s = project(false);
    let state = seed(&mut s, "schematic.draw_wire", json!({"from":at(16,0),"to":at(12,18),"bends":[at(16,6),at(0,6),at(0,10),at(12,10)]}));
    seed(&mut s, "schematic.slice_wire", json!({"wire":state["project"]["schematic"]["wires"][0]["id"],"at":at(0,6)}));
    let wire = s.project().unwrap().wires()[1].id();
    seed(&mut s, "schematic.move_wire_segment", json!({"wire":wire,"at":at(0,8),"to":at(16,8),"auto_heal":false}));
    let after = cases.edit(&s, "schematic.heal_wires", json!({"items":{"symbols":[],"wires":[wire]},"expected_revision":null}), exact);
    assert_eq!(after["project"]["schematic"]["wires"].as_array().unwrap().len(), 1);
}

/// Normalize one newly created sheet and its occurrence, keeping all parent links and
/// the shared circuit use. Occurrences are sorted by definition after UUID substitution.
fn new_sheet(before: &Value, after: &Value) -> Value {
    let p = &after["project"];
    let sheet = &p["sheets"][1]["id"];
    let occurrence = p["sheet_instances"]["sheet_occurrences"].as_array().unwrap().iter().find(|record| record["definition"] == *sheet).unwrap();
    let mut ids = FreshIds::new(before);
    ids.bind(sheet);
    ids.bind(&occurrence["id"]);
    let mut result = ids.canonical(after);
    result["project"]["sheet_instances"]["sheet_occurrences"]
        .as_array_mut()
        .unwrap()
        .sort_by_key(|record| record["definition"].as_str().unwrap().to_owned());
    result
}

/// Create separate roots, parent a child, and author each label kind on the proper sheet.
fn hierarchy(cases: &mut Cases) {
    let mut s = project(false);
    cases.edit(&s, "sheet.create", json!({"name":"Independent sheet","expected_revision":null}), new_sheet);
    cases.edit(&s, "schematic.create_sheet", json!({"name":"Child","x_nm":0,"y_nm":0,"expected_revision":null}), new_sheet);
    cases.edit(
        &s,
        "schematic.place_net_label",
        json!({"style":"local","name":"SENSE","x_nm":0,"y_nm":0,"expected_revision":null}),
        |before, after| {
            let mut ids = FreshIds::new(before);
            ids.bind(&after["project"]["net_registry"]["records"][0]["id"]);
            ids.canonical(after)
        },
    );
    let state = seed(&mut s, "sheet.create", json!({"name":"Unparented"}));
    let parent = &state["project"]["sheets"][0]["id"];
    let child = &state["project"]["sheets"][1]["id"];
    let placement = json!({"sheet":parent,"child":child,"x_nm":0,"y_nm":0,"expected_revision":null});
    cases.edit(&s, "schematic.place_sheet", placement.clone(), exact);
    seed(&mut s, "schematic.place_sheet", placement);
    cases.edit(
        &s,
        "schematic.add_hierarchical_label",
        json!({"sheet":child,"name":"IN","direction":"input","x_nm":0,"y_nm":0,"expected_revision":null}),
        |before, after| {
            let mut ids = FreshIds::new(before);
            ids.bind(&after["project"]["net_registry"]["records"][0]["id"]);
            ids.canonical(after)
        },
    );
}

/// Compare a real paste produced by the shared clipboard writer, not hand-built clipboard JSON.
fn paste(cases: &mut Cases) {
    let mut s = project(false);
    let placed = seed(&mut s, "schematic.place_resistor", json!({"x_nm":0,"y_nm":0}));
    let symbol = &placed["project"]["schematic"]["symbols"][0]["id"];
    let clipboard = seed(&mut s, "schematic.copy", json!({"items":{"symbols":[symbol],"wires":[]}}));
    cases.edit(&s, "schematic.paste", json!({"text":clipboard["clipboard"],"x_nm":25_400_000,"y_nm":0,"expected_revision":null}), exact);
}

/// Promote a real pre-numbering circuit, then resolve a branched modern net independently.
fn nets(cases: &mut Cases) {
    let mut s = project(false);
    for index in 0..6 {
        seed(&mut s, "schematic.place_resistor", json!({"x_nm":index*25_400_000,"y_nm":0}));
    }
    let connection = |a, b| json!({"from":{"symbol":format!("symbol-{a}"),"terminal":"1"},"to":{"symbol":format!("symbol-{b}"),"terminal":"1"},"expected_revision":null});
    let normalize_single_net = |before: &Value, after: &Value| {
        let mut ids = FreshIds::new(before);
        ids.bind(&after["project"]["net_registry"]["records"][0]["id"]);
        ids.canonical(after)
    };
    cases.edit(&s, "schematic.connect_pins", connection(2, 3), normalize_single_net);

    // The existing two-resistor migration fixture predates eager net numbering.
    let legacy = pcbcraft_engine::persistence::decode(include_bytes!("../../../../app/tests/fixtures/two-resistors.pc")).unwrap();
    let mut legacy_session = Session::default();
    legacy_session.open_snapshot(std::sync::Arc::new(legacy.with_board_folders(".").unwrap().with_sheet_occurrences().unwrap()));
    cases.edit(
        &legacy_session,
        "nets.promote",
        json!({"anchor":{"symbol":"symbol-2","terminal":"2"},"expected_revision":null}),
        normalize_single_net,
    );

    let state = seed(&mut s, "schematic.connect_pins", connection(2, 3));
    let source = &state["project"]["net_registry"]["records"][0]["id"];
    for (a, b) in [(2, 4), (4, 5), (2, 6), (6, 7)] {
        seed(&mut s, "schematic.connect_pins", connection(a, b));
    }
    let state = seed(&mut s, "schematic.delete_items", json!({"items":{"symbols":["symbol-2","symbol-3"],"wires":[]}}));
    let registry = &state["project"]["net_registry"];
    let branch = registry["nets"].as_array().unwrap().iter().find(|net| net["anchor"]["object"] == 4).unwrap();
    let resolved =
        cases.edit(&s, "nets.resolve_ambiguity", json!({"net":source,"anchor":branch["anchor"],"expected_revision":null}), |before, after| {
            let retired = after["project"]["net_registry"]["records"].as_array().unwrap().iter().find(|record| record["id"] == branch["id"]).unwrap();
            assert_eq!(retired["state"]["kind"], "retired");
            let mut ids = FreshIds::new(before);
            ids.bind(&retired["state"]["snapshot"]["capture_id"]);
            ids.canonical(after)
        });
    let active = resolved["project"]["net_registry"]["records"].as_array().unwrap().iter().find(|record| record["id"] == *source).unwrap();
    assert_eq!(active["state"]["kind"], "active");
}

/// Run the independent schematic and net fixtures.
pub(super) fn run(cases: &mut Cases) {
    wires(cases);
    hierarchy(cases);
    paste(cases);
    nets(cases);
}
