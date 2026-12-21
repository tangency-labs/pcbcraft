use super::*;
use pcbcraft_engine::{
    CONNECT_PINS,
    authoring::{Item, Kind, Primitive, publishing::new_library},
    erc::power_tree::POWER_TREE,
    library::{
        parts::{Package, Reference},
        sources,
    },
    net_labels, nets,
    part_authoring::Record as Draft,
    part_instances::PLACE_PART,
    schematic::{ElectricalType, Point},
};
use std::collections::BTreeMap;

const LIB: &str = "app-power-tree-test";

type TestPinSpec<'a> = (&'a str, &'a str, ElectricalType, Option<(&'a str, &'a str)>);

fn open_power_tree(h: &mut Harness<'_, PcbApp>) {
    click(h, "Analyze");
    click(h, "Inspect the schematic power tree");
}

fn register_part(session: &mut pcbcraft_engine::Session, docs: &mut sources::Documents, id: &str, pins: &[TestPinSpec<'_>]) {
    let mut symbol = Item::new(Kind::Symbol).unwrap();
    symbol.id = id.into();
    symbol.name = id.into();
    symbol.objects.clear();
    for (idx, (num, name, et, _)) in pins.iter().enumerate() {
        symbol.objects.insert(
            (idx + 1) as u64,
            Primitive::Pin {
                number: (*num).into(),
                name: Some((*name).into()),
                electrical_type: *et,
                alternates: Vec::new(),
                at: Point { x_nm: 0, y_nm: (idx as i64) * 2_540_000 },
                appearance: None,
            },
        );
    }
    let prep = session.execute(sources::PREPARE_PUBLICATION, &json!({"item": symbol, "documents": &*docs})).unwrap();
    docs.extend(serde_json::from_value::<sources::Documents>(prep["documents"].clone()).unwrap());
    session.execute(sources::LOAD, &json!({"source": LIB, "documents": &*docs})).unwrap();

    let mut draft = Draft::new_part(Reference { library: LIB.into(), id: id.into(), revision: 1 }).unwrap();
    let Draft::Part(part) = &mut draft else { panic!("expected generic part draft") };
    part.id = id.into();
    part.name = id.into();
    let mut mapping = BTreeMap::new();
    let mut mapped_pads = std::collections::BTreeSet::new();
    for (idx, (num, _, _, range)) in pins.iter().enumerate() {
        if let Some((min, max)) = range {
            part.set_supply_range(num, min, max).unwrap();
        }
        let pad = (idx + 1).to_string();
        mapped_pads.insert(pad.clone());
        mapping.insert((*num).into(), vec![pad]);
    }
    let unconnected_pads = ["1", "2", "3"].into_iter().filter(|pad| !mapped_pads.contains(*pad)).map(str::to_owned).collect();
    part.packages.insert(
        "pkg".into(),
        Package {
            model: None,
            name: "Pkg".into(),
            footprint: Reference { library: LIB.into(), id: "fp".into(), revision: 1 },
            mapping,
            unconnected_pads,
        },
    );
    let prep = session.execute(sources::PREPARE_PART_PUBLICATION, &json!({"record": draft, "documents": &*docs})).unwrap();
    docs.extend(serde_json::from_value::<sources::Documents>(prep["documents"].clone()).unwrap());
    session.execute(sources::LOAD, &json!({"source": LIB, "documents": &*docs})).unwrap();
}

fn open_editor() -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.parts.open = false;
    app.properties_open = false;
    app.run("project.new", &json!({"create_board": false}));
    for view in app.views.all_mut() {
        view.filters_open = false;
    }
    let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h
}

fn fixture_editor() -> Harness<'static, PcbApp> {
    let mut h = open_editor();
    {
        let s = &mut h.state_mut().session;
        let mut docs = sources::Documents::from([("library.json".into(), new_library(LIB, "App power tree", "MIT OR Apache-2.0").unwrap())]);
        let mut fp = Item::new(Kind::Footprint).unwrap();
        fp.id = "fp".into();
        if let Some(Primitive::Pad { mut pad }) = fp.objects.get(&2).cloned() {
            pad.number = "3".into();
            pad.center = Point { x_nm: 1_500_000, y_nm: 0 };
            fp.objects.insert(3, Primitive::Pad { pad });
        }
        let prep = s.execute(sources::PREPARE_PUBLICATION, &json!({"item": fp, "documents": &docs})).unwrap();
        docs.extend(serde_json::from_value::<sources::Documents>(prep["documents"].clone()).unwrap());

        register_part(s, &mut docs, "src", &[("1", "V24", ElectricalType::PowerOut, None), ("2", "GND", ElectricalType::PowerIn, None)]);
        register_part(
            s,
            &mut docs,
            "buck",
            &[
                ("1", "VIN", ElectricalType::PowerIn, Some(("6 V", "36 V"))),
                ("2", "VOUT", ElectricalType::PowerOut, None),
                ("3", "GND", ElectricalType::PowerIn, None),
            ],
        );
        register_part(
            s,
            &mut docs,
            "ldo",
            &[
                ("1", "VIN", ElectricalType::PowerIn, Some(("3.8 V", "6 V"))),
                ("2", "VOUT", ElectricalType::PowerOut, None),
                ("3", "GND", ElectricalType::PowerIn, None),
            ],
        );
        register_part(
            s,
            &mut docs,
            "load5",
            &[("1", "VDD", ElectricalType::PowerIn, Some(("4.5 V", "5.5 V"))), ("2", "GND", ElectricalType::PowerIn, None)],
        );
        register_part(
            s,
            &mut docs,
            "load3v3",
            &[("1", "VDD", ElectricalType::PowerIn, Some(("3.0 V", "3.6 V"))), ("2", "GND", ElectricalType::PowerIn, None)],
        );

        let sheet = s.project().unwrap().sheet_target();
        let place = |s: &mut pcbcraft_engine::Session, id: &str, r: &str, v: &str, x_nm: i64| -> String {
            let resolved = s.execute(sources::RESOLVE_PART, &json!({"library": LIB, "definition": id, "definition_revision": 1})).unwrap();
            let rev = s.revision();
            s.apply(
                PLACE_PART,
                &json!({"library": LIB, "definition": id, "definition_revision": 1, "definition_digest": resolved["digest"], "sheet": sheet.id(), "x_nm": x_nm, "y_nm": 0, "expected_revision": rev}),
            )
            .unwrap();
            let sym_id = s.project().unwrap().symbols().last().unwrap().id();
            let rev = s.revision();
            s.apply(
                "schematic.set_symbol_fields",
                &json!({"sheet": sheet.id(), "symbol": sym_id, "reference": r, "value": v, "expected_revision": rev}),
            )
            .unwrap();
            sym_id
        };

        let j1 = place(s, "src", "J1", "24V_IN", 0);
        let u1 = place(s, "buck", "U1", "BUCK_5V", 30_480_000);
        let u2 = place(s, "ldo", "U2", "LDO_3V3", 60_960_000);
        let u3 = place(s, "load5", "U3", "LOAD_5V", 91_440_000);
        let u4 = place(s, "load3v3", "U4", "LOAD_3V3_A", 121_920_000);
        let u5 = place(s, "load3v3", "U5", "LOAD_3V3_B", 152_400_000);

        let connect = |s: &mut pcbcraft_engine::Session, a: &str, ap: &str, b: &str, bp: &str| {
            let rev = s.revision();
            s.apply(
                CONNECT_PINS,
                &json!({"sheet": sheet.id(), "from": {"symbol": a, "terminal": ap}, "to": {"symbol": b, "terminal": bp}, "expected_revision": rev}),
            )
            .unwrap();
        };
        connect(s, &j1, "1", &u1, "1");
        connect(s, &u1, "2", &u2, "1");
        connect(s, &u1, "2", &u3, "1");
        connect(s, &u2, "2", &u4, "1");
        connect(s, &u2, "2", &u5, "1");
        connect(s, &j1, "2", &u1, "3");
        connect(s, &u1, "3", &u2, "3");
        connect(s, &u2, "3", &u3, "2");
        connect(s, &u3, "2", &u4, "2");
        connect(s, &u4, "2", &u5, "2");

        let label_and_promote = |s: &mut pcbcraft_engine::Session, sym_id: &str, pin: &str, name: &str| -> uuid::Uuid {
            let pt = {
                let p = s.project().unwrap();
                let sym = p.symbols().iter().find(|sym| sym.id() == sym_id).unwrap();
                sym.pins()[sym.definition.pin_index(pin).unwrap()]
            };
            let rev = s.revision();
            s.apply(
                net_labels::ADD,
                &json!({"sheet": sheet.id(), "name": name, "style": "global", "x_nm": pt.x_nm, "y_nm": pt.y_nm, "expected_revision": rev}),
            )
            .unwrap();
            let rev = s.revision();
            s.apply(nets::PROMOTE, &json!({"sheet": sheet.id(), "anchor": {"symbol": sym_id, "terminal": pin}, "expected_revision": rev})).unwrap();
            let p = s.project().unwrap();
            let tree = p.power_tree(s.revision()).unwrap();
            tree.rails.iter().find(|r| r.name == name).unwrap().net_id.unwrap()
        };

        let gnd = label_and_promote(s, &j1, "2", "GND");
        let v24 = label_and_promote(s, &j1, "1", "+24V");
        let v5 = label_and_promote(s, &u1, "2", "+5V");
        let v3v3 = label_and_promote(s, &u2, "2", "+3V3");

        let project_id = s.project().unwrap().id();
        let scope = s.project().unwrap().net_scope();
        let rev = s.revision();
        s.apply(
            nets::intent::SET,
            &json!({
                "version": 1,
                "target": {"kind": "net", "address": {"project": project_id, "scope": scope, "net": gnd}},
                "intent": {"working_voltage": {"magnitude": {"value": "0", "unit": "V"}, "basis": "dc", "reference": {"kind": "earth"}}},
                "expected_revision": rev
            }),
        )
        .unwrap();
        for (net_id, volts) in [(v24, "24"), (v5, "5"), (v3v3, "3.3")] {
            let rev = s.revision();
            s.apply(
                nets::intent::SET,
                &json!({
                    "version": 1,
                    "target": {"kind": "net", "address": {"project": project_id, "scope": scope, "net": net_id}},
                    "intent": {
                        "working_voltage": {
                            "magnitude": {"value": volts, "unit": "V"},
                            "basis": "dc",
                            "reference": {"kind": "net", "address": {"project": project_id, "scope": scope, "net": gnd}}
                        }
                    },
                    "expected_revision": rev
                }),
            )
            .unwrap();
        }
    }
    h.run();
    h
}

#[test]
fn power_tree_dialog_displays_required_fixture_and_matches_engine_json() {
    let mut h = fixture_editor();
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let before_undo = h.state().session.available("edit.undo");
    let before_redo = h.state().session.available("edit.redo");

    open_power_tree(&mut h);
    h.get_by_label("Power Tree");
    h.get_by_label("Rails: 3 · Converters: 2 · Loads: 3 · Sources: 1 · Reference nets: 1 · Unresolved: 0");
    h.get_by_label("Rail +24V (24 V DC vs GND)");
    h.get_by_label("Source J1 (24V_IN) — pin 1");
    h.get_by_label("Converter U1 (BUCK_5V) — pin 1: 6 V..36 V");
    h.get_by_label("Rail +5V (5 V DC vs GND)");
    h.get_by_label("Load U3 (LOAD_5V) — pin 1: 4.5 V..5.5 V");
    h.get_by_label("Converter U2 (LDO_3V3) — pin 1: 3.8 V..6 V");
    h.get_by_label("Rail +3V3 (3.3 V DC vs GND)");
    h.get_by_label("Load U4 (LOAD_3V3_A) — pin 1: 3 V..3.6 V");
    h.get_by_label("Load U5 (LOAD_3V3_B) — pin 1: 3 V..3.6 V");
    h.get_by_label("GND — 0 V DC vs earth rule & reference target");

    let first_json = {
        let Dialog::PowerTree(view) = &h.state().dialog else { panic!("Power Tree dialog should be open") };
        view.cached_json().unwrap().to_owned()
    };
    let engine_reply = h.state_mut().session.execute(POWER_TREE, &json!({})).unwrap();
    let parsed_dialog: Value = serde_json::from_str(&first_json).unwrap();
    assert_eq!(parsed_dialog, engine_reply["power_tree"]);

    click(&mut h, "Copy JSON");
    h.get_by_label("Copied deterministic JSON.");
    click(&mut h, "Close");
    assert!(matches!(h.state().dialog, Dialog::None));

    // Reopen and verify deterministic byte-identical JSON and untouched state/history.
    open_power_tree(&mut h);
    let second_json = {
        let Dialog::PowerTree(view) = &h.state().dialog else { panic!("Power Tree dialog should reopen") };
        view.cached_json().unwrap().to_owned()
    };
    assert_eq!(first_json.as_bytes(), second_json.as_bytes());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().session.available("edit.undo"), before_undo);
    assert_eq!(h.state().session.available("edit.redo"), before_redo);
}

#[test]
fn power_tree_dialog_shows_empty_state_without_guessing() {
    let mut h = open_editor();
    open_power_tree(&mut h);
    h.get_by_label("Power Tree");
    h.get_by_label("Rails: 0 · Converters: 0 · Loads: 0 · Sources: 0 · Reference nets: 0 · Unresolved: 0");
    h.get_by_label("No declared power rails, reference nets or power pins in this schematic.");
    click(&mut h, "Close");
    assert!(matches!(h.state().dialog, Dialog::None));
}

#[test]
fn power_tree_dialog_surfaces_shared_converter_cycle_tag_and_unresolved_item() {
    let mut h = open_editor();
    {
        let s = &mut h.state_mut().session;
        let mut docs = sources::Documents::from([("library.json".into(), new_library(LIB, "App cycle", "MIT OR Apache-2.0").unwrap())]);
        let mut fp = Item::new(Kind::Footprint).unwrap();
        fp.id = "fp".into();
        if let Some(Primitive::Pad { mut pad }) = fp.objects.get(&2).cloned() {
            pad.number = "3".into();
            pad.center = Point { x_nm: 1_500_000, y_nm: 0 };
            fp.objects.insert(3, Primitive::Pad { pad });
        }
        let prep = s.execute(sources::PREPARE_PUBLICATION, &json!({"item": fp, "documents": &docs})).unwrap();
        docs.extend(serde_json::from_value::<sources::Documents>(prep["documents"].clone()).unwrap());

        register_part(s, &mut docs, "src", &[("1", "OUT", ElectricalType::PowerOut, None)]);
        register_part(
            s,
            &mut docs,
            "dual-conv",
            &[("1", "IN1", ElectricalType::PowerIn, None), ("2", "IN2", ElectricalType::PowerIn, None), ("3", "OUT", ElectricalType::PowerOut, None)],
        );
        register_part(s, &mut docs, "conv", &[("1", "IN", ElectricalType::PowerIn, None), ("2", "OUT", ElectricalType::PowerOut, None)]);

        let sheet = s.project().unwrap().sheet_target();
        let place = |s: &mut pcbcraft_engine::Session, id: &str, r: &str, v: &str, x_nm: i64| -> String {
            let resolved = s.execute(sources::RESOLVE_PART, &json!({"library": LIB, "definition": id, "definition_revision": 1})).unwrap();
            let rev = s.revision();
            s.apply(
                PLACE_PART,
                &json!({"library": LIB, "definition": id, "definition_revision": 1, "definition_digest": resolved["digest"], "sheet": sheet.id(), "x_nm": x_nm, "y_nm": 0, "expected_revision": rev}),
            )
            .unwrap();
            let sym_id = s.project().unwrap().symbols().last().unwrap().id();
            let rev = s.revision();
            s.apply(
                "schematic.set_symbol_fields",
                &json!({"sheet": sheet.id(), "symbol": sym_id, "reference": r, "value": v, "expected_revision": rev}),
            )
            .unwrap();
            sym_id
        };

        let j1 = place(s, "src", "J1", "SRC", 0);
        let u1 = place(s, "dual-conv", "U1", "CONV_AB", 30_480_000);
        let u2 = place(s, "conv", "U2", "CONV_CB", 60_960_000);
        let connect = |s: &mut pcbcraft_engine::Session, a: &str, ap: &str, b: &str, bp: &str| {
            let rev = s.revision();
            s.apply(
                CONNECT_PINS,
                &json!({"sheet": sheet.id(), "from": {"symbol": a, "terminal": ap}, "to": {"symbol": b, "terminal": bp}, "expected_revision": rev}),
            )
            .unwrap();
        };
        connect(s, &j1, "1", &u1, "1");
        connect(s, &u1, "3", &u2, "1");
        connect(s, &u2, "2", &u1, "2");
        for (sym_id, pin, name) in [(&j1, "1", "A"), (&u2, "2", "B"), (&u1, "3", "C")] {
            let pt = {
                let p = s.project().unwrap();
                let sym = p.symbols().iter().find(|sym| sym.id() == *sym_id).unwrap();
                sym.pins()[sym.definition.pin_index(pin).unwrap()]
            };
            let rev = s.revision();
            s.apply(
                net_labels::ADD,
                &json!({"sheet": sheet.id(), "name": name, "style": "global", "x_nm": pt.x_nm, "y_nm": pt.y_nm, "expected_revision": rev}),
            )
            .unwrap();
        }
    }
    h.run();

    open_power_tree(&mut h);
    h.get_by_label("Converter U1 (CONV_AB) — pin 2 [cycle, shared converter]");
    h.get_by_label("Converter U1 closes a power cycle through B.");
    click(&mut h, "Close");
    assert!(matches!(h.state().dialog, Dialog::None));
}

#[test]
fn power_tree_dialog_reuses_cache_and_refreshes_on_undo_redo() {
    let mut h = fixture_editor();
    open_power_tree(&mut h);
    h.get_by_label("Rail +3V3 (3.3 V DC vs GND)");
    let builds = |h: &Harness<'_, PcbApp>| match &h.state().dialog {
        Dialog::PowerTree(view) => view.builds,
        other => panic!("expected Power Tree dialog, got {other:?}"),
    };
    assert_eq!(builds(&h), 1);

    // Repeated frames on an unchanged snapshot and revision reuse the cached tree.
    h.run();
    assert_eq!(builds(&h), 1);

    // Undoing the +3V3 working-voltage intent while open invalidates the cache and updates the view.
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(builds(&h), 2);
    h.get_by_label("Rail +3V3 (voltage missing)");

    // Another unchanged frame reuses the refreshed cache.
    h.run();
    assert_eq!(builds(&h), 2);

    // Redoing restores the +3V3 voltage and invalidates the cache again.
    h.state_mut().run("edit.redo", &json!({}));
    h.run();
    assert_eq!(builds(&h), 3);
    h.get_by_label("Rail +3V3 (3.3 V DC vs GND)");

    click(&mut h, "Close");
    assert!(matches!(h.state().dialog, Dialog::None));
}
