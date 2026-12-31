use super::*;
use crate::{CONNECT_PINS, DRAW_WIRE, PLACE_SYMBOL, ROTATE_SYMBOL, no_connect, persistence::encode_documents};

/// Run one edit at the current revision.
fn run(s: &mut Session, command: &str, mut params: Value) -> Value {
    params["expected_revision"] = json!(s.revision());
    s.execute(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"))
}

/// A 40-pin part with pins 1 to 20 down its left side and 21 to 40 down its right. Pins are
/// named P1 to P38; 39 and 40 are both GND, and P5 to P8 carry one pin type each.
fn controller() -> (Session, String) {
    let mut s = Session::default();
    s.execute("project.new", &json!({})).unwrap();
    let kind = |pin: usize| match pin {
        5 => "input",
        6 => "output",
        7 => "bidirectional",
        8 => "tri_state",
        _ => "passive",
    };
    let name = |pin: usize| if pin > 38 { "GND".to_owned() } else { format!("P{pin}") };
    let terminals: Vec<_> = (1..=40).map(|pin| json!({"id":pin.to_string(),"name":name(pin),"electrical_type":kind(pin)})).collect();
    let pins: Vec<_> = (1..=40_i64)
        .map(|pin| {
            let (x, orientation) = if pin <= 20 { (-6 * GRID_NM, "right") } else { (6 * GRID_NM, "left") };
            json!({"terminal":pin.to_string(),"at_nm":[x, ((pin - 1) % 20 - 10) * GRID_NM],"appearance":{"orientation":orientation,"length_nm":2 * GRID_NM,
                "style":"line","show_name":true,"show_number":true,"name_height_nm":800_000,"number_height_nm":800_000}})
        })
        .collect();
    let symbol = json!({"format":"pcbcraft-symbol/1","id":"controller","revision":1,"name":"Controller","reference_prefix":"U","default_value":"MCU",
        "terminals":terminals,"units":[{"id":"main","drawing":[{"type":"rect","min_nm":[-4 * GRID_NM, -11 * GRID_NM],"max_nm":[4 * GRID_NM, 10 * GRID_NM]}],"pins":pins}]});
    let library = json!({"format":"pcbcraft-library/1","id":"lab","name":"Lab","license":"MIT OR Apache-2.0"});
    s.execute(
        crate::library::sources::LOAD,
        &json!({"source":"lab","documents":{"library.json":library.to_string(),"symbols/controller.json":symbol.to_string()}}),
    )
    .unwrap();
    let digest = crate::library::sources::symbol_digest(&s.libraries().latest_symbol("lab", "controller").unwrap()).unwrap();
    let place = json!({"library":"lab","definition":"controller","definition_revision":1,"definition_digest":digest,"x_nm":0,"y_nm":0});
    run(&mut s, PLACE_SYMBOL, place);
    let id = s.project().unwrap().symbols()[0].id();
    (s, id)
}

fn pin(s: &Session, number: &str) -> (Terminal, Point) {
    let symbol = &s.project().unwrap().symbols()[0];
    let index = symbol.unit_definition().pin_index(number).unwrap();
    (symbol.terminals()[index], symbol.pins()[index])
}

/// The authored names of the net on one pin.
fn names(s: &Session, number: &str) -> Vec<String> {
    let graph = s.project().unwrap().borrowed_electrical_connectivity();
    graph.net_index_for(pin(s, number).0).map(|net| graph.net_names(net).to_vec()).unwrap_or_default()
}

fn skipped(report: &Value) -> Vec<(&str, &str)> {
    report["skipped"].as_array().unwrap().iter().map(|entry| (entry["pin"].as_str().unwrap(), entry["reason"].as_str().unwrap())).collect()
}

/// The accepted case of #1416: 36 wires and labels on grid, facing outward, with the repeated
/// name reported by a dry run that edits nothing, and one undo step.
#[test]
fn a_controller_with_four_connected_pins_gets_36_labels_in_one_undo_step() {
    let (mut s, id) = controller();
    for (from, to) in [("1", "2"), ("3", "4")] {
        run(&mut s, CONNECT_PINS, json!({"from":{"symbol":id,"terminal":from},"to":{"symbol":id,"terminal":to}}));
    }
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let params = json!({"symbol":id,"style":"local"});
    let mut preview = params.clone();
    preview["dry_run"] = json!(true);
    let planned = run(&mut s, LABEL_PINS, preview);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!((&planned["dry_run"], &planned["revision"]), (&json!(true), &json!(revision)));
    assert_eq!(planned["pin_labels"]["repeated"], json!([{"name":"GND","pins":["39", "40"]}]));
    assert_eq!(skipped(&planned["pin_labels"]), [("1", "connected"), ("2", "connected"), ("3", "connected"), ("4", "connected")]);

    let applied = run(&mut s, LABEL_PINS, params);
    assert_eq!(s.revision(), applied["revision"].as_u64().unwrap());
    let labels = applied["pin_labels"]["labels"].as_array().unwrap();
    assert_eq!(labels.len(), 36);
    for (applied, planned) in labels.iter().zip(planned["pin_labels"]["labels"].as_array().unwrap()) {
        for key in ["pin", "name", "at", "rotation"] {
            assert_eq!(applied[key], planned[key]);
        }
        assert!(planned["label"].is_null() && planned["wire"].is_null());
    }
    let project = s.project().unwrap();
    assert_eq!((project.net_labels().len(), project.wires().len()), (36, 38));
    for entry in labels {
        let number = entry["pin"].as_str().unwrap();
        let label = project.net_labels().iter().find(|label| entry["label"] == label.object_id()).unwrap();
        assert!(project.wires().iter().any(|wire| entry["wire"] == wire.id()));
        let left = number.parse::<u32>().unwrap() <= 20;
        let from = pin(&s, number).1;
        assert_eq!(label.at, Point { x_nm: from.x_nm + if left { -2 * GRID_NM } else { 2 * GRID_NM }, ..from });
        assert_eq!(label.rotation, if left { 180 } else { 0 });
        assert!(label.at.x_nm % GRID_NM == 0 && label.at.y_nm % GRID_NM == 0);
        assert_eq!(names(&s, number), [entry["name"].as_str().unwrap()]);
    }
    let graph = project.borrowed_electrical_connectivity();
    assert_eq!(graph.net_index_for(pin(&s, "39").0), graph.net_index_for(pin(&s, "40").0), "equal names join");
    assert_ne!(graph.net_index_for(pin(&s, "5").0), graph.net_index_for(pin(&s, "6").0));
    s.apply("edit.undo", &json!({})).unwrap();
    let undone = s.project().unwrap();
    assert_eq!((undone.net_labels(), undone.wires(), undone.symbols()), (before.net_labels(), before.wires(), before.symbols()));
}

/// Given names, a prefix and a suffix apply to the listed pins only. A name that is already on
/// the sheet is reported, and a global name on another sheet only for global labels.
#[test]
fn given_names_and_existing_names_are_reported() {
    let (mut s, id) = controller();
    run(&mut s, net_labels::ADD, json!({"name":"X_SDA_1","style":"local","x_nm":50 * GRID_NM,"y_nm":0}));
    run(&mut s, crate::sheets::CREATE_SHEET, json!({"name":"Second"}));
    let sheets: Vec<_> = s.project().unwrap().sheets().map(|sheet| sheet.target.id()).collect();
    run(&mut s, net_labels::ADD, json!({"sheet":sheets[1],"name":"X_P10_1","style":"global","x_nm":0,"y_nm":0}));
    let mut params = json!({"sheet":sheets[0],"symbol":id,"pins":[{"pin":"9","name":"SDA"},{"pin":"10"}],"prefix":"X_","suffix":"_1","style":"local","dry_run":true});
    let report = run(&mut s, LABEL_PINS, params.clone());
    let named: Vec<_> = report["pin_labels"]["labels"].as_array().unwrap().iter().map(|label| label["name"].as_str().unwrap()).collect();
    assert_eq!(named, ["X_SDA_1", "X_P10_1"]);
    assert_eq!(report["pin_labels"]["existing"], json!(["X_SDA_1"]));
    params["style"] = json!("global");
    assert_eq!(run(&mut s, LABEL_PINS, params)["pin_labels"]["existing"], json!(["X_P10_1", "X_SDA_1"]));
}

/// No-connect pins and pins whose wire or label would touch other objects are left alone, so a
/// label never connects more than its own pin.
#[test]
fn pins_that_cannot_be_labelled_safely_are_skipped() {
    let (mut s, id) = controller();
    let target = s.project().unwrap().no_connect_target(pin(&s, "9").0).unwrap();
    run(&mut s, no_connect::SET, json!({"target":target,"marked":true}));
    // A wire across pin 12's label position, and one that only crosses pin 14's wire.
    let (twelve, fourteen) = (pin(&s, "12").1, pin(&s, "14").1);
    let wire = |from: Point, to: Point| json!({"from":from,"to":to,"bends":[]});
    let across = |at: Point, dx: i64| {
        wire(Point { x_nm: at.x_nm + dx, y_nm: at.y_nm - GRID_NM / 2 }, Point { x_nm: at.x_nm + dx, y_nm: at.y_nm + GRID_NM / 2 })
    };
    run(&mut s, DRAW_WIRE, across(twelve, -2 * GRID_NM));
    run(&mut s, DRAW_WIRE, across(fourteen, -GRID_NM));
    let pins: Vec<_> = ["9", "12", "14"].iter().map(|pin| json!({"pin":pin})).collect();
    let report = run(&mut s, LABEL_PINS, json!({"symbol":id,"pins":pins,"style":"local"}));
    assert_eq!(skipped(&report["pin_labels"]), [("9", "no_connect"), ("12", "blocked")]);
    assert_eq!(names(&s, "14"), ["P14"]);
    // Labelling the same pins again finds nothing to do.
    let revision = s.revision();
    let report = run(&mut s, LABEL_PINS, json!({"symbol":id,"pins":pins,"style":"local"}));
    assert_eq!(skipped(&report["pin_labels"]), [("9", "no_connect"), ("12", "blocked"), ("14", "connected")]);
    assert_eq!(s.revision(), revision);
}

/// Hierarchical labels take their direction from the pin type and face away from the body at
/// every rotation; length 0 places a net label on the pin itself.
#[test]
fn hierarchical_and_zero_length_labels_connect_their_pins() {
    for turns in 0..4 {
        let (mut s, id) = controller();
        for _ in 0..turns {
            run(&mut s, ROTATE_SYMBOL, json!({"symbol":id}));
        }
        let pins: Vec<_> = (5..=8).map(|pin| json!({"pin":pin.to_string()})).collect();
        let report = run(&mut s, LABEL_PINS, json!({"symbol":id,"pins":pins,"style":"hierarchical","length_nm":GRID_NM}));
        let directions: Vec<_> = report["pin_labels"]["labels"].as_array().unwrap().iter().map(|label| label["direction"].clone()).collect();
        assert_eq!(directions, ["input", "output", "bidirectional", "tri_state"]);
        for (label, number) in s.project().unwrap().hierarchical_labels().iter().zip(["5", "6", "7", "8"]) {
            let from = pin(&s, number).1;
            let step = |nm: i64| nm.signum();
            let expected = match (step(label.at.x_nm - from.x_nm), step(label.at.y_nm - from.y_nm)) {
                (1, 0) => PinOrientation::Right,
                (-1, 0) => PinOrientation::Left,
                (0, -1) => PinOrientation::Up,
                _ => PinOrientation::Down,
            };
            assert_eq!(label.orientation(), expected, "pin {number} after {turns} turns");
            assert_eq!(names(&s, number), [format!("P{number}")]);
        }
        let encoded = encode_documents(s.snapshot().unwrap()).unwrap();
        assert!(crate::persistence::decode_documents(&encoded).is_ok());
        run(&mut s, LABEL_PINS, json!({"symbol":id,"pins":[{"pin":"11"}],"style":"global","length_nm":0}));
        assert_eq!(s.project().unwrap().net_labels()[0].at, pin(&s, "11").1);
        assert_eq!(names(&s, "11"), ["P11"]);
    }
}

/// One sheet has one hierarchical label per name: further pins of that name, and pins named like
/// a label that exists, get a local label that joins it.
#[test]
fn repeated_hierarchical_names_share_one_interface() {
    let (mut s, id) = controller();
    let request = |pins: Value| json!({"symbol":id,"pins":pins,"style":"hierarchical"});
    let styles = |report: &Value| -> Vec<_> {
        report["pin_labels"]["labels"].as_array().unwrap().iter().map(|label| label["style"].as_str().unwrap().to_owned()).collect()
    };
    let report = run(&mut s, LABEL_PINS, request(json!([{"pin":"39"},{"pin":"40"}])));
    assert_eq!(styles(&report), ["hierarchical", "local"]);
    assert_eq!(report["pin_labels"]["repeated"], json!([{"name":"GND","pins":["39", "40"]}]));
    let report = run(&mut s, LABEL_PINS, request(json!([{"pin":"10","name":"GND"}])));
    assert_eq!(styles(&report), ["local"]);
    assert_eq!(report["pin_labels"]["existing"], json!(["GND"]));
    let project = s.project().unwrap();
    assert_eq!((project.hierarchical_labels().len(), project.net_labels().len()), (1, 2));
    let graph = project.borrowed_electrical_connectivity();
    let net = graph.net_index_for(pin(&s, "39").0);
    assert!(net.is_some() && ["40", "10"].iter().all(|number| graph.net_index_for(pin(&s, number).0) == net));
}

/// A later wire does not run through a label planned before it, which would join the two pins.
#[test]
fn a_wire_through_a_new_label_is_blocked() {
    let mut s = Session::default();
    s.execute("project.new", &json!({})).unwrap();
    let pin_at = |id: &str, x: i64, y: i64, orientation: &str| {
        json!({"terminal":id,"at_nm":[x * GRID_NM, y * GRID_NM],"appearance":{"orientation":orientation,"length_nm":GRID_NM,
            "style":"line","show_name":true,"show_number":true,"name_height_nm":800_000,"number_height_nm":800_000}})
    };
    // Pin 1's wire runs right to (2, 0) and pin 2's runs down from (2, -1) through that point.
    let symbol = json!({"format":"pcbcraft-symbol/1","id":"corner","revision":1,"name":"Corner","reference_prefix":"U","default_value":"X",
        "terminals":[{"id":"1","name":"A","electrical_type":"passive"},{"id":"2","name":"B","electrical_type":"passive"}],
        "units":[{"id":"main","drawing":[{"type":"rect","min_nm":[-4 * GRID_NM, -4 * GRID_NM],"max_nm":[-GRID_NM, -2 * GRID_NM]}],
            "pins":[pin_at("1", 0, 0, "left"), pin_at("2", 2, -1, "up")]}]});
    let library = json!({"format":"pcbcraft-library/1","id":"lab","name":"Lab","license":"MIT OR Apache-2.0"});
    let documents = json!({"library.json":library.to_string(),"symbols/corner.json":symbol.to_string()});
    s.execute(crate::library::sources::LOAD, &json!({"source":"lab","documents":documents})).unwrap();
    let digest = crate::library::sources::symbol_digest(&s.libraries().latest_symbol("lab", "corner").unwrap()).unwrap();
    let place = json!({"library":"lab","definition":"corner","definition_revision":1,"definition_digest":digest,"x_nm":0,"y_nm":0});
    run(&mut s, PLACE_SYMBOL, place);
    let id = s.project().unwrap().symbols()[0].id();
    let report = run(&mut s, LABEL_PINS, json!({"symbol":id,"style":"local","length_nm":2 * GRID_NM}));
    assert_eq!(report["pin_labels"]["labels"][0]["at"], json!({"x_nm":2 * GRID_NM,"y_nm":0}));
    assert_eq!(skipped(&report["pin_labels"]), [("2", "blocked")]);
    assert!(names(&s, "2").is_empty());
}

/// Bad requests are refused whole, with the project, revision and history unchanged.
#[test]
fn refused_requests_change_nothing() {
    let (mut s, id) = controller();
    run(&mut s, CONNECT_PINS, json!({"from":{"symbol":id,"terminal":"1"},"to":{"symbol":id,"terminal":"2"}}));
    for n in 0..(net_labels::MAX_LABELS - 3) as i64 {
        run(&mut s, net_labels::ADD, json!({"name":format!("N{n}"),"style":"local","x_nm":(60 + n % 16) * GRID_NM,"y_nm":(n / 16) * GRID_NM}));
    }
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let pins = |numbers: &[&str]| numbers.iter().map(|pin| json!({"pin":pin})).collect::<Vec<_>>();
    for (params, expected) in [
        (json!({"symbol":id,"style":"bus"}), "local, global or hierarchical"),
        (json!({"symbol":"symbol-999","style":"local"}), "unknown symbol"),
        (json!({"symbol":id,"style":"local","pins":pins(&["41"])}), "no pin 41"),
        (json!({"symbol":id,"style":"local","pins":pins(&["5", "5"])}), "listed twice"),
        (json!({"symbol":id,"style":"local","pins":pins(&["5"]),"prefix":" "}), "pin 5"),
        (json!({"symbol":id,"style":"local","pins":[{"pin":"5"},{"pin":"6","name":"  "}]}), "pin 6"),
        // A bad name refuses the request although its pin is connected and would be skipped.
        (json!({"symbol":id,"style":"local","pins":[{"pin":"5"},{"pin":"1","name":"bad\nname"}]}), "pin 1"),
        (json!({"symbol":id,"style":"hierarchical","length_nm":0}), "above 0"),
        (json!({"symbol":id,"style":"local","pins":pins(&["5", "6", "7", "8"])}), "room for 3 more"),
    ] {
        for dry_run in [true, false] {
            let mut params = params.clone();
            params["dry_run"] = json!(dry_run);
            params["expected_revision"] = json!(revision);
            let error = s.execute(LABEL_PINS, &params).unwrap_err().to_string();
            assert!(error.contains(expected), "{params}: {error}");
            assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
            assert_eq!(s.revision(), revision);
        }
    }
}

/// A sheet with room for fewer labels than the symbol has pins still tells which pins can take
/// one, while a request for all of them is refused.
#[test]
fn a_nearly_full_sheet_still_tells_which_pins_are_connected() {
    let (mut s, id) = controller();
    run(&mut s, CONNECT_PINS, json!({"from":{"symbol":id,"terminal":"1"},"to":{"symbol":id,"terminal":"2"}}));
    let mut project = s.project().unwrap().clone();
    let labels = (0..net_labels::MAX_LABELS as u64 - 1).map(|index| net_labels::Label {
        id: 1_000_000 + index,
        name: format!("N{index}"),
        style: Style::Local,
        shape: None,
        at: Point { x_nm: 100 * GRID_NM, y_nm: (index as i64 + 100) * GRID_NM },
        rotation: 0,
        text: None,
    });
    Arc::make_mut(&mut project.sheet_mut().net_labels).extend(labels);
    let connected = BTreeMap::from(["1", "2"].map(|pin| (pin.to_owned(), Skip::Connected)));
    assert_eq!(project.pins_without_label_place(&id).unwrap(), connected);
    let all = json!({"symbol":id,"style":"local"});
    assert!(matches!(project.preview_pin_labels(&all), Err(CommandError::CapExceeded(_))));
    let one = json!({"symbol":id,"style":"local","pins":[{"pin":"3"}]});
    assert_eq!(project.preview_pin_labels(&one).unwrap().labelled, ["3"]);
}

/// Stub-wire label additions that exceed MAX_WIRES fail atomically with the named wires limit
/// diagnostic, while zero-length labels add no wires and still succeed.
#[test]
fn stub_wire_overflow_reports_named_wire_limit() {
    let (mut s, id) = controller();
    let mut project = s.project().unwrap().clone();
    let mut high = project.allocation_high_water();
    let existing = MAX_WIRES - 1;
    let mut wires = Vec::with_capacity(existing);
    let mut junctions = BTreeMap::new();
    for idx in 0..existing {
        let col = (idx as i64) % 64 + 40;
        let row = (idx as i64) / 64 + 40;
        high += 1;
        let a = high;
        junctions.insert(a, Point { x_nm: col * 6 * GRID_NM, y_nm: row * 4 * GRID_NM });
        high += 1;
        let b = high;
        junctions.insert(b, Point { x_nm: (col * 6 + 2) * GRID_NM, y_nm: row * 4 * GRID_NM });
        high += 1;
        wires.push(Wire { ordinal: high, endpoints: [WireEndpoint::Junction(a), WireEndpoint::Junction(b)], bends: Some(Vec::new()), locked: false });
    }
    let sheet = project.sheet_mut();
    sheet.wires = Arc::new(wires);
    sheet.junctions = Arc::new(junctions);
    sheet.connectivity = Arc::default();
    project.named_graph = Arc::default();
    project.numeric_id_high_water = Some(high);
    s.open_snapshot(Arc::new(project));

    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let expected = CommandError::CapExceeded(format!("limit wires ({MAX_WIRES}) exceeded: count {}", MAX_WIRES + 1));
    for dry_run in [true, false] {
        let params = json!({
            "symbol": id,
            "style": "local",
            "length_nm": 2 * GRID_NM,
            "pins": [{"pin": "5"}, {"pin": "6"}],
            "dry_run": dry_run,
            "expected_revision": revision,
        });
        assert_eq!(s.execute(LABEL_PINS, &params).unwrap_err(), expected);
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(s.revision(), revision);
    }

    run(&mut s, LABEL_PINS, json!({"symbol":id,"style":"local","length_nm":0,"pins":[{"pin":"5"},{"pin":"6"}]}));
    assert_eq!(s.project().unwrap().wires().len(), existing);
    assert_eq!(names(&s, "5"), ["P5"]);
    assert_eq!(names(&s, "6"), ["P6"]);
}

/// Matching a declaration is not a connection to an existing scalar interface.
#[test]
fn bus_name_is_not_a_scalar_interface() {
    let (mut s, id) = controller();
    let sheet = s.project().unwrap().sheet_target();
    run(&mut s, hierarchy::ADD_LABEL, json!({"sheet":sheet.id(),"name":"D[0..1]","direction":"input","bus":true,"x_nm":40*GRID_NM,"y_nm":0}));
    let rev = s.revision();
    let mut request = json!({"symbol":id,"pins":[{"pin":"5","name":"D[0..1]"}],"style":"hierarchical","expected_revision":rev});
    assert!(s.execute(LABEL_PINS, &request).unwrap_err().to_string().contains("bus"));
    assert_eq!(s.revision(), rev);
    request["style"] = json!("local");
    let report = run(&mut s, LABEL_PINS, request);
    assert_eq!(report["pin_labels"]["existing"], json!([]));
}
