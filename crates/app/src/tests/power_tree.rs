use super::*;
use pcbcraft_engine::{
    CONNECT_PINS,
    authoring::{Item, Kind, Primitive, publishing::new_library},
    erc::power_tree::POWER_TREE,
    library::{
        parts::{CATEGORY_FORMAT, Category, CategoryBinding, Field, FieldType, Package, Quantity, Reference, Value as PartValue},
        sources,
    },
    net_labels, nets,
    part_authoring::Record as Draft,
    part_instances::PLACE_PART,
    schematic::{ElectricalType, Point},
};
use std::collections::BTreeMap;

const LIB: &str = "app-power-tree-test";
const RATING: &str = "app-power-tree-test:max-supply";

/// A category with a voltage rating field, for the parts the rating rule compares.
fn rated_category() -> Category {
    Category {
        format: CATEGORY_FORMAT.into(),
        library: LIB.into(),
        id: "rated-load".into(),
        revision: 1,
        name: "Rated load".into(),
        license: "MIT OR Apache-2.0".into(),
        fields: BTreeMap::from([(
            RATING.into(),
            Field { name: "Maximum supply".into(), value_type: FieldType::Quantity { quantity: Quantity::Voltage, unit: "V".into() } },
        )]),
    }
}

type TestPinSpec<'a> = (&'a str, &'a str, ElectricalType, Option<(&'a str, &'a str)>);

fn open_power_tree(h: &mut Harness<'_, PcbApp>) {
    click(h, "Analyze");
    click(h, "Inspect the schematic power tree");
}

fn register_part(session: &mut pcbcraft_engine::Session, docs: &mut sources::Documents, id: &str, pins: &[TestPinSpec<'_>]) {
    register_rated_part(session, docs, id, pins, None);
}

/// Publish a part, with a maximum supply voltage in the rated category when `volts` is given.
fn register_rated_part(
    session: &mut pcbcraft_engine::Session,
    docs: &mut sources::Documents,
    id: &str,
    pins: &[TestPinSpec<'_>],
    volts: Option<&str>,
) {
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
    if let Some(volts) = volts {
        part.category = Some(CategoryBinding { definition: rated_category().reference(), primary_value: None });
        part.fixed_parameters.insert(RATING.into(), PartValue::Quantity { value: volts.into(), unit: "V".into() });
    }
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
        docs.insert("categories/rated-load.json".into(), rated_category().encode().unwrap());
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
        register_rated_part(
            s,
            &mut docs,
            "load5",
            &[("1", "VDD", ElectricalType::PowerIn, Some(("4.5 V", "5.5 V"))), ("2", "GND", ElectricalType::PowerIn, None)],
            Some("4.8"),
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
fn power_tree_card_displays_required_fixture_and_matches_engine_json() {
    let mut h = fixture_editor();
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let before_undo = h.state().session.available("edit.undo");
    let before_redo = h.state().session.available("edit.redo");

    open_power_tree(&mut h);
    h.get_by_label("Move Power Tree");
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

    let first_json = h.state().power_tree.cached_json().unwrap().to_owned();
    let engine_reply = h.state_mut().session.execute(POWER_TREE, &json!({})).unwrap();
    let parsed_card: Value = serde_json::from_str(&first_json).unwrap();
    assert_eq!(parsed_card, engine_reply["power_tree"]);

    click(&mut h, "Copy JSON");
    h.get_by_label("Copied deterministic JSON.");
    click(&mut h, "Close Power Tree");
    assert!(!h.state().power_tree.open);

    // Reopen and verify deterministic byte-identical JSON and untouched state/history.
    open_power_tree(&mut h);
    let second_json = h.state().power_tree.cached_json().unwrap().to_owned();
    assert_eq!(first_json.as_bytes(), second_json.as_bytes());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().session.available("edit.undo"), before_undo);
    assert_eq!(h.state().session.available("edit.redo"), before_redo);
}

/// The ERC dialog counts both supply rules, lists their unchecked rails and wrong inputs, and Show
/// selects the part.
#[test]
fn erc_dialog_lists_power_budget_and_supply_range_rows() {
    let mut h = fixture_editor();
    click(&mut h, "Analyze");
    click(&mut h, "Run electrical rules check");
    h.get_by_label("Power budgets (80% margin): 0 within budget · 0 over · 3 not checked");
    h.get_by_label("Supply ranges: 5 within range · 0 out of range · 0 not checked");
    h.get_by_label_contains("Rail +3V3 budget not checked: U2 has no pcbcraft:rated-output-current");

    // Raise +3V3 to 5 V: both of its 3.6 V loads are over their limit.
    let u4 = {
        let s = &mut h.state_mut().session;
        let project = s.project().unwrap();
        let tree = project.power_tree(s.revision()).unwrap();
        let net = tree.rails.iter().find(|rail| rail.name == "+3V3").unwrap().net_id.unwrap();
        let u4 = tree.loads.iter().find(|load| load.reference == "U4").unwrap().component.clone();
        let params = json!({
            "version": 1,
            "target": {"kind": "net", "address": {"project": project.id(), "scope": project.net_scope(), "net": net}},
            "intent": {"working_voltage": {"magnitude": {"value": "5", "unit": "V"}, "basis": "dc", "reference": {"kind": "earth"}}},
            "expected_revision": s.revision()
        });
        let u4 = project.symbols().iter().find(|symbol| project.component(symbol).unwrap().id() == u4).unwrap().id();
        s.apply(nets::intent::SET, &params).unwrap();
        u4
    };
    h.run();
    click(&mut h, "Run again");
    h.get_by_label("Supply ranges: 3 within range · 2 out of range · 0 not checked");
    h.get_by_label("U4 pin 1 (VDD): supply_max 3.6 V is below rail +3V3 stated 5 V");
    click(&mut h, "Show U4");
    assert_eq!(h.state().views.active.schematic.selection.single_symbol(), Some(u4.as_str()));
}

#[test]
fn power_tree_card_shows_empty_state_without_guessing() {
    let mut h = open_editor();
    open_power_tree(&mut h);
    h.get_by_label("Move Power Tree");
    h.get_by_label("Rails: 0 · Converters: 0 · Loads: 0 · Sources: 0 · Reference nets: 0 · Unresolved: 0");
    h.get_by_label("No declared power rails, reference nets or power pins in this schematic.");
    click(&mut h, "Close Power Tree");
    assert!(!h.state().power_tree.open);
}

#[test]
fn power_tree_card_surfaces_shared_converter_cycle_tag_and_unresolved_item() {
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
    click(&mut h, "Close Power Tree");
    assert!(!h.state().power_tree.open);
}

#[test]
fn power_tree_card_reuses_cache_and_refreshes_on_undo_redo() {
    let mut h = fixture_editor();
    open_power_tree(&mut h);
    h.get_by_label("Rail +3V3 (3.3 V DC vs GND)");
    let builds = |h: &Harness<'_, PcbApp>| h.state().power_tree.builds;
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

    click(&mut h, "Close Power Tree");
    assert!(!h.state().power_tree.open);
}

/// The references of the symbols selected on the schematic.
fn selected_references(h: &Harness<'_, PcbApp>) -> Vec<String> {
    let state = h.state();
    let project = state.session.project().unwrap();
    let selected = &state.views.active.schematic.selection.symbols;
    let components: Vec<String> = project.all_symbols().filter(|unit| selected.contains(&unit.id())).map(|unit| unit.component_id()).collect();
    project.components().filter(|part| components.contains(&part.id())).map(|part| part.reference().to_owned()).collect()
}

/// Press at `from`, move to `to` and release there.
fn drag(h: &mut Harness<'_, PcbApp>, from: egui::Pos2, to: egui::Pos2) {
    h.drag_at(from);
    h.run();
    h.hover_at(to);
    h.run();
    h.drop_at(to);
    h.run();
}

const LOAD_5V: &str = "Load U3 (LOAD_5V) — pin 1: 4.5 V..5.5 V";
const LDO_3V3: &str = "Converter U2 (LDO_3V3) — pin 1: 3.8 V..6 V";
const LOADS_3V3: [&str; 2] = ["Load U4 (LOAD_3V3_A) — pin 1: 3 V..3.6 V", "Load U5 (LOAD_3V3_B) — pin 1: 3 V..3.6 V"];

/// Collapsing the 3.3 V branch hides only its own loads. The 5 V load and the regulator that
/// feeds 3.3 V stay, and the loads of a rail sit deeper than the rail.
#[test]
fn folding_a_rail_hides_only_what_it_feeds() {
    let mut h = fixture_editor();
    open_power_tree(&mut h);
    let left = |h: &Harness<'_, PcbApp>, label: &str| h.get_by_label(label).rect().left();
    let rails = ["Rail +24V (24 V DC vs GND)", "Rail +5V (5 V DC vs GND)", "Rail +3V3 (3.3 V DC vs GND)"];
    assert!(left(&h, rails[0]) < left(&h, rails[1]) && left(&h, rails[1]) < left(&h, rails[2]));
    assert_eq!(left(&h, LOAD_5V), left(&h, LDO_3V3), "a rail's load and converter are siblings");
    assert!(left(&h, rails[2]) < left(&h, LOADS_3V3[0]));

    click(&mut h, "Collapse +3V3");
    assert!(LOADS_3V3.iter().all(|load| h.query_by_label(load).is_none()));
    for kept in [LOAD_5V, LDO_3V3, rails[2]] {
        h.get_by_label(kept);
    }
    // The name of a rail folds as its arrow does, and a fold outlives closing the card.
    click(&mut h, "Close Power Tree");
    open_power_tree(&mut h);
    assert!(h.query_by_label(LOADS_3V3[0]).is_none());
    click(&mut h, rails[2]);
    LOADS_3V3.iter().for_each(|load| {
        h.get_by_label(load);
    });
    click(&mut h, "Collapse +24V");
    assert!([LOAD_5V, LDO_3V3, rails[1]].iter().all(|row| h.query_by_label(row).is_none()));
    h.get_by_label("Expand +24V");
}

/// A click on a part selects it on the schematic and leaves the card, its folds and the project
/// as they were.
#[test]
fn a_part_is_found_on_the_schematic_without_losing_the_tree() {
    let mut h = fixture_editor();
    let before = h.state().session.snapshot().unwrap();
    open_power_tree(&mut h);
    click(&mut h, "Collapse +3V3");
    let card = h.state().power_tree.rect;
    for (row, reference) in [(LOAD_5V, "U3"), (LDO_3V3, "U2")] {
        click(&mut h, row);
        assert_eq!(selected_references(&h), [reference]);
        assert_eq!(h.state().power_tree.rect, card);
        h.get_by_label("Expand +3V3");
        assert!(h.query_by_label(LOADS_3V3[0]).is_none());
    }
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// A part on another sheet opens that sheet, clear of the card, which stays open with its folds.
#[test]
fn a_part_on_another_sheet_is_brought_into_view() {
    let mut h = fixture_editor();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name": "Notes", "expected_revision": revision}));
    h.run();
    let sheets: Vec<_> = h.state().session.project().unwrap().sheets().map(|sheet| crate::editor_view::DocumentTarget::Sheet(sheet.target)).collect();
    let app = h.state_mut();
    let shown = app.views.active.id();
    app.views.open_document(shown, sheets[1], &app.session).unwrap();
    h.run();
    assert_eq!(h.state().views.active.target(), Some(sheets[1]));
    let before = h.state().session.snapshot().unwrap();

    open_power_tree(&mut h);
    click(&mut h, "Collapse +3V3");
    click(&mut h, LOAD_5V);
    assert_eq!(h.state().views.active.target(), Some(sheets[0]));
    assert_eq!(selected_references(&h), ["U3"]);
    let pin = {
        let project = h.state().session.project().unwrap();
        let load = project.components().find(|part| part.reference() == "U3").unwrap().id();
        project.all_symbols().find(|unit| unit.component_id() == load).unwrap().pins()[0]
    };
    let at = super::hierarchy::screen(&h, pin);
    let card = h.state().power_tree.rect;
    assert!(h.get_by_label("Schematic canvas").rect().contains(at) && !card.contains(at), "{at:?} {card:?}");
    h.get_by_label("Expand +3V3");
    h.get_by_label(LDO_3V3);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Only a docked tree moves the schematic navigation bar out of its way.
#[test]
fn power_tree_docking_keeps_the_navigation_bar_clear() {
    let mut h = fixture_editor();
    h.state_mut().browser.open = false;
    h.set_size(egui::vec2(1400., 640.));
    h.run();
    open_power_tree(&mut h);
    let bar = |h: &Harness<'_, PcbApp>| {
        // The navigation bar is the last area added to the pane's canvas coverage.
        let rect = *h.state().views.active.canvas_cards.last().unwrap();
        assert!(rect.contains(h.get_by_label("Zoom in (Schematic canvas)").rect().center()));
        rect
    };
    let floating = bar(&h);
    for (side, direction) in [("Dock left", 1.), ("Dock right", -1.)] {
        click(&mut h, "Power Tree position");
        click(&mut h, side);
        let docked = bar(&h);
        let tree = h.state().power_tree.rect;
        assert!(!docked.intersects(tree), "{side}: {docked:?} {tree:?}");
        assert!((docked.center().x - floating.center().x) * direction > 100., "{side}: {docked:?} {floating:?}");
    }
    click(&mut h, "Close Power Tree");
    assert_eq!(bar(&h), floating);
}

/// The card moves and resizes, and a taller card shows more of the tree.
#[test]
fn the_card_moves_and_gives_the_tree_its_extra_height() {
    let mut h = fixture_editor();
    open_power_tree(&mut h);
    let opened = h.state().power_tree.rect;
    let sash = h.get_by_label("Resize Power Tree height").rect().center();
    drag(&mut h, sash, sash - egui::vec2(0., 600.));
    let short = h.state().power_tree.rect;
    assert!(short.height() < opened.height() - 100., "{opened:?} {short:?}");
    assert!(h.query_by_label(LOADS_3V3[1]).is_none(), "the last row is scrolled out of a short card");

    let sash = h.get_by_label("Resize Power Tree height").rect().center();
    drag(&mut h, sash, sash + egui::vec2(0., 600.));
    let tall = h.state().power_tree.rect;
    assert!(tall.height() > short.height() + 100., "{short:?} {tall:?}");
    h.get_by_label(LOADS_3V3[1]);

    let sash = h.get_by_label("Resize Power Tree width").rect().center();
    drag(&mut h, sash, sash - egui::vec2(120., 0.));
    let narrow = h.state().power_tree.rect;
    assert!(narrow.width() < tall.width() - 60., "{tall:?} {narrow:?}");
    let grip = h.get_by_label("Move Power Tree").rect().center();
    drag(&mut h, grip, grip + egui::vec2(150., 0.));
    assert!(h.state().power_tree.rect.left() > narrow.left() + 100., "{narrow:?} {:?}", h.state().power_tree.rect);
    h.get_by_label(LOADS_3V3[1]);
}

/// An existing rating finding appears beside its part and nowhere else.
#[test]
fn a_rating_warning_is_shown_beside_its_part() {
    let mut h = fixture_editor();
    open_power_tree(&mut h);
    h.get_by_label(LOAD_5V);
    let revision = h.state().session.revision();
    let rules =
        json!({"expected_revision": revision, "rules": [{"category": {"library": LIB, "id": "rated-load"}, "field": RATING, "percent": 100}]});
    h.state_mut().session.apply("schematic.set_rating_rules", &rules).unwrap();
    h.run();
    h.get_by_label(&format!("{LOAD_5V} — Over 4.8 V rating: 5 V applied"));
    h.get_by_label(LDO_3V3);
    assert!(h.query_by_label("Other parts over their voltage rating").is_none());
}
