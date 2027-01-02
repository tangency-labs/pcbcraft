use super::*;
use crate::{
    CONNECT_PINS, Session,
    authoring::{Action, Item, Kind, Primitive, Session as AuthoringSession, publishing::new_library},
    library::{
        parts::{Package, Reference},
        sources,
    },
    net_classes, net_labels, nets,
    part_authoring::Record as Draft,
    part_instances::PLACE_PART,
    persistence::{decode_documents, encode_documents},
    pin_functions,
    schematic::{AlternatePinFunction, ElectricalType, Point},
};
use serde_json::{Value as Json, json};
use std::{collections::BTreeMap, sync::Arc};

const LIB: &str = "power-tree-test";
const LICENSE: &str = "MIT OR Apache-2.0";

struct PinSpec<'a> {
    number: &'a str,
    name: &'a str,
    electrical_type: ElectricalType,
    supply_range: Option<(&'a str, &'a str)>,
    alternates: Vec<(&'a str, ElectricalType)>,
}

struct Harness {
    session: Session,
    documents: sources::Documents,
    next_x: i64,
}

impl Harness {
    fn new() -> Self {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board": false})).unwrap();
        let documents = sources::Documents::from([("library.json".into(), new_library(LIB, "Power tree fixture", LICENSE).unwrap())]);
        let mut fp = Item::new(Kind::Footprint).unwrap();
        fp.id = "pkg-fp".into();
        if let Some(Primitive::Pad { mut pad }) = fp.objects.get(&2).cloned() {
            pad.number = "3".into();
            pad.center = Point { x_nm: 1_500_000, y_nm: 0 };
            fp.objects.insert(3, Primitive::Pad { pad: pad.clone() });
            let mut editor = AuthoringSession::new(fp, false).unwrap();
            pad.number = "4".into();
            pad.center = Point { x_nm: 2_500_000, y_nm: 0 };
            let rev = editor.revision();
            editor.execute(rev, Action::Insert { primitive: Primitive::Pad { pad } }).unwrap();
            fp = (*editor.snapshot()).clone();
        }
        let mut h = Self { session, documents, next_x: 0 };
        h.publish_item(fp);
        h
    }

    fn publish_item(&mut self, item: Item) {
        let prepared = self.session.execute(sources::PREPARE_PUBLICATION, &json!({"item": item, "documents": &self.documents})).unwrap();
        self.documents.extend(serde_json::from_value::<sources::Documents>(prepared["documents"].clone()).unwrap());
        self.load_library();
    }

    fn load_library(&mut self) {
        let list = self.session.execute(sources::LOAD, &json!({"source": LIB, "documents": &self.documents})).unwrap();
        let loaded = list.as_array().unwrap().iter().find(|s| s["source"] == LIB).unwrap();
        assert_eq!(loaded["problems"], json!([]));
    }

    fn register_part(&mut self, id: &str, name: &str, pins: &[PinSpec<'_>]) {
        self.register_with_marker(id, name, pins, None);
    }

    /// Publish the fixture symbol and its packaged part, marking the given terminal as a power
    /// terminal only when `marker` is set. Add alternate functions by replacing the affected
    /// pins in the editor after inserting the primary pins, before publishing the symbol.
    fn register_with_marker(&mut self, id: &str, name: &str, pins: &[PinSpec<'_>], marker: Option<&str>) {
        let mut symbol = Item::new(Kind::Symbol).unwrap();
        symbol.behavior = marker.map(|terminal| crate::library::Behavior::Power { terminal: terminal.into() });
        symbol.id = id.into();
        symbol.name = name.into();
        let has_alternates = pins.iter().any(|pin| !pin.alternates.is_empty());
        symbol.objects.clear();
        for (idx, pin) in pins.iter().enumerate().take(3) {
            let alternates = if has_alternates {
                Vec::new()
            } else {
                pin.alternates.iter().map(|(alt_name, et)| AlternatePinFunction { name: (*alt_name).into(), electrical_type: *et }).collect()
            };
            symbol.objects.insert(
                (idx + 1) as u64,
                Primitive::Pin {
                    number: pin.number.into(),
                    name: Some(pin.name.into()),
                    electrical_type: pin.electrical_type,
                    alternates,
                    internal_pull: None,
                    pull_resistance_range: None,
                    at: Point { x_nm: 0, y_nm: (idx as i64) * 2_540_000 },
                    appearance: Some(crate::schematic::PinAppearance::default()),
                },
            );
        }
        if pins.len() > 3 || has_alternates {
            let mut editor = AuthoringSession::new(symbol, false).unwrap();
            for (idx, pin) in pins.iter().enumerate().skip(3) {
                let rev = editor.revision();
                let alternates = if has_alternates {
                    Vec::new()
                } else {
                    pin.alternates.iter().map(|(alt_name, et)| AlternatePinFunction { name: (*alt_name).into(), electrical_type: *et }).collect()
                };
                let primitive = Primitive::Pin {
                    number: pin.number.into(),
                    name: Some(pin.name.into()),
                    electrical_type: pin.electrical_type,
                    alternates,
                    internal_pull: None,
                    pull_resistance_range: None,
                    at: Point { x_nm: 0, y_nm: (idx as i64) * 2_540_000 },
                    appearance: Some(crate::schematic::PinAppearance::default()),
                };
                editor.execute(rev, Action::Insert { primitive }).unwrap();
            }
            if has_alternates {
                for (idx, pin) in pins.iter().enumerate() {
                    if !pin.alternates.is_empty() {
                        let rev = editor.revision();
                        let alternates = pin
                            .alternates
                            .iter()
                            .map(|(alt_name, et)| AlternatePinFunction { name: (*alt_name).into(), electrical_type: *et })
                            .collect();
                        let primitive = Primitive::Pin {
                            number: pin.number.into(),
                            name: Some(pin.name.into()),
                            electrical_type: pin.electrical_type,
                            alternates,
                            internal_pull: None,
                            pull_resistance_range: None,
                            at: Point { x_nm: 0, y_nm: (idx as i64) * 2_540_000 },
                            appearance: Some(crate::schematic::PinAppearance::default()),
                        };
                        editor.execute(rev, Action::Replace { object: (idx + 1) as u64, primitive }).unwrap();
                    }
                }
            }
            symbol = (*editor.snapshot()).clone();
        }
        self.publish_item(symbol);

        let mut draft = Draft::new_part(Reference { library: LIB.into(), id: id.into(), revision: 1 }).unwrap();
        let Draft::Part(part) = &mut draft else { panic!("expected generic part draft") };
        part.id = id.into();
        part.name = name.into();
        for pin in pins {
            if let Some((min, max)) = pin.supply_range {
                part.set_supply_range(pin.number, min, max).unwrap();
            }
        }
        let mut mapping = BTreeMap::new();
        let mut mapped_pads = BTreeSet::new();
        for (idx, pin) in pins.iter().enumerate() {
            let pad = (idx + 1).to_string();
            mapped_pads.insert(pad.clone());
            mapping.insert(pin.number.into(), vec![pad]);
        }
        let unconnected_pads = ["1", "2", "3", "4"].into_iter().filter(|pad| !mapped_pads.contains(*pad)).map(str::to_owned).collect();
        part.packages.insert(
            "pkg".into(),
            Package {
                model: None,
                name: "Test package".into(),
                footprint: Reference { library: LIB.into(), id: "pkg-fp".into(), revision: 1 },
                mapping,
                unconnected_pads,
            },
        );
        let prepared = self.session.execute(sources::PREPARE_PART_PUBLICATION, &json!({"record": draft, "documents": &self.documents})).unwrap();
        self.documents.extend(serde_json::from_value::<sources::Documents>(prepared["documents"].clone()).unwrap());
        self.load_library();
    }

    fn place_part(&mut self, id: &str, reference: &str, value: &str) -> String {
        let resolved = self.session.execute(sources::RESOLVE_PART, &json!({"library": LIB, "definition": id, "definition_revision": 1})).unwrap();
        let sheet = self.session.project().unwrap().sheet_target();
        let x_nm = self.next_x;
        self.next_x += 30_480_000;
        let rev = self.session.revision();
        self.session
            .apply(
                PLACE_PART,
                &json!({
                    "library": LIB,
                    "definition": id,
                    "definition_revision": 1,
                    "definition_digest": resolved["digest"],
                    "sheet": sheet.id(),
                    "x_nm": x_nm,
                    "y_nm": 0,
                    "expected_revision": rev
                }),
            )
            .unwrap();
        let sym = self.session.project().unwrap().symbols().last().unwrap().clone();
        let sym_id = sym.id();
        let rev = self.session.revision();
        self.session
            .apply(
                "schematic.set_symbol_fields",
                &json!({
                    "sheet": sheet.id(),
                    "symbol": sym_id,
                    "reference": reference,
                    "value": value,
                    "expected_revision": rev
                }),
            )
            .unwrap();
        sym_id
    }

    fn connect(&mut self, from_sym: &str, from_pin: &str, to_sym: &str, to_pin: &str) {
        let sheet = self.session.project().unwrap().sheet_target();
        let rev = self.session.revision();
        self.session
            .apply(
                CONNECT_PINS,
                &json!({
                    "sheet": sheet.id(),
                    "from": {"symbol": from_sym, "terminal": from_pin},
                    "to": {"symbol": to_sym, "terminal": to_pin},
                    "expected_revision": rev
                }),
            )
            .unwrap();
    }

    fn label_pin(&mut self, sym_id: &str, pin_number: &str, name: &str) {
        let sheet = self.session.project().unwrap().sheet_target();
        let point = {
            let project = self.session.project().unwrap();
            let sym = project.symbols().iter().find(|s| s.id() == sym_id).unwrap();
            let idx = sym.definition.pin_index(pin_number).unwrap();
            sym.pins()[idx]
        };
        let rev = self.session.revision();
        self.session
            .apply(
                net_labels::ADD,
                &json!({
                    "sheet": sheet.id(),
                    "name": name,
                    "style": "global",
                    "x_nm": point.x_nm,
                    "y_nm": point.y_nm,
                    "expected_revision": rev
                }),
            )
            .unwrap();
    }

    fn promote_pin(&mut self, sym_id: &str, pin_number: &str) -> Uuid {
        let sheet = self.session.project().unwrap().sheet_target();
        let rev = self.session.revision();
        self.session
            .apply(
                nets::PROMOTE,
                &json!({
                    "sheet": sheet.id(),
                    "anchor": {"symbol": sym_id, "terminal": pin_number},
                    "expected_revision": rev
                }),
            )
            .unwrap();
        let project = self.session.project().unwrap();
        let electrical = project.borrowed_electrical_connectivity();
        let ids = project.persistent_net_ids().unwrap();
        let sym_ord = project.symbols().iter().find(|s| s.id() == sym_id).unwrap().ordinal;
        for (idx, group) in electrical.nets.iter().enumerate() {
            if group.iter().any(|t| t.symbol == sym_ord && t.number() == pin_number) {
                return ids[idx].unwrap();
            }
        }
        panic!("promoted net id not found for {sym_id}:{pin_number}");
    }

    fn set_net_voltage_vs_earth(&mut self, net_id: Uuid, value: &str) {
        let project_id = self.session.project().unwrap().id();
        let scope = self.session.project().unwrap().net_scope();
        let rev = self.session.revision();
        self.session
            .apply(
                nets::intent::SET,
                &json!({
                    "version": 1,
                    "target": {"kind": "net", "address": {"project": project_id, "scope": scope, "net": net_id}},
                    "intent": {
                        "working_voltage": {
                            "magnitude": {"value": value, "unit": "V"},
                            "basis": "dc",
                            "reference": {"kind": "earth"}
                        }
                    },
                    "expected_revision": rev
                }),
            )
            .unwrap();
    }

    fn set_net_voltage_vs_net(&mut self, net_id: Uuid, value: &str, ref_net: Uuid) {
        let project_id = self.session.project().unwrap().id();
        let scope = self.session.project().unwrap().net_scope();
        let rev = self.session.revision();
        self.session
            .apply(
                nets::intent::SET,
                &json!({
                    "version": 1,
                    "target": {"kind": "net", "address": {"project": project_id, "scope": scope, "net": net_id}},
                    "intent": {
                        "working_voltage": {
                            "magnitude": {"value": value, "unit": "V"},
                            "basis": "dc",
                            "reference": {"kind": "net", "address": {"project": project_id, "scope": scope, "net": ref_net}}
                        }
                    },
                    "expected_revision": rev
                }),
            )
            .unwrap();
    }
}

/// Build the required 24 V -> buck -> 5 V -> LDO -> 3.3 V + 3 loads topology using custom names.
fn build_required_fixture(rail_names: [&str; 4], part_refs: [&str; 6], pin_names: [&str; 3]) -> Harness {
    let mut h = Harness::new();
    h.register_part(
        "dc-input",
        "24V DC Input",
        &[
            PinSpec { number: "1", name: pin_names[1], electrical_type: ElectricalType::PowerOut, supply_range: None, alternates: vec![] },
            PinSpec { number: "2", name: pin_names[2], electrical_type: ElectricalType::PowerIn, supply_range: None, alternates: vec![] },
        ],
    );
    h.register_part(
        "buck-24-to-5",
        "Buck 24V to 5V",
        &[
            PinSpec {
                number: "1",
                name: pin_names[0],
                electrical_type: ElectricalType::PowerIn,
                supply_range: Some(("6 V", "36 V")),
                alternates: vec![],
            },
            PinSpec { number: "2", name: pin_names[1], electrical_type: ElectricalType::PowerOut, supply_range: None, alternates: vec![] },
            PinSpec { number: "3", name: pin_names[2], electrical_type: ElectricalType::PowerIn, supply_range: None, alternates: vec![] },
        ],
    );
    h.register_part(
        "ldo-5-to-3v3",
        "LDO 5V to 3.3V",
        &[
            PinSpec {
                number: "1",
                name: pin_names[0],
                electrical_type: ElectricalType::PowerIn,
                supply_range: Some(("3.8 V", "6 V")),
                alternates: vec![],
            },
            PinSpec { number: "2", name: pin_names[1], electrical_type: ElectricalType::PowerOut, supply_range: None, alternates: vec![] },
            PinSpec { number: "3", name: pin_names[2], electrical_type: ElectricalType::PowerIn, supply_range: None, alternates: vec![] },
        ],
    );
    h.register_part(
        "load-5v",
        "5V Load",
        &[
            PinSpec {
                number: "1",
                name: pin_names[0],
                electrical_type: ElectricalType::PowerIn,
                supply_range: Some(("4.5 V", "5.5 V")),
                alternates: vec![],
            },
            PinSpec { number: "2", name: pin_names[2], electrical_type: ElectricalType::PowerIn, supply_range: None, alternates: vec![] },
        ],
    );
    h.register_part(
        "load-3v3",
        "3.3V Load",
        &[
            PinSpec {
                number: "1",
                name: pin_names[0],
                electrical_type: ElectricalType::PowerIn,
                supply_range: Some(("3.0 V", "3.6 V")),
                alternates: vec![],
            },
            PinSpec { number: "2", name: pin_names[2], electrical_type: ElectricalType::PowerIn, supply_range: None, alternates: vec![] },
        ],
    );

    let j1 = h.place_part("dc-input", part_refs[0], "24V_IN");
    let u1 = h.place_part("buck-24-to-5", part_refs[1], "BUCK_5V");
    let u2 = h.place_part("ldo-5-to-3v3", part_refs[2], "LDO_3V3");
    let u3 = h.place_part("load-5v", part_refs[3], "LOAD_5V");
    let u4 = h.place_part("load-3v3", part_refs[4], "LOAD_3V3_A");
    let u5 = h.place_part("load-3v3", part_refs[5], "LOAD_3V3_B");

    // Wire 24 V rail, 5 V rail, 3.3 V rail and return net.
    h.connect(&j1, "1", &u1, "1");
    h.connect(&u1, "2", &u2, "1");
    h.connect(&u1, "2", &u3, "1");
    h.connect(&u2, "2", &u4, "1");
    h.connect(&u2, "2", &u5, "1");

    h.connect(&j1, "2", &u1, "3");
    h.connect(&u1, "3", &u2, "3");
    h.connect(&u2, "3", &u3, "2");
    h.connect(&u3, "2", &u4, "2");
    h.connect(&u4, "2", &u5, "2");

    // Name nets and attach explicit working-voltage rules.
    h.label_pin(&j1, "2", rail_names[0]);
    h.label_pin(&j1, "1", rail_names[1]);
    h.label_pin(&u1, "2", rail_names[2]);
    h.label_pin(&u2, "2", rail_names[3]);

    let gnd_id = h.promote_pin(&j1, "2");
    let v24_id = h.promote_pin(&j1, "1");
    let v5_id = h.promote_pin(&u1, "2");
    let v3v3_id = h.promote_pin(&u2, "2");

    h.set_net_voltage_vs_earth(gnd_id, "0");
    h.set_net_voltage_vs_net(v24_id, "24", gnd_id);
    h.set_net_voltage_vs_net(v5_id, "5", gnd_id);
    h.set_net_voltage_vs_net(v3v3_id, "3.3", gnd_id);

    h
}

#[test]
fn required_fixture_has_three_rails_two_converters_three_loads_and_byte_identical_json() {
    let mut h = build_required_fixture(["GND", "+24V", "+5V", "+3V3"], ["J1", "U1", "U2", "U3", "U4", "U5"], ["VIN", "VOUT", "GND"]);

    let before_snap = h.session.snapshot().unwrap();
    let before_rev = h.session.revision();
    let before_undo = h.session.available("edit.undo");
    let before_redo = h.session.available("edit.redo");

    let first = h.session.execute(POWER_TREE, &json!({})).unwrap();
    let second = h.session.execute(POWER_TREE, &json!({})).unwrap();

    // Two runs must be byte-identical and leave authored state and undo history untouched.
    assert_eq!(serde_json::to_vec(&first).unwrap(), serde_json::to_vec(&second).unwrap());
    assert!(Arc::ptr_eq(&before_snap, &h.session.snapshot().unwrap()));
    assert_eq!(h.session.revision(), before_rev);
    assert_eq!(h.session.available("edit.undo"), before_undo);
    assert_eq!(h.session.available("edit.redo"), before_redo);

    let tree = &first["power_tree"];
    assert_eq!(tree["version"], json!(REPORT_VERSION));
    assert_eq!(
        tree["summary"],
        json!({
            "rails": 3,
            "converters": 2,
            "loads": 3,
            "sources": 1,
            "reference_nets": 1,
            "unresolved": 0,
            "voltage_warnings": 0
        })
    );
    assert_eq!(tree["rails"].as_array().unwrap().len(), 3);
    assert_eq!(tree["converters"].as_array().unwrap().len(), 2);
    assert_eq!(tree["loads"].as_array().unwrap().len(), 3);
    assert_eq!(tree["sources"].as_array().unwrap().len(), 1);
    assert_eq!(tree["reference_nets"].as_array().unwrap().len(), 1);
    assert_eq!(tree["unresolved"].as_array().unwrap().len(), 0);

    // Verify exact hierarchical tree: +24V -> U1 -> +5V -> [U3, U2 -> +3V3 -> [U4, U5]].
    let roots = tree["roots"].as_array().unwrap();
    assert_eq!(roots.len(), 1);
    let r24 = &roots[0];
    assert_eq!(r24["name"], "+24V");
    assert_eq!(r24["voltage"]["magnitude"], json!({"value": "24", "unit": "V"}));
    assert_eq!(r24["voltage"]["basis"], "dc");
    assert_eq!(r24["voltage"]["reference"]["kind"], "net");
    assert_eq!(r24["voltage"]["reference"]["name"], "GND");
    assert_eq!(r24["sources"][0]["reference"], "J1");
    assert_eq!(r24["loads"].as_array().unwrap().len(), 0);

    let buck = &r24["converters"][0];
    assert_eq!(buck["reference"], "U1");
    assert_eq!(
        buck["input_terminals"][0]["supply_range"],
        json!({
            "supply_min": {"value": "6", "unit": "V"},
            "supply_max": {"value": "36", "unit": "V"}
        })
    );
    assert_eq!(buck["outputs"].as_array().unwrap().len(), 1);

    let r5 = &buck["outputs"][0];
    assert_eq!(r5["name"], "+5V");
    assert_eq!(r5["voltage"]["magnitude"], json!({"value": "5", "unit": "V"}));
    assert_eq!(r5["loads"].as_array().unwrap().len(), 1);
    assert_eq!(r5["loads"][0]["reference"], "U3");
    assert_eq!(
        r5["loads"][0]["terminals"][0]["supply_range"],
        json!({
            "supply_min": {"value": "4.5", "unit": "V"},
            "supply_max": {"value": "5.5", "unit": "V"}
        })
    );

    let ldo = &r5["converters"][0];
    assert_eq!(ldo["reference"], "U2");
    assert_eq!(
        ldo["input_terminals"][0]["supply_range"],
        json!({
            "supply_min": {"value": "3.8", "unit": "V"},
            "supply_max": {"value": "6", "unit": "V"}
        })
    );
    assert_eq!(ldo["outputs"].as_array().unwrap().len(), 1);

    let r3v3 = &ldo["outputs"][0];
    assert_eq!(r3v3["name"], "+3V3");
    assert_eq!(r3v3["voltage"]["magnitude"], json!({"value": "3.3", "unit": "V"}));
    let loads_3v3 = r3v3["loads"].as_array().unwrap();
    assert_eq!(loads_3v3.len(), 2);
    assert_eq!(loads_3v3[0]["reference"], "U4");
    assert_eq!(loads_3v3[1]["reference"], "U5");
    assert_eq!(r3v3["converters"].as_array().unwrap().len(), 0);
}

#[test]
fn opaque_names_yield_identical_power_tree_topology() {
    let mut h = build_required_fixture(["N_ZERO", "N_ALPHA", "N_BETA", "N_GAMMA"], ["X1", "X2", "X3", "X4", "X5", "X6"], ["A", "B", "C"]);
    let reply = h.session.execute(POWER_TREE, &json!({})).unwrap();
    let tree = &reply["power_tree"];
    assert_eq!(
        tree["summary"],
        json!({
            "rails": 3,
            "converters": 2,
            "loads": 3,
            "sources": 1,
            "reference_nets": 1,
            "unresolved": 0,
            "voltage_warnings": 0
        })
    );
    assert_eq!(tree["roots"].as_array().unwrap().len(), 1);
    assert_eq!(tree["roots"][0]["name"], "N_ALPHA");
    assert_eq!(tree["roots"][0]["converters"][0]["outputs"][0]["name"], "N_BETA");
    assert_eq!(tree["roots"][0]["converters"][0]["outputs"][0]["converters"][0]["outputs"][0]["name"], "N_GAMMA");
    assert_eq!(tree["reference_nets"][0]["name"], "N_ZERO");
}

#[test]
fn never_guesses_from_names_and_surfaces_missing_evidence() {
    let mut h = Harness::new();
    h.register_part(
        "unrated-load",
        "Unrated Load",
        &[
            PinSpec { number: "1", name: "VDD", electrical_type: ElectricalType::PowerIn, supply_range: None, alternates: vec![] },
            PinSpec { number: "2", name: "GND", electrical_type: ElectricalType::PowerIn, supply_range: None, alternates: vec![] },
        ],
    );
    h.register_part(
        "unknown-chip",
        "Unknown Chip",
        &[PinSpec { number: "1", name: "VCC_5V", electrical_type: ElectricalType::Unspecified, supply_range: None, alternates: vec![] }],
    );
    h.register_part(
        "passive-cap",
        "Passive Cap",
        &[
            PinSpec { number: "1", name: "1", electrical_type: ElectricalType::Passive, supply_range: None, alternates: vec![] },
            PinSpec { number: "2", name: "2", electrical_type: ElectricalType::Passive, supply_range: None, alternates: vec![] },
        ],
    );

    let load = h.place_part("unrated-load", "U1", "IC");
    let unknown = h.place_part("unknown-chip", "U2", "MYSTERY");
    let cap = h.place_part("passive-cap", "C1", "100nF");

    h.connect(&load, "1", &unknown, "1");
    h.connect(&load, "1", &cap, "1");
    h.connect(&load, "2", &cap, "2");
    h.label_pin(&load, "1", "+5V");
    h.label_pin(&load, "2", "GND");

    let reply = h.session.execute(POWER_TREE, &json!({})).unwrap();
    let tree = &reply["power_tree"];

    // Neither GND nor +5V has an explicit rule voltage, so GND is NOT guessed as a reference net,
    // and +5V is NOT guessed as 5 V.
    assert_eq!(tree["reference_nets"].as_array().unwrap().len(), 0);
    assert_eq!(tree["rails"].as_array().unwrap().len(), 2);
    for rail in tree["rails"].as_array().unwrap() {
        assert_eq!(rail["voltage"], Json::Null);
        assert_eq!(rail["voltage_status"], "missing");
        assert_eq!(rail["driven"], false);
    }

    // Passive capacitor C1 and unspecified-pin U2 are NOT misclassified as loads/sources/converters.
    assert_eq!(tree["sources"].as_array().unwrap().len(), 0);
    assert_eq!(tree["converters"].as_array().unwrap().len(), 0);
    assert_eq!(tree["loads"].as_array().unwrap().len(), 1);
    assert_eq!(tree["loads"][0]["reference"], "U1");

    // Missing evidence must be explicitly surfaced.
    let kinds: BTreeSet<&str> = tree["unresolved"].as_array().unwrap().iter().map(|item| item["kind"].as_str().unwrap()).collect();
    assert!(kinds.contains("missing_power_driver"));
    assert!(kinds.contains("missing_rule_voltage"));
    assert!(kinds.contains("unspecified_pin_electrical_type"));
    assert!(kinds.contains("missing_part_supply_range"));
}

#[test]
fn net_class_voltage_agreement_conflict_and_review_state() {
    let mut h = Harness::new();
    h.register_part(
        "src",
        "Src",
        &[PinSpec { number: "1", name: "OUT", electrical_type: ElectricalType::PowerOut, supply_range: None, alternates: vec![] }],
    );
    h.register_part(
        "ld",
        "Ld",
        &[PinSpec { number: "1", name: "IN", electrical_type: ElectricalType::PowerIn, supply_range: Some(("4.5 V", "5.5 V")), alternates: vec![] }],
    );
    let s1 = h.place_part("src", "J1", "SRC");
    let l1 = h.place_part("ld", "U1", "LD");
    h.connect(&s1, "1", &l1, "1");
    h.label_pin(&s1, "1", "RAIL_A");
    let rail_id = h.promote_pin(&s1, "1");

    let project_id = h.session.project().unwrap().id();
    let scope = h.session.project().unwrap().net_scope();

    let rev = h.session.revision();
    h.session.apply(net_classes::CREATE, &json!({"name": "Class5V", "rules": {}, "expected_revision": rev})).unwrap();
    let c1 = h.session.project().unwrap().net_classes().definitions.iter().find(|d| d.name == "Class5V").unwrap().id;
    let rev = h.session.revision();
    h.session
        .apply(
            nets::intent::SET,
            &json!({
                "version": 1,
                "target": {"kind": "net_class", "project": project_id, "class": c1},
                "intent": {"working_voltage": {"magnitude": {"value": "5", "unit": "V"}, "basis": "dc", "reference": {"kind": "earth"}}},
                "expected_revision": rev
            }),
        )
        .unwrap();
    let rev = h.session.revision();
    let net_target = nets::ClassTarget::Persistent { project: project_id, scope, net: rail_id };
    h.session
        .apply(
            nets::SET_CLASSES,
            &json!({
                "target": net_target,
                "classes": [c1],
                "expected_revision": rev
            }),
        )
        .unwrap();

    // Inherited cleanly from Class5V.
    let ok = h.session.execute(POWER_TREE, &json!({})).unwrap();
    assert_eq!(ok["power_tree"]["rails"][0]["voltage"]["magnitude"], json!({"value": "5", "unit": "V"}));
    assert_eq!(ok["power_tree"]["rails"][0]["voltage"]["source"]["kind"], "authored_on_net_class");
    assert_eq!(ok["power_tree"]["summary"]["unresolved"], 0);

    // Add a conflicting second net class (12 V) to the same rail: must report conflict, never pick one.
    let rev = h.session.revision();
    h.session.apply(net_classes::CREATE, &json!({"name": "Class12V", "rules": {}, "expected_revision": rev})).unwrap();
    let c2 = h.session.project().unwrap().net_classes().definitions.iter().find(|d| d.name == "Class12V").unwrap().id;
    let rev = h.session.revision();
    h.session
        .apply(
            nets::intent::SET,
            &json!({
                "version": 1,
                "target": {"kind": "net_class", "project": project_id, "class": c2},
                "intent": {"working_voltage": {"magnitude": {"value": "12", "unit": "V"}, "basis": "dc", "reference": {"kind": "earth"}}},
                "expected_revision": rev
            }),
        )
        .unwrap();
    let rev = h.session.revision();
    h.session
        .apply(
            nets::SET_CLASSES,
            &json!({
                "target": net_target,
                "classes": [c1, c2],
                "expected_revision": rev
            }),
        )
        .unwrap();

    let conflict = h.session.execute(POWER_TREE, &json!({})).unwrap();
    assert_eq!(conflict["power_tree"]["rails"][0]["voltage"], Json::Null);
    assert_eq!(conflict["power_tree"]["rails"][0]["voltage_status"], "conflicting_classes");
    assert_eq!(conflict["power_tree"]["unresolved"][0]["kind"], "conflicting_class_rule_voltages");

    h.set_net_voltage_vs_earth(rail_id, "5");
    let rev = h.session.revision();
    h.session.apply(nets::SET_CLASSES, &json!({"target": net_target, "classes": [c2], "expected_revision": rev})).unwrap();
    let direct = h.session.project().unwrap().power_tree(0).unwrap();
    assert!(direct.rails[0].voltage.is_none());
    assert_eq!(direct.unresolved[0].reasons, [c2.to_string(), rail_id.to_string()]);

    let rev = h.session.revision();
    h.session
        .apply(
            nets::intent::SET,
            &json!({
                "version": 1, "target": {"kind": "net_class", "project": project_id, "class": c2},
                "intent": {"working_voltage": {"magnitude": {"value": "5", "unit": "V"}, "basis": "dc",
                    "reference": {"kind": "net", "address": {"project": project_id, "scope": scope, "net": rail_id}}}},
                "expected_revision": rev
            }),
        )
        .unwrap();
    let invalid = h.session.project().unwrap().power_tree(0).unwrap();
    assert!(invalid.rails[0].voltage.is_none());
    assert!(invalid.unresolved[0].detail.contains("self-referenced"));
    assert!(invalid.unresolved[0].reasons.contains(&c2.to_string()));
}

#[test]
fn honors_alternate_pin_function_and_undo_redo_and_save_reopen() {
    let mut h = Harness::new();
    h.register_part(
        "src",
        "Src",
        &[PinSpec { number: "1", name: "OUT", electrical_type: ElectricalType::PowerOut, supply_range: None, alternates: vec![] }],
    );
    h.register_part(
        "mux-ic",
        "Mux IC",
        &[PinSpec {
            number: "1",
            name: "GPIO",
            electrical_type: ElectricalType::Input,
            supply_range: None,
            alternates: vec![("VDD_ALT", ElectricalType::PowerIn)],
        }],
    );
    let s1 = h.place_part("src", "J1", "3V3_SRC");
    let ic = h.place_part("mux-ic", "U1", "MCU");
    h.connect(&s1, "1", &ic, "1");
    h.label_pin(&s1, "1", "+3V3");
    let rail_id = h.promote_pin(&s1, "1");
    h.set_net_voltage_vs_earth(rail_id, "3.3");

    // Default pin function is Input -> 0 loads.
    let before = h.session.execute(POWER_TREE, &json!({})).unwrap();
    assert_eq!(before["power_tree"]["summary"]["loads"], 0);

    // Switch pin 1 to alternate PowerIn -> now U1 is a Load.
    let comp_id = h.session.project().unwrap().symbols().iter().find(|s| s.id() == ic).unwrap().component;
    let rev = h.session.revision();
    h.session
        .apply(
            pin_functions::SET,
            &json!({
                "target": {"part": format!("component-{comp_id}"), "terminal": "1"},
                "function": "VDD_ALT",
                "expected_revision": rev
            }),
        )
        .unwrap();
    let after = h.session.execute(POWER_TREE, &json!({})).unwrap();
    assert_eq!(after["power_tree"]["summary"]["loads"], 1);
    assert_eq!(after["power_tree"]["loads"][0]["reference"], "U1");

    // Undo restores 0 loads; redo restores 1 load.
    h.session.execute("edit.undo", &json!({})).unwrap();
    let undone = h.session.execute(POWER_TREE, &json!({})).unwrap();
    assert_eq!(undone["power_tree"]["summary"]["loads"], 0);
    h.session.execute("edit.redo", &json!({})).unwrap();
    let redone = h.session.execute(POWER_TREE, &json!({})).unwrap();
    assert_eq!(redone["power_tree"]["summary"]["loads"], 1);

    // Save/reopen roundtrip yields byte-identical power tree.
    let snap = h.session.snapshot().unwrap();
    let encoded = encode_documents(snap.clone()).unwrap();
    let reopened = decode_documents(&encoded).unwrap();
    let live_tree = snap.power_tree(h.session.revision()).unwrap();
    let reopened_tree = reopened.power_tree(h.session.revision()).unwrap();
    assert_eq!(serde_json::to_vec(&live_tree).unwrap(), serde_json::to_vec(&reopened_tree).unwrap());
}

#[test]
fn cycles_and_shared_rails_terminate_deterministically() {
    let mut h = Harness::new();
    h.register_part(
        "conv",
        "Converter",
        &[
            PinSpec { number: "1", name: "IN", electrical_type: ElectricalType::PowerIn, supply_range: Some(("3.0 V", "24 V")), alternates: vec![] },
            PinSpec { number: "2", name: "OUT", electrical_type: ElectricalType::PowerOut, supply_range: None, alternates: vec![] },
        ],
    );
    let c1 = h.place_part("conv", "U1", "CONV_A");
    let c2 = h.place_part("conv", "U2", "CONV_B");
    h.connect(&c1, "2", &c2, "1");
    h.connect(&c2, "2", &c1, "1");
    h.label_pin(&c1, "1", "RAIL_1");
    h.label_pin(&c1, "2", "RAIL_2");
    let r1 = h.promote_pin(&c1, "1");
    let r2 = h.promote_pin(&c1, "2");
    h.set_net_voltage_vs_earth(r1, "5");
    h.set_net_voltage_vs_earth(r2, "12");

    let first = h.session.execute(POWER_TREE, &json!({})).unwrap();
    let second = h.session.execute(POWER_TREE, &json!({})).unwrap();
    assert_eq!(serde_json::to_vec(&first).unwrap(), serde_json::to_vec(&second).unwrap());
    assert_eq!(first["power_tree"]["summary"]["rails"], 2);
    assert_eq!(first["power_tree"]["summary"]["converters"], 2);
    assert!(first["power_tree"]["unresolved"].as_array().unwrap().iter().any(|item| item["kind"] == "power_cycle"));
    let leaf = &first["power_tree"]["roots"][0]["converters"][0]["outputs"][0]["converters"][0]["outputs"][0];
    assert_eq!(leaf["cycle"], true);
}

fn pin(number: &str, electrical_type: ElectricalType) -> PinSpec<'_> {
    PinSpec { number, name: number, electrical_type, supply_range: None, alternates: vec![] }
}

#[test]
fn voltage_only_signal_does_not_hide_its_reference_supply() {
    let mut h = Harness::new();
    h.register_part("src", "Source", &[pin("1", ElectricalType::PowerOut), pin("2", ElectricalType::Output)]);
    h.register_part("sink", "Sink", &[pin("1", ElectricalType::PowerIn), pin("2", ElectricalType::Input)]);
    let s = h.place_part("src", "J1", "Source");
    let l = h.place_part("sink", "U1", "Sink");
    h.connect(&s, "1", &l, "1");
    h.connect(&s, "2", &l, "2");
    h.label_pin(&s, "1", "A");
    h.label_pin(&s, "2", "B");
    let a = h.promote_pin(&s, "1");
    let b = h.promote_pin(&s, "2");
    h.set_net_voltage_vs_net(b, "5", a);
    let tree = h.session.project().unwrap().power_tree(0).unwrap();
    assert_eq!(tree.summary.rails, 1);
    assert_eq!(tree.rails[0].net_id, Some(a));
    assert_eq!(tree.summary.sources, 1);
    assert_eq!(tree.summary.loads, 1);
    assert!(tree.unresolved.iter().any(|i| i.kind == UnresolvedKind::MissingPowerRole));
    assert!(!tree.unresolved.iter().any(|i| i.kind == UnresolvedKind::MissingPowerDriver));
}

#[test]
fn unspecified_contact_with_open_power_pins_reports_only_diagnostics() {
    use ElectricalType::{PowerIn, PowerOut, Unspecified};

    for pins in [
        vec![pin("1", Unspecified), pin("2", PowerIn)],
        vec![pin("1", Unspecified), pin("2", PowerOut)],
        vec![pin("1", Unspecified), pin("2", PowerIn), pin("3", PowerOut)],
    ] {
        let mut h = Harness::new();
        h.register_part("src", "Source", &[pin("1", PowerOut)]);
        h.register_part("part", "Part", &pins);
        let source = h.place_part("src", "J1", "Source");
        let part = h.place_part("part", "U1", "Part");
        h.connect(&source, "1", &part, "1");
        let tree = h.session.project().unwrap().power_tree(0).unwrap();
        assert_eq!(tree.summary.rails, 1);
        assert_eq!(tree.summary.sources, 1);
        assert_eq!(tree.summary.loads, 0);
        assert_eq!(tree.summary.converters, 0);
        assert_eq!(tree.sources.len(), 1);
        assert_eq!(tree.sources[0].reference, "J1");
        assert!(tree.loads.is_empty());
        assert!(tree.converters.is_empty());
        let root = &tree.roots[0];
        assert_eq!(root.sources.len(), 1);
        assert!(root.loads.is_empty());
        assert!(root.converters.is_empty());
        for pin in &pins {
            let kind = if pin.number == "1" { UnresolvedKind::UnspecifiedPinElectricalType } else { UnresolvedKind::DisconnectedPowerTerminal };
            assert!(
                tree.unresolved
                    .iter()
                    .any(|item| { item.kind == kind && item.reference.as_deref() == Some("U1") && item.terminal.as_deref() == Some(pin.number) })
            );
        }
    }
}

#[test]
fn open_input_is_not_an_independent_source_and_mixed_unknowns_are_visible() {
    let mut h = Harness::new();
    h.register_part("conv", "Converter", &[pin("1", ElectricalType::PowerIn), pin("2", ElectricalType::PowerOut)]);
    let mut rated = pin("1", ElectricalType::PowerIn);
    rated.supply_range = Some(("1 V", "5 V"));
    h.register_part("sink", "Sink", &[rated, pin("2", ElectricalType::Unspecified)]);
    let c = h.place_part("conv", "U1", "Converter");
    let l = h.place_part("sink", "U2", "Sink");
    h.connect(&c, "2", &l, "1");
    h.connect(&c, "2", &l, "2");
    let tree = h.session.project().unwrap().power_tree(0).unwrap();
    assert!(tree.sources.is_empty());
    assert_eq!(tree.converters.len(), 1);
    assert!(tree.converters[0].input_rails.is_empty());
    assert!(tree.loads[0].terminals[0].supply_range.is_some());
    assert!(tree.unresolved.iter().any(|i| i.kind == UnresolvedKind::DisconnectedPowerTerminal && i.terminal.as_deref() == Some("1")));
    assert!(tree.unresolved.iter().any(|i| i.kind == UnresolvedKind::UnspecifiedPinElectricalType && i.terminal.as_deref() == Some("2")));
}

#[test]
fn marker_does_not_consume_other_terminals() {
    let mut h = Harness::new();
    h.register_with_marker("mixed", "Mixed", &[pin("1", ElectricalType::PowerIn), pin("2", ElectricalType::PowerIn)], Some("1"));
    h.register_part("src", "Source", &[pin("1", ElectricalType::PowerOut), pin("2", ElectricalType::PowerOut)]);
    let s = h.place_part("src", "J1", "Source");
    let m = h.place_part("mixed", "U1", "Mixed");
    h.connect(&s, "1", &m, "1");
    h.connect(&s, "2", &m, "2");
    let tree = h.session.project().unwrap().power_tree(0).unwrap();
    assert_eq!(tree.rails.iter().map(|r| r.power_symbols.len()).sum::<usize>(), 1);
    assert_eq!(tree.loads[0].terminals[0].terminal, "2");
}

#[test]
fn wide_converter_materializes_each_output_only_once() {
    const WIDTH: usize = 512;
    let mut h = Harness::new();
    h.register_part("conv", "Converter", &[pin("1", ElectricalType::PowerIn), pin("2", ElectricalType::PowerOut)]);
    h.place_part("conv", "U1", "Converter");
    let project = h.session.project().unwrap();
    let ordinal = project.symbols()[0].component;
    let nets: Vec<_> = (0..2 * WIDTH)
        .map(|index| NetInfo {
            index,
            wired_or_named: true,
            net_id: None,
            rail_key: index.to_string(),
            name: format!("R{index}"),
            names: vec![],
            voltage: NetVoltage::Missing,
            pins: vec![],
        })
        .collect();
    let edges = ConverterEdges {
        in_by_rail: (0..WIDTH)
            .map(|i| (i, vec![TerminalPin { terminal: i.to_string(), name: None, electrical_type: ElectricalType::PowerIn, supply_range: None }]))
            .collect(),
        out_by_rail: (WIDTH..2 * WIDTH)
            .map(|i| {
                (
                    i,
                    vec![RailTerminalPin {
                        rail: i.to_string(),
                        terminal: i.to_string(),
                        name: None,
                        electrical_type: ElectricalType::PowerOut,
                        supply_range: None,
                    }],
                )
            })
            .collect(),
        out_rails: (WIDTH..2 * WIDTH).collect(),
    };
    let mut ctx = TreeBuildContext {
        expanded_converters: BTreeSet::new(),
        cycle_conv_to_rail: &BTreeSet::new(),
        cycle_rail_to_conv: &BTreeSet::new(),
        project,
        nets: &nets,
        net_names_by_id: &BTreeMap::new(),
        rail_driven: &BTreeMap::new(),
        rail_sources: &BTreeMap::new(),
        power_symbols_by_rail: &BTreeMap::new(),
        rail_loads: &BTreeMap::new(),
        rail_converters_out: &(0..WIDTH).map(|i| (i, vec![ordinal])).collect(),
        converter_data: &BTreeMap::from([(ordinal, edges)]),
    };
    let mut expanded = BTreeSet::new();
    let roots: Vec<_> = (0..WIDTH).map(|i| ctx.expand_rail(i, &mut BTreeSet::new(), &mut expanded)).collect();
    let branches: Vec<_> = roots.iter().flat_map(|r| &r.converters).collect();
    assert_eq!(branches.iter().map(|b| b.input_terminals.len()).sum::<usize>(), WIDTH);
    assert_eq!(branches.iter().map(|b| b.output_terminals.len()).sum::<usize>(), WIDTH);
    assert_eq!(branches.iter().map(|b| b.outputs.len()).sum::<usize>(), WIDTH);
    assert_eq!(branches.iter().filter(|b| b.shared_reference).count(), WIDTH - 1);
    assert!(serde_json::to_vec(&roots).unwrap().len() < 16 * 1024 * 1024);
}

#[test]
fn long_chain_round_trips_through_command_json() {
    let mut h = Harness::new();
    h.register_part("conv", "Converter", &[pin("1", ElectricalType::PowerIn), pin("2", ElectricalType::PowerOut)]);
    let mut previous = h.place_part("conv", "U1", "Converter");
    for n in 2..=36 {
        h.next_x = (n - 1) * 5_080_000;
        let next = h.place_part("conv", &format!("U{n}"), "Converter");
        h.connect(&previous, "2", &next, "1");
        previous = next;
    }
    let reply = h.session.execute(POWER_TREE, &json!({})).unwrap();
    let bytes = serde_json::to_vec(&reply).unwrap();
    let decoded: Json = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(decoded["power_tree"]["summary"]["rails"], 35);
    assert_eq!(decoded["power_tree"]["summary"]["converters"], 36);
    assert!(decoded["power_tree"]["roots"].as_array().unwrap().len() > 1);
}

#[test]
fn nine_converter_ring_reports_power_cycle_beyond_depth_limit() {
    let mut h = Harness::new();
    h.register_part("conv", "Converter", &[pin("1", ElectricalType::PowerIn), pin("2", ElectricalType::PowerOut)]);
    let mut syms = Vec::new();
    for n in 1..=9 {
        h.next_x = (n - 1) * 5_080_000;
        syms.push(h.place_part("conv", &format!("U{n}"), "Converter"));
    }
    for i in 0..9 {
        h.connect(&syms[i], "2", &syms[(i + 1) % 9], "1");
    }
    let first = h.session.execute(POWER_TREE, &json!({})).unwrap();
    let second = h.session.execute(POWER_TREE, &json!({})).unwrap();
    assert_eq!(serde_json::to_vec(&first).unwrap(), serde_json::to_vec(&second).unwrap());

    let tree = h.session.project().unwrap().power_tree(0).unwrap();
    assert_eq!(tree.summary.rails, 9);
    assert_eq!(tree.summary.converters, 9);
    assert!(tree.roots.len() > 1, "nine-rail ring must split across roots at the depth limit");
    assert!(tree.unresolved.iter().any(|item| item.kind == UnresolvedKind::PowerCycle));

    fn has_cycle_node(node: &PowerTreeNode) -> bool {
        node.cycle || node.converters.iter().any(|c| c.cycle || c.outputs.iter().any(has_cycle_node))
    }
    assert!(tree.roots.iter().any(has_cycle_node), "cycle flag must survive presentation depth truncation");
}

#[test]
fn shared_input_converter_cycle_reports_power_cycle_without_duplicating_outputs() {
    let mut h = Harness::new();
    h.register_part("src", "Source", &[pin("1", ElectricalType::PowerOut)]);
    h.register_part(
        "dual-in-conv",
        "Dual-In Converter",
        &[pin("1", ElectricalType::PowerIn), pin("2", ElectricalType::PowerIn), pin("3", ElectricalType::PowerOut)],
    );
    h.register_part("conv", "Converter", &[pin("1", ElectricalType::PowerIn), pin("2", ElectricalType::PowerOut)]);

    let j1 = h.place_part("src", "J1", "SRC");
    let u1 = h.place_part("dual-in-conv", "U1", "CONV_AB_TO_C");
    let u2 = h.place_part("conv", "U2", "CONV_C_TO_B");

    // A -> U1.1, B -> U1.2, U1.3 -> C, C -> U2.1, U2.2 -> B.
    h.connect(&j1, "1", &u1, "1");
    h.connect(&u1, "3", &u2, "1");
    h.connect(&u2, "2", &u1, "2");
    h.label_pin(&j1, "1", "A");
    h.label_pin(&u2, "2", "B");
    h.label_pin(&u1, "3", "C");

    let tree = h.session.project().unwrap().power_tree(0).unwrap();
    assert_eq!(tree.summary.rails, 3);
    assert_eq!(tree.summary.converters, 2);
    assert!(
        tree.unresolved
            .iter()
            .any(|item| item.kind == UnresolvedKind::PowerCycle && item.reference.as_deref() == Some("U1") && item.rail_name.as_deref() == Some("B")),
        "shared-input feedback cycle B -> U1 -> C -> U2 -> B must be reported: {:?}",
        tree.unresolved
    );

    fn collect_branches<'a>(node: &'a PowerTreeNode, out: &mut Vec<(&'a str, &'a ConverterBranch)>) {
        for c in &node.converters {
            out.push((node.name.as_str(), c));
            for child in &c.outputs {
                collect_branches(child, out);
            }
        }
    }
    let mut branches = Vec::new();
    for root in &tree.roots {
        collect_branches(root, &mut branches);
    }
    let u1_on_a = branches.iter().find(|(rail, c)| *rail == "A" && c.reference == "U1").unwrap().1;
    let u1_on_b = branches.iter().find(|(rail, c)| *rail == "B" && c.reference == "U1").unwrap().1;
    assert!(!u1_on_a.shared_reference && !u1_on_a.cycle);
    assert_eq!(u1_on_a.outputs.len(), 1);
    assert!(u1_on_b.shared_reference && u1_on_b.cycle);
    assert!(u1_on_b.outputs.is_empty(), "shared converter outputs must still materialize only once");
}

#[test]
fn high_pin_count_part_power_net_collects_all_terminals_cleanly() {
    const PINS: usize = 256;
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": false})).unwrap();

    let terminals: Vec<_> = (1..=PINS).map(|i| json!({"id": format!("P{i}"), "electrical_type": "power_in"})).collect();
    let unit_pins: Vec<_> = (0..PINS)
        .map(|i| {
            let col = (i % 16) as i64 - 8;
            let row = (i / 16) as i64 - 8;
            json!({"terminal": format!("P{}", i + 1), "at_nm": [col * 1_270_000, row * 1_270_000]})
        })
        .collect();
    let sym_json = json!({
        "format": "pcbcraft-symbol/4",
        "id": "big-load",
        "revision": 1,
        "name": "High Pin Count Load",
        "reference_prefix": "U",
        "default_value": "BIG_LOAD",
        "terminals": terminals,
        "units": [{
            "id": "main",
            "drawing": [{"type": "rect", "min_nm": [-11_430_000, -11_430_000], "max_nm": [10_160_000, 10_160_000]}],
            "pins": unit_pins
        }]
    });
    let documents: sources::Documents = [
        ("library.json", r#"{"format":"pcbcraft-library/1","id":"big-lib","name":"Big","license":"MIT OR Apache-2.0"}"#.to_owned()),
        ("symbols/big-load.json", sym_json.to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v))
    .collect();
    let loaded = session.execute(sources::LOAD, &json!({"source": "big-lib", "documents": documents})).unwrap();
    assert_eq!(loaded.as_array().unwrap().iter().find(|s| s["source"] == "big-lib").unwrap()["problems"], json!([]));

    let definition = session.libraries().latest_symbol("big-lib", "big-load").unwrap();
    let rev = session.revision();
    session
        .apply(
            crate::PLACE_SYMBOL,
            &json!({
                "library": "big-lib",
                "definition": "big-load",
                "definition_revision": 1,
                "definition_digest": sources::symbol_digest(&definition).unwrap(),
                "x_nm": 0,
                "y_nm": 0,
                "expected_revision": rev
            }),
        )
        .unwrap();

    // Tie all 256 pins together into one power net using 16 row wires + 1 column bus wire.
    for row in 0..16_i64 {
        let y = (row - 8) * 1_270_000;
        let rev = session.revision();
        session
            .apply(
                crate::DRAW_WIRE,
                &json!({
                    "from": {"x_nm": -8 * 1_270_000, "y_nm": y},
                    "to": {"x_nm": 7 * 1_270_000, "y_nm": y},
                    "bends": [],
                    "expected_revision": rev
                }),
            )
            .unwrap();
    }
    let rev = session.revision();
    session
        .apply(
            crate::DRAW_WIRE,
            &json!({
                "from": {"x_nm": -8 * 1_270_000, "y_nm": -8 * 1_270_000},
                "to": {"x_nm": -8 * 1_270_000, "y_nm": 7 * 1_270_000},
                "bends": [],
                "expected_revision": rev
            }),
        )
        .unwrap();

    let tree = session.project().unwrap().power_tree(session.revision()).unwrap();
    assert_eq!(tree.summary.rails, 1);
    assert_eq!(tree.summary.loads, 1);
    assert_eq!(tree.loads[0].terminals.len(), PINS);
}

#[test]
fn rejects_closed_session_and_unknown_params() {
    let mut closed = Session::default();
    assert!(closed.execute(POWER_TREE, &json!({})).is_err());

    let mut open = Session::default();
    open.apply("project.new", &json!({"create_board": false})).unwrap();
    assert!(open.execute(POWER_TREE, &json!({"extra": true})).is_err());
    let empty = open.execute(POWER_TREE, &json!({})).unwrap();
    assert_eq!(
        empty["power_tree"]["summary"],
        json!({
            "rails": 0,
            "converters": 0,
            "loads": 0,
            "sources": 0,
            "reference_nets": 0,
            "unresolved": 0,
            "voltage_warnings": 0
        })
    );
}

#[test]
fn bare_stacked_power_contact_stays_disconnected_until_wired_or_named() {
    let library_doc = json!({
        "format": "pcbcraft-library/1",
        "id": "stacked-test",
        "name": "Stacked pin test",
        "license": "MIT OR Apache-2.0"
    });
    let symbol_doc = json!({
        "format": "pcbcraft-symbol/7",
        "id": "quad-stacked-gnd",
        "revision": 1,
        "name": "Quad with stacked GND pins",
        "reference_prefix": "U",
        "default_value": "QUAD",
        "terminals": [
            {"id": "1", "name": "IN", "electrical_type": "input"},
            {"id": "2", "name": "GND", "electrical_type": "power_in"},
            {"id": "3", "name": "OUT", "electrical_type": "output"},
            {"id": "4", "name": "GND", "electrical_type": "power_in"}
        ],
        "units": [{
            "id": "main",
            "drawing": [{"type": "rect", "min_nm": [-2_540_000, -2_540_000], "max_nm": [2_540_000, 2_540_000]}],
            "pins": [
                {"terminal": "1", "at_nm": [-5_080_000, 0]},
                {"terminal": "2", "at_nm": [0, 5_080_000]},
                {"terminal": "3", "at_nm": [5_080_000, 0]},
                {"terminal": "4", "at_nm": [0, 5_080_000]}
            ]
        }]
    });

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": false})).unwrap();
    session
        .execute(
            "library.load_source",
            &json!({
                "source": "stacked-test",
                "documents": {
                    "library.json": serde_json::to_string(&library_doc).unwrap(),
                    "symbols/quad-stacked-gnd.json": serde_json::to_string(&symbol_doc).unwrap()
                }
            }),
        )
        .unwrap();

    let definition = session.libraries().symbol("stacked-test", "quad-stacked-gnd", 1).unwrap();
    let rev = session.revision();
    session
        .apply(
            crate::PLACE_SYMBOL,
            &json!({
                "library": "stacked-test",
                "definition": "quad-stacked-gnd",
                "definition_revision": 1,
                "definition_digest": sources::symbol_digest(&definition).unwrap(),
                "x_nm": 0,
                "y_nm": 0,
                "expected_revision": rev
            }),
        )
        .unwrap();

    // Bare v7 shared contact: internal contact only, no rail or load, both PowerIn pins disconnected.
    let bare = session.project().unwrap().power_tree(session.revision()).unwrap();
    assert_eq!(bare.summary.rails, 0);
    assert_eq!(bare.summary.loads, 0);
    let disconnected: Vec<_> = bare
        .unresolved
        .iter()
        .filter(|item| item.kind == UnresolvedKind::DisconnectedPowerTerminal)
        .filter_map(|item| item.terminal.as_deref())
        .collect();
    assert_eq!(disconnected, vec!["2", "4"]);

    // Attaching a wire connects the shared contact into one rail and one load with both terminals.
    let rev = session.revision();
    session
        .apply(
            crate::DRAW_WIRE,
            &json!({
                "from": {"x_nm": 0, "y_nm": 5_080_000},
                "to": {"x_nm": 2_540_000, "y_nm": 5_080_000},
                "bends": [],
                "expected_revision": rev
            }),
        )
        .unwrap();
    let wired = session.project().unwrap().power_tree(session.revision()).unwrap();
    assert_eq!(wired.summary.rails, 1);
    assert_eq!(wired.summary.loads, 1);
    let wired_terms: Vec<_> = wired.loads[0].terminals.iter().map(|t| t.terminal.as_str()).collect();
    assert_eq!(wired_terms, vec!["2", "4"]);
    assert!(!wired.unresolved.iter().any(|item| item.kind == UnresolvedKind::DisconnectedPowerTerminal));

    // Undo the wire and instead attach a net label: naming the contact also forms one rail and load.
    session.execute("edit.undo", &json!({})).unwrap();
    let sheet = session.project().unwrap().sheet_target();
    let rev = session.revision();
    session
        .apply(
            net_labels::ADD,
            &json!({
                "sheet": sheet.id(),
                "name": "GND_STACKED",
                "style": "global",
                "x_nm": 0,
                "y_nm": 5_080_000,
                "expected_revision": rev
            }),
        )
        .unwrap();
    let named = session.project().unwrap().power_tree(session.revision()).unwrap();
    assert_eq!(named.summary.rails, 1);
    assert_eq!(named.summary.loads, 1);
    let named_terms: Vec<_> = named.loads[0].terminals.iter().map(|t| t.terminal.as_str()).collect();
    assert_eq!(named_terms, vec!["2", "4"]);
    assert!(!named.unresolved.iter().any(|item| item.kind == UnresolvedKind::DisconnectedPowerTerminal));
}

#[test]
fn stale_voltage_reference_does_not_suppress_rail_and_reports_review_reason() {
    // 1. Signal B references wired return A (0 V DC vs earth + unrated PowerIn load).
    //    Splitting B retaining its UUID flags B's voltage with net_split; A must remain
    //    a rail with its load intact and B must report RuleVoltageNeedsReview.
    let mut h = Harness::new();
    h.register_part(
        "unrated-load",
        "Unrated Load",
        &[
            PinSpec { number: "1", name: "VDD", electrical_type: ElectricalType::PowerIn, supply_range: None, alternates: vec![] },
            PinSpec { number: "2", name: "SIG", electrical_type: ElectricalType::Passive, supply_range: None, alternates: vec![] },
        ],
    );
    h.register_part(
        "passive-node",
        "Passive Node",
        &[PinSpec { number: "1", name: "P", electrical_type: ElectricalType::Passive, supply_range: None, alternates: vec![] }],
    );

    let u1 = h.place_part("unrated-load", "U1", "LOAD");
    let ra = h.place_part("passive-node", "R1", "10k");
    let rb1 = h.place_part("passive-node", "R2", "10k");
    let rb2 = h.place_part("passive-node", "R3", "10k");
    let rb3 = h.place_part("passive-node", "R4", "10k");
    let rb4 = h.place_part("passive-node", "R5", "10k");

    h.connect(&u1, "1", &ra, "1");
    h.label_pin(&u1, "1", "RET_A");
    h.connect(&rb1, "1", &rb2, "1");
    h.connect(&rb2, "1", &rb3, "1");
    let middle_b = h.session.project().unwrap().wires().last().unwrap().id();
    h.connect(&rb3, "1", &rb4, "1");

    let a_id = h.promote_pin(&u1, "1");
    let b_id = h.promote_pin(&rb1, "1");
    h.set_net_voltage_vs_earth(a_id, "0");
    h.set_net_voltage_vs_net(b_id, "5", a_id);

    // While both declarations are current, A is suppressed as a reference-only return net.
    let before = h.session.project().unwrap().power_tree(h.session.revision()).unwrap();
    assert_eq!(before.summary.rails, 0);
    assert_eq!(before.summary.loads, 0);
    assert_eq!(before.summary.reference_nets, 1);
    assert_eq!(before.reference_nets[0].reason, ReferenceReason::Both);
    assert!(before.unresolved.iter().any(|item| item.kind == UnresolvedKind::MissingPowerRole));
    assert!(!before.unresolved.iter().any(|item| item.kind == UnresolvedKind::RuleVoltageNeedsReview));

    // Split B by deleting the middle wire; {rb1, rb2} retains b_id and flags net_split.
    let rev = h.session.revision();
    h.session.apply(crate::DELETE_WIRE, &json!({"wire": middle_b, "expected_revision": rev})).unwrap();

    let after = h.session.project().unwrap().power_tree(h.session.revision()).unwrap();
    assert_eq!(after.summary.rails, 1, "stale reference from B must not suppress rail A");
    assert_eq!(after.summary.loads, 1, "unrated PowerIn load on A must be retained");
    assert_eq!(after.loads[0].reference, "U1");
    assert_eq!(after.summary.reference_nets, 1, "stale reference display is preserved");
    assert_eq!(after.reference_nets[0].net_id, Some(a_id));
    assert_eq!(after.reference_nets[0].referenced_by, vec![b_id.to_string()]);

    let review_items: Vec<_> = after.unresolved.iter().filter(|item| item.kind == UnresolvedKind::RuleVoltageNeedsReview).collect();
    assert_eq!(review_items.len(), 1);
    assert_eq!(review_items[0].rail.as_deref(), Some(b_id.to_string().as_str()));
    assert_eq!(review_items[0].reasons, vec!["net_split".to_owned()]);
    assert!(after.unresolved.iter().any(|item| item.kind == UnresolvedKind::MissingPowerRole));

    // 2. Stale 0 V DC vs earth on A itself must also not suppress A even when B currently references A.
    let mut h2 = Harness::new();
    h2.register_part(
        "unrated-load",
        "Unrated Load",
        &[PinSpec { number: "1", name: "VDD", electrical_type: ElectricalType::PowerIn, supply_range: None, alternates: vec![] }],
    );
    h2.register_part(
        "passive-node",
        "Passive Node",
        &[PinSpec { number: "1", name: "P", electrical_type: ElectricalType::Passive, supply_range: None, alternates: vec![] }],
    );

    let u2 = h2.place_part("unrated-load", "U2", "LOAD");
    let ra1 = h2.place_part("passive-node", "R10", "10k");
    let ra2 = h2.place_part("passive-node", "R11", "10k");
    let ra3 = h2.place_part("passive-node", "R12", "10k");
    let rb = h2.place_part("passive-node", "R13", "10k");
    let rb_end = h2.place_part("passive-node", "R14", "10k");

    h2.connect(&u2, "1", &ra1, "1");
    h2.connect(&ra1, "1", &ra2, "1");
    let middle_a = h2.session.project().unwrap().wires().last().unwrap().id();
    h2.connect(&ra2, "1", &ra3, "1");
    h2.label_pin(&u2, "1", "RET_A2");
    h2.connect(&rb, "1", &rb_end, "1");

    let a2_id = h2.promote_pin(&u2, "1");
    let b2_id = h2.promote_pin(&rb, "1");
    h2.set_net_voltage_vs_earth(a2_id, "0");

    // Split A retaining a2_id on {u2, ra1}, then save a current reference from B to A.
    let rev2 = h2.session.revision();
    h2.session.apply(crate::DELETE_WIRE, &json!({"wire": middle_a, "expected_revision": rev2})).unwrap();
    h2.set_net_voltage_vs_net(b2_id, "5", a2_id);

    let stale_zero = h2.session.project().unwrap().power_tree(h2.session.revision()).unwrap();
    assert_eq!(stale_zero.summary.rails, 1, "stale 0 V earth rule on A must not suppress rail A");
    assert_eq!(stale_zero.summary.loads, 1);
    assert_eq!(stale_zero.loads[0].reference, "U2");
    let rail_voltage = stale_zero.rails[0].voltage.as_ref().expect("stale voltage preserved for display");
    assert_eq!(rail_voltage.review, "needs_review");
    assert_eq!(rail_voltage.reasons, vec!["net_split".to_owned()]);
    let a2_reviews: Vec<_> = stale_zero.unresolved.iter().filter(|item| item.kind == UnresolvedKind::RuleVoltageNeedsReview).collect();
    assert_eq!(a2_reviews.len(), 1);
    assert_eq!(a2_reviews[0].rail.as_deref(), Some(a2_id.to_string().as_str()));
    assert_eq!(a2_reviews[0].reasons, vec!["net_split".to_owned()]);
}

#[test]
fn self_loop_converter_does_not_mask_larger_power_cycle() {
    fn has_cycle_node(node: &PowerTreeNode) -> bool {
        node.cycle || node.converters.iter().any(|c| c.cycle || c.outputs.iter().any(has_cycle_node))
    }

    // Topology: self-loop converter takes inputs A and B and drives A;
    // the second converter takes input A and drives B, forming A -> C2 -> B -> C1 -> A.
    // Test both converter reference orderings so the self-loop converter sorts first in one
    // run and second in the other.
    for (self_loop_ref, bridge_ref) in [("U1", "U2"), ("U2", "U1")] {
        let mut h = Harness::new();
        h.register_part(
            "dual-in-conv",
            "Dual-In Converter",
            &[pin("1", ElectricalType::PowerIn), pin("2", ElectricalType::PowerIn), pin("3", ElectricalType::PowerOut)],
        );
        h.register_part("conv", "Converter", &[pin("1", ElectricalType::PowerIn), pin("2", ElectricalType::PowerOut)]);

        let self_loop = h.place_part("dual-in-conv", self_loop_ref, "SELF_LOOP");
        let bridge = h.place_part("conv", bridge_ref, "BRIDGE");

        // Rail A connects self_loop.1 (PowerIn), self_loop.3 (PowerOut), and bridge.1 (PowerIn).
        h.connect(&self_loop, "1", &self_loop, "3");
        h.connect(&self_loop, "3", &bridge, "1");
        h.label_pin(&self_loop, "1", "A");
        // Rail B connects bridge.2 (PowerOut) and self_loop.2 (PowerIn).
        h.connect(&bridge, "2", &self_loop, "2");
        h.label_pin(&bridge, "2", "B");

        let first = h.session.execute(POWER_TREE, &json!({})).unwrap();
        let second = h.session.execute(POWER_TREE, &json!({})).unwrap();
        assert_eq!(serde_json::to_vec(&first).unwrap(), serde_json::to_vec(&second).unwrap());

        let tree = h.session.project().unwrap().power_tree(0).unwrap();
        assert_eq!(tree.summary.rails, 2, "ordering ({self_loop_ref}, {bridge_ref})");
        assert_eq!(tree.summary.converters, 2, "ordering ({self_loop_ref}, {bridge_ref})");
        assert!(
            tree.unresolved.iter().any(|item| {
                item.kind == UnresolvedKind::SelfLoopConverter
                    && item.reference.as_deref() == Some(self_loop_ref)
                    && item.rail_name.as_deref() == Some("A")
            }),
            "direct self-loop finding must remain for ordering ({self_loop_ref}, {bridge_ref}): {:?}",
            tree.unresolved
        );
        assert!(
            tree.unresolved.iter().any(|item| item.kind == UnresolvedKind::PowerCycle && item.reference.as_deref() == Some(self_loop_ref)),
            "larger cycle A -> {bridge_ref} -> B -> {self_loop_ref} -> A must be reported for ordering ({self_loop_ref}, {bridge_ref}): {:?}",
            tree.unresolved
        );
        assert!(tree.roots.iter().any(has_cycle_node), "hierarchy cycle flag must be set for ordering ({self_loop_ref}, {bridge_ref})");
    }

    // Control: a direct self-loop without any multi-rail feedback loop must report only
    // SelfLoopConverter and must not emit PowerCycle or hierarchy cycle flags.
    let mut h = Harness::new();
    h.register_part("src", "Source", &[pin("1", ElectricalType::PowerOut)]);
    h.register_part(
        "dual-in-conv",
        "Dual-In Converter",
        &[pin("1", ElectricalType::PowerIn), pin("2", ElectricalType::PowerIn), pin("3", ElectricalType::PowerOut)],
    );
    let j1 = h.place_part("src", "J1", "SRC");
    let u1 = h.place_part("dual-in-conv", "U1", "SELF_ONLY");
    h.connect(&j1, "1", &u1, "1");
    h.label_pin(&j1, "1", "A");
    h.connect(&u1, "2", &u1, "3");
    h.label_pin(&u1, "3", "B");

    let tree = h.session.project().unwrap().power_tree(0).unwrap();
    assert_eq!(tree.summary.rails, 2);
    assert_eq!(tree.summary.converters, 1);
    assert!(tree.unresolved.iter().any(|item| {
        item.kind == UnresolvedKind::SelfLoopConverter && item.reference.as_deref() == Some("U1") && item.rail_name.as_deref() == Some("B")
    }));
    assert!(!tree.unresolved.iter().any(|item| item.kind == UnresolvedKind::PowerCycle), "unexpected PowerCycle: {:?}", tree.unresolved);
    assert!(!tree.roots.iter().any(has_cycle_node), "direct self-loop alone must not set hierarchy cycle flags");
}

#[test]
fn finished_output_in_same_scc_does_not_report_false_parent_cycle() {
    // Source X feeds U1 (inputs X, B; outputs A, B with A sorting before B),
    // and U2 takes A and drives B. DFS enters U1 from X, follows A -> U2 -> B,
    // marks B -> U1 as feedback, and finishes B. When U1 then visits its second
    // output B, B is already Finished and nothing returns to X, so U1 -> B must
    // remain a shared_reference stub with no false X-to-B PowerCycle finding.
    let mut h = Harness::new();
    h.register_part("src", "Source", &[pin("1", ElectricalType::PowerOut)]);
    h.register_part(
        "dual-in-dual-out",
        "Dual-In Dual-Out Converter",
        &[
            pin("1", ElectricalType::PowerIn),
            pin("2", ElectricalType::PowerOut),
            pin("3", ElectricalType::PowerIn),
            pin("4", ElectricalType::PowerOut),
        ],
    );
    h.register_part("conv", "Converter", &[pin("1", ElectricalType::PowerIn), pin("2", ElectricalType::PowerOut)]);

    let j1 = h.place_part("src", "J1", "SRC");
    let u1 = h.place_part("dual-in-dual-out", "U1", "MAIN");
    let u2 = h.place_part("conv", "U2", "BRIDGE");

    // Rail X: J1.1 -> U1.1
    h.connect(&j1, "1", &u1, "1");
    h.label_pin(&j1, "1", "X");
    // Rail A: U1.2 -> U2.1
    h.connect(&u1, "2", &u2, "1");
    h.label_pin(&u1, "2", "A");
    // Rail B: U2.2 -> U1.3 and U1.4 (direct self-loop on U1 for B)
    h.connect(&u2, "2", &u1, "3");
    h.connect(&u1, "3", &u1, "4");
    h.label_pin(&u1, "4", "B");

    let first = h.session.execute(POWER_TREE, &json!({})).unwrap();
    let second = h.session.execute(POWER_TREE, &json!({})).unwrap();
    assert_eq!(serde_json::to_vec(&first).unwrap(), serde_json::to_vec(&second).unwrap());

    let tree = h.session.project().unwrap().power_tree(0).unwrap();
    assert_eq!(tree.summary.rails, 3);
    assert_eq!(tree.summary.converters, 2);

    assert!(
        tree.unresolved.iter().any(|item| {
            item.kind == UnresolvedKind::SelfLoopConverter && item.reference.as_deref() == Some("U1") && item.rail_name.as_deref() == Some("B")
        }),
        "direct self-loop on U1/B must remain: {:?}",
        tree.unresolved
    );

    let power_cycles: Vec<_> = tree.unresolved.iter().filter(|item| item.kind == UnresolvedKind::PowerCycle).collect();
    assert_eq!(power_cycles.len(), 1, "only B -> U1 feedback cycle should be reported: {:?}", power_cycles);
    assert_eq!(power_cycles[0].reference.as_deref(), Some("U1"));
    assert_eq!(power_cycles[0].rail_name.as_deref(), Some("B"));
    assert!(!power_cycles[0].detail.contains("from X"), "must not report a false cycle from X back to B: {:?}", power_cycles[0].detail);

    let root_x = tree.roots.iter().find(|r| r.name == "X").expect("X should be a root rail");
    assert_eq!(root_x.converters.len(), 1);
    let u1_branch = &root_x.converters[0];
    assert_eq!(u1_branch.reference, "U1");
    assert!(!u1_branch.cycle);
    assert!(!u1_branch.shared_reference);
    assert_eq!(u1_branch.outputs.len(), 2);

    let rail_a = &u1_branch.outputs[0];
    assert_eq!(rail_a.name, "A");
    assert!(!rail_a.cycle);
    assert!(!rail_a.shared_reference);
    assert_eq!(rail_a.converters.len(), 1);
    let u2_branch = &rail_a.converters[0];
    assert_eq!(u2_branch.reference, "U2");
    assert_eq!(u2_branch.outputs.len(), 1);
    let rail_b = &u2_branch.outputs[0];
    assert_eq!(rail_b.name, "B");
    assert!(!rail_b.cycle);
    assert!(!rail_b.shared_reference);
    let b_to_u1 = rail_b.converters.iter().find(|c| c.reference == "U1").expect("B should list feedback converter U1");
    assert!(b_to_u1.cycle, "B -> U1 feedback flag must remain set");
    assert!(b_to_u1.shared_reference);

    let direct_b = &u1_branch.outputs[1];
    assert_eq!(direct_b.name, "B");
    assert!(!direct_b.cycle, "U1's direct B output must not be emitted as a cycle stub");
    assert!(direct_b.shared_reference, "U1's direct B output should be a shared_reference stub");
}
