use super::*;
use crate::{
    CONNECT_PINS, Session,
    authoring::{Action, Item, Kind, Primitive, Session as AuthoringSession, publishing::new_library},
    erc,
    library::{
        parts::{CATEGORY_FORMAT, Category, CategoryBinding, Field, FieldType, Package, Quantity, Reference},
        sources,
    },
    net_classes, net_labels, nets,
    part_authoring::Record as Draft,
    part_instances::PLACE_PART,
    persistence::{decode_documents, encode_documents},
    schematic::{ElectricalType, Point},
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const LIB: &str = "supply-range-test";
const LICENSE: &str = "MIT OR Apache-2.0";

struct PinSpec<'a> {
    number: &'a str,
    name: &'a str,
    electrical_type: ElectricalType,
    supply_range: Option<(&'a str, &'a str)>,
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
        let category = Category {
            format: CATEGORY_FORMAT.into(),
            library: LIB.into(),
            id: "ic".into(),
            revision: 1,
            name: "IC".into(),
            license: LICENSE.into(),
            fields: BTreeMap::from([(
                UVLO_FIELD.into(),
                Field { name: "Input UVLO".into(), value_type: FieldType::Quantity { quantity: Quantity::Voltage, unit: "V".into() } },
            )]),
        };
        let documents = sources::Documents::from([
            ("library.json".into(), new_library(LIB, "Supply range fixture", LICENSE).unwrap()),
            ("categories/ic.json".into(), category.encode().unwrap()),
        ]);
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

    fn register_part(&mut self, id: &str, name: &str, pins: &[PinSpec<'_>], uvlo_v: Option<&str>) {
        let mut symbol = Item::new(Kind::Symbol).unwrap();
        symbol.id = id.into();
        symbol.name = name.into();
        symbol.objects.clear();
        for (idx, pin) in pins.iter().enumerate().take(3) {
            symbol.objects.insert(
                (idx + 1) as u64,
                Primitive::Pin {
                    number: pin.number.into(),
                    name: Some(pin.name.into()),
                    electrical_type: pin.electrical_type,
                    alternates: Vec::new(),
                    at: Point { x_nm: 0, y_nm: (idx as i64) * 2_540_000 },
                    appearance: Some(crate::schematic::PinAppearance::default()),
                },
            );
        }
        self.publish_item(symbol);

        let mut draft = Draft::new_part(Reference { library: LIB.into(), id: id.into(), revision: 1 }).unwrap();
        let Draft::Part(part) = &mut draft else { panic!("expected generic part draft") };
        part.id = id.into();
        part.name = name.into();
        part.category = Some(CategoryBinding { definition: Reference { library: LIB.into(), id: "ic".into(), revision: 1 }, primary_value: None });
        for pin in pins {
            if let Some((min, max)) = pin.supply_range {
                part.set_supply_range(pin.number, min, max).unwrap();
            }
        }
        if let Some(v) = uvlo_v {
            part.fixed_parameters.insert(UVLO_FIELD.into(), Value::Quantity { value: v.into(), unit: "V".into() });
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
        panic!("promoted net id not found");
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

    /// Name the net at a pin and declare its DC working voltage against `reference`, or Earth.
    fn declare(&mut self, sym_id: &str, pin_number: &str, value: &str, reference: Option<Uuid>) -> Uuid {
        let net = self.promote_pin(sym_id, pin_number);
        let project = self.session.project().unwrap();
        let address = |net: Uuid| json!({"project": project.id(), "scope": project.net_scope(), "net": net});
        let reference = reference.map_or_else(|| json!({"kind": "earth"}), |net| json!({"kind": "net", "address": address(net)}));
        let voltage = json!({"magnitude": {"value": value, "unit": "V"}, "basis": "dc", "reference": reference});
        let params = json!({
            "version": 1,
            "target": {"kind": "net", "address": address(net)},
            "intent": {"working_voltage": voltage},
            "expected_revision": self.session.revision()
        });
        self.session.apply(nets::intent::SET, &params).unwrap();
        net
    }
}

#[test]
fn supply_above_max_below_min_below_uvlo_and_inclusive_boundaries() {
    let mut h = Harness::new();
    h.register_part("src", "Supply", &[PinSpec { number: "1", name: "VOUT", electrical_type: ElectricalType::PowerOut, supply_range: None }], None);
    h.register_part(
        "mcu-3v3",
        "MCU 1.8..3.6V",
        &[PinSpec { number: "1", name: "VDD", electrical_type: ElectricalType::PowerIn, supply_range: Some(("1.8 V", "3.6 V")) }],
        Some("2"),
    );

    // 5 V rail on 3.6 V max input -> supply_above_max naming both values.
    let s1 = h.place_part("src", "U1", "SRC5V");
    let l1 = h.place_part("mcu-3v3", "U2", "MCU");
    h.connect(&s1, "1", &l1, "1");
    h.label_pin(&s1, "1", "+5V");
    let n5 = h.promote_pin(&s1, "1");
    h.set_net_voltage_vs_earth(n5, "5");

    let r = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!((r.total_within_range, r.total_findings, r.total_errors), (0, 1, 1));
    assert_eq!(r.findings[0].rule, SUPPLY_ABOVE_MAX);
    assert!(r.findings[0].message.contains("3.6 V") && r.findings[0].message.contains("5 V"));

    // Inclusive boundary: 3.6 V passes.
    h.set_net_voltage_vs_earth(n5, "3.6");
    let r = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!((r.total_within_range, r.total_findings), (1, 0));

    // Below UVLO (1.9 V is >= 1.8 V supply_min, but < 2.0 V UVLO) -> supply_below_uvlo.
    h.set_net_voltage_vs_earth(n5, "1.9");
    let r = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!((r.total_within_range, r.total_findings, r.total_errors), (0, 1, 1));
    assert_eq!(r.findings[0].rule, SUPPLY_BELOW_UVLO);
    assert!(r.findings[0].message.contains("1.9 V") && r.findings[0].message.contains("2 V"));

    // Below supply_min (1.5 V < 1.8 V and < 2.0 V UVLO) -> both findings reported.
    h.set_net_voltage_vs_earth(n5, "1.5");
    let r = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!(r.total_findings, 2);
    assert!(r.findings.iter().any(|f| f.rule == SUPPLY_BELOW_MIN));
    assert!(r.findings.iter().any(|f| f.rule == SUPPLY_BELOW_UVLO));

    // Inclusive UVLO boundary: 2.0 V passes.
    h.set_net_voltage_vs_earth(n5, "2");
    let r = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!((r.total_within_range, r.total_findings), (1, 0));
}

#[test]
fn missing_voltage_and_missing_bounds_reported_as_not_checked_and_reopen_round_trips() {
    let mut h = Harness::new();
    h.register_part("src", "Supply", &[PinSpec { number: "1", name: "VOUT", electrical_type: ElectricalType::PowerOut, supply_range: None }], None);
    h.register_part(
        "load-rated",
        "Rated",
        &[PinSpec { number: "1", name: "VDD", electrical_type: ElectricalType::PowerIn, supply_range: Some(("1.8 V", "3.6 V")) }],
        None,
    );
    h.register_part(
        "load-unrated",
        "Unrated",
        &[PinSpec { number: "1", name: "VDD", electrical_type: ElectricalType::PowerIn, supply_range: None }],
        None,
    );

    let s1 = h.place_part("src", "U1", "SRC");
    let l1 = h.place_part("load-rated", "U2", "RATED");
    let l2 = h.place_part("load-unrated", "U3", "UNRATED");
    h.connect(&s1, "1", &l1, "1");
    h.connect(&s1, "1", &l2, "1");
    h.label_pin(&s1, "1", "VUNSTATED");

    let r = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!((r.total_within_range, r.total_findings, r.total_not_checked), (0, 0, 2));
    assert!(r.not_checked.iter().any(|n| n.reason == Reason::MissingRailVoltage && n.reference.as_deref() == Some("U2")));
    assert!(r.not_checked.iter().any(|n| n.reason == Reason::MissingSupplyRange && n.reference.as_deref() == Some("U3")));

    // Set 5 V, waive, undo, and reopen.
    let net_id = h.promote_pin(&s1, "1");
    h.set_net_voltage_vs_earth(net_id, "5");
    h.session.execute(erc::RUN, &json!({})).unwrap();
    let key = h.session.erc_report().unwrap().0.supply_range().unwrap().findings[0].key.clone();
    h.session
        .apply(erc::waivers::WAIVE, &json!({"finding": {"key": key}, "reason": "Verified tolerant", "expected_revision": h.session.revision()}))
        .unwrap();
    assert_eq!(h.session.execute(erc::REPORT, &json!({})).unwrap()["status"], "stale");

    h.session.apply("edit.undo", &json!({})).unwrap();
    let encoded = encode_documents(h.session.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&encoded).unwrap();
    let r = check(&reopened, 0);
    assert_eq!((r.total_findings, r.total_errors), (1, 1));
    assert_eq!(r.findings[0].rule, SUPPLY_ABOVE_MAX);
}

/// A ground pin on a declared 0 V return leaves UVLO tied to the one supply input, whether the rail
/// is declared against Earth or against that return. An undeclared ground keeps it unchecked.
#[test]
fn a_declared_ground_return_does_not_hide_uvlo() {
    let mut h = Harness::new();
    let ground = || PinSpec { number: "2", name: "GND", electrical_type: ElectricalType::PowerIn, supply_range: None };
    let source = [PinSpec { number: "1", name: "VOUT", electrical_type: ElectricalType::PowerOut, supply_range: None }, ground()];
    let load = [PinSpec { number: "1", name: "VDD", electrical_type: ElectricalType::PowerIn, supply_range: Some(("1.8 V", "3.6 V")) }, ground()];
    h.register_part("source", "Supply", &source, None);
    h.register_part("mcu", "MCU", &load, Some("2"));
    let u1 = h.place_part("source", "U1", "SRC");
    let u2 = h.place_part("mcu", "U2", "MCU");
    for symbol in [&u1, &u2] {
        h.label_pin(symbol, "1", "VDD");
        h.label_pin(symbol, "2", "GND");
    }

    h.declare(&u1, "1", "1.9", None);
    let r = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!(r.total_findings, 0);
    assert!(r.not_checked.iter().any(|n| n.reason == Reason::AmbiguousMultiRailUvlo && n.terminal.as_deref() == Some("1")));

    // Rated inputs of an unpopulated load and converter must not turn GND into a second supply.
    let converter = [
        PinSpec { number: "1", name: "VIN", electrical_type: ElectricalType::PowerIn, supply_range: Some(("1 V", "5 V")) },
        PinSpec { number: "2", name: "VOUT", electrical_type: ElectricalType::PowerOut, supply_range: None },
    ];
    h.register_part("converter", "Converter", &converter, None);
    let optional_load = h.place_part("mcu", "U3", "OPTION");
    let optional_converter = h.place_part("converter", "U4", "OPTION");
    h.label_pin(&optional_converter, "2", "VDD");
    for symbol in [&optional_load, &optional_converter] {
        h.label_pin(symbol, "1", "GND");
        let attributes = json!({
            "do_not_populate": true, "exclude_from_bom": false, "exclude_from_board": false,
            "exclude_from_simulation": false, "exclude_from_position_files": false
        });
        let params = json!({"symbol": symbol, "metadata": {"fields": {}, "attributes": attributes}, "expected_revision": h.session.revision()});
        h.session.apply(crate::SET_SYMBOL_FIELDS, &params).unwrap();
    }
    let ground = h.declare(&u1, "2", "0", None);
    for reference in [None, Some(ground)] {
        h.declare(&u1, "1", "1.9", reference);
        let r = check(h.session.project().unwrap(), h.session.revision());
        assert_eq!((r.total_findings, r.total_not_checked), (1, 0), "{reference:?}: {:?}", r.not_checked);
        assert_eq!(r.findings[0].rule, SUPPLY_BELOW_UVLO);
        assert_eq!(r.findings[0].consumer.reference, "U2");
        let tree = h.session.project().unwrap().power_tree(h.session.revision()).unwrap();
        assert!(tree.return_rails().contains(ground.to_string().as_str()));
    }
}

/// A passive reference net is not in the rail list. Its class conflict must survive projection
/// even though the same 3.3 V supply was acceptable before the classes were assigned.
#[test]
fn conflicting_reference_is_not_an_unstated_return() {
    let mut h = Harness::new();
    let source = [
        PinSpec { number: "1", name: "VOUT", electrical_type: ElectricalType::PowerOut, supply_range: None },
        PinSpec { number: "2", name: "REF", electrical_type: ElectricalType::Passive, supply_range: None },
    ];
    let load = [PinSpec { number: "1", name: "VDD", electrical_type: ElectricalType::PowerIn, supply_range: Some(("1.8 V", "3.6 V")) }];
    h.register_part("source", "Supply", &source, None);
    h.register_part("mcu", "MCU", &load, None);
    let u1 = h.place_part("source", "U1", "SRC");
    let u2 = h.place_part("mcu", "U2", "MCU");
    h.connect(&u1, "1", &u2, "1");
    h.label_pin(&u1, "1", "VDD");
    h.label_pin(&u1, "2", "REF");
    let reference = h.promote_pin(&u1, "2");
    h.declare(&u1, "1", "3.3", Some(reference));
    let project = h.session.project().unwrap();
    let id = project.id();
    let target = nets::ClassTarget::Persistent { project: id, scope: project.net_scope(), net: reference };
    assert_eq!(check(project, h.session.revision()).total_within_range, 1);

    let mut classes = Vec::new();
    for value in ["0", "5"] {
        let name = format!("Class{value}V");
        let create = json!({"name": name, "rules": {}, "expected_revision": h.session.revision()});
        h.session.apply(net_classes::CREATE, &create).unwrap();
        let class = h.session.project().unwrap().net_classes().definitions.iter().find(|d| d.name == name).unwrap().id;
        let params = json!({
            "version": 1, "target": {"kind": "net_class", "project": id, "class": class},
            "intent": {"working_voltage": {"magnitude": {"value": value, "unit": "V"}, "basis": "dc", "reference": {"kind": "earth"}}},
            "expected_revision": h.session.revision()
        });
        h.session.apply(nets::intent::SET, &params).unwrap();
        classes.push(class);
    }
    let assign = json!({"target": target, "classes": classes, "expected_revision": h.session.revision()});
    h.session.apply(nets::SET_CLASSES, &assign).unwrap();
    let project = h.session.project().unwrap();
    let tree = project.power_tree(h.session.revision()).unwrap();
    assert_eq!(tree.rails.len(), 1);
    assert_eq!(tree.reference_nets[0].voltage_status, VoltageStatus::ConflictingClasses);
    assert!(tree.reference_nets[0].voltage.is_none());
    let report = check(project, h.session.revision());
    assert_eq!((report.total_within_range, report.total_findings, report.total_not_checked), (0, 0, 1));
    assert_eq!(report.not_checked[0].reason, Reason::ConflictingReferenceVoltage);
}
