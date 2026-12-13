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

/// Bad requests are refused whole, with the project, revision and history unchanged.
#[test]
fn refused_requests_change_nothing() {
    let (mut s, id) = controller();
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
