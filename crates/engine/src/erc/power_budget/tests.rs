use super::*;
use crate::{
    CONNECT_PINS, Session,
    authoring::{Action, Item, Kind, Primitive, Session as AuthoringSession, publishing::new_library},
    erc,
    library::{
        parts::{CATEGORY_FORMAT, Category, CategoryBinding, Field, FieldType, Package, Quantity, Reference},
        sources,
    },
    net_labels,
    part_authoring::Record as Draft,
    part_instances::PLACE_PART,
    persistence::{decode_documents, encode_documents},
    schematic::{ElectricalType, Point},
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const LIB: &str = "power-budget-test";
const LICENSE: &str = "MIT OR Apache-2.0";

struct PinSpec<'a> {
    number: &'a str,
    name: &'a str,
    electrical_type: ElectricalType,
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
            id: "power-part".into(),
            revision: 1,
            name: "Power part".into(),
            license: LICENSE.into(),
            fields: BTreeMap::from([
                (
                    RATED_OUTPUT_CURRENT_FIELD.into(),
                    Field { name: "Rated output current".into(), value_type: FieldType::Quantity { quantity: Quantity::Current, unit: "A".into() } },
                ),
                (
                    LOAD_CURRENT_FIELD.into(),
                    Field { name: "Load current".into(), value_type: FieldType::Quantity { quantity: Quantity::Current, unit: "A".into() } },
                ),
            ]),
        };
        let documents = sources::Documents::from([
            ("library.json".into(), new_library(LIB, "Power budget fixture", LICENSE).unwrap()),
            ("categories/power-part.json".into(), category.encode().unwrap()),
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

    fn register_part(&mut self, id: &str, name: &str, pins: &[PinSpec<'_>], rated_out_a: Option<&str>, load_a: Option<&str>) {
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
        if pins.len() > 3 {
            let mut editor = AuthoringSession::new(symbol, false).unwrap();
            for (idx, pin) in pins.iter().enumerate().skip(3) {
                let rev = editor.revision();
                let primitive = Primitive::Pin {
                    number: pin.number.into(),
                    name: Some(pin.name.into()),
                    electrical_type: pin.electrical_type,
                    alternates: Vec::new(),
                    at: Point { x_nm: 0, y_nm: (idx as i64) * 2_540_000 },
                    appearance: Some(crate::schematic::PinAppearance::default()),
                };
                editor.execute(rev, Action::Insert { primitive }).unwrap();
            }
            symbol = (*editor.snapshot()).clone();
        }
        self.publish_item(symbol);

        let mut draft = Draft::new_part(Reference { library: LIB.into(), id: id.into(), revision: 1 }).unwrap();
        let Draft::Part(part) = &mut draft else { panic!("expected generic part draft") };
        part.id = id.into();
        part.name = name.into();
        part.category = Some(CategoryBinding {
            definition: Reference { library: LIB.into(), id: "power-part".into(), revision: 1 },
            primary_value: None,
        });
        if let Some(a) = rated_out_a {
            part.fixed_parameters.insert(RATED_OUTPUT_CURRENT_FIELD.into(), Value::Quantity { value: a.into(), unit: "A".into() });
        }
        if let Some(a) = load_a {
            part.fixed_parameters.insert(LOAD_CURRENT_FIELD.into(), Value::Quantity { value: a.into(), unit: "A".into() });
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

    fn register_mpn(&mut self, part_id: &str, mpn_id: &str, rated_out_a: Option<&str>, load_a: Option<&str>) {
        let reference = Reference { library: LIB.into(), id: part_id.into(), revision: 1 };
        let mut orderable = Draft::new_orderable(self.session.libraries(), reference).unwrap();
        let Draft::Orderable(part) = &mut orderable else { panic!("expected manufacturer draft") };
        part.id = mpn_id.into();
        part.manufacturer = "TestMfg".into();
        part.mpn = mpn_id.to_uppercase();
        if let Some(a) = rated_out_a {
            part.specifications.insert(RATED_OUTPUT_CURRENT_FIELD.into(), Value::Quantity { value: a.into(), unit: "A".into() });
        }
        if let Some(a) = load_a {
            part.specifications.insert(LOAD_CURRENT_FIELD.into(), Value::Quantity { value: a.into(), unit: "A".into() });
        }
        let prepared = self.session.execute(sources::PREPARE_PART_PUBLICATION, &json!({"record": orderable, "documents": &self.documents})).unwrap();
        self.documents.extend(serde_json::from_value::<sources::Documents>(prepared["documents"].clone()).unwrap());
        self.load_library();
    }

    fn place_part(&mut self, id: &str, mpn_id: Option<&str>, reference: &str, value: &str) -> String {
        let resolved = self.session.execute(sources::RESOLVE_PART, &json!({"library": LIB, "definition": id, "definition_revision": 1})).unwrap();
        let sheet = self.session.project().unwrap().sheet_target();
        let x_nm = self.next_x;
        self.next_x += 30_480_000;
        let rev = self.session.revision();
        let mut params = json!({
            "library": LIB,
            "definition": id,
            "definition_revision": 1,
            "definition_digest": resolved["digest"],
            "sheet": sheet.id(),
            "x_nm": x_nm,
            "y_nm": 0,
            "expected_revision": rev
        });
        if let Some(mpn) = mpn_id {
            let record = self.session.libraries().manufacturer_part(&Reference { library: LIB.into(), id: mpn.into(), revision: 1 }).unwrap();
            params["manufacturer"] = json!(record.reference());
            params["manufacturer_digest"] = json!(sources::manufacturer_digest(&record));
        }
        self.session.apply(PLACE_PART, &params).unwrap();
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

    fn mark_dnp(&mut self, sym_id: &str) {
        let rev = self.session.revision();
        let attributes = json!({
            "do_not_populate": true,
            "exclude_from_bom": false,
            "exclude_from_board": false,
            "exclude_from_simulation": false,
            "exclude_from_position_files": false
        });
        self.session
            .apply(
                crate::SET_SYMBOL_FIELDS,
                &json!({"symbol": sym_id, "metadata": {"fields": {}, "attributes": attributes}, "expected_revision": rev}),
            )
            .unwrap();
    }
}

fn source_pin() -> Vec<PinSpec<'static>> {
    vec![PinSpec { number: "1", name: "VOUT", electrical_type: ElectricalType::PowerOut }]
}

fn load_pin() -> Vec<PinSpec<'static>> {
    vec![PinSpec { number: "1", name: "VIN", electrical_type: ElectricalType::PowerIn }]
}

#[test]
fn budget_boundaries_80_100_and_over_100_percent() {
    let mut h = Harness::new();
    h.register_part("ldo-500ma", "LDO 0.5A", &source_pin(), Some("0.5"), None);
    h.register_part("load-300ma", "Load 0.3A", &load_pin(), None, Some("0.3"));
    h.register_part("load-400ma", "Load 0.4A", &load_pin(), None, Some("0.4"));
    h.register_part("load-500ma", "Load 0.5A", &load_pin(), None, Some("0.5"));

    // Case 1: exactly 80% (0.4 A on 0.5 A) -> within budget at default 80% margin.
    let u1 = h.place_part("ldo-500ma", None, "U1", "LDO");
    let u2 = h.place_part("load-400ma", None, "U2", "LOAD400");
    h.connect(&u1, "1", &u2, "1");
    h.label_pin(&u1, "1", "V3V3");

    let r = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!((r.total_within_budget, r.total_findings, r.total_errors, r.total_not_checked), (1, 0, 0, 0));

    // Configurable margin: 75% turns 80% load into a warning.
    let r_strict = erc::run_with_options(h.session.project().unwrap(), h.session.revision(), false, 75);
    let pb = r_strict.power_budget().unwrap();
    assert_eq!((pb.margin_percent, pb.total_findings, pb.total_errors), (75, 1, 0));
    assert_eq!(pb.findings[0].severity, "warning");
    assert_eq!(pb.findings[0].percent, "80");

    // Case 2: exactly 100% (0.5 A on 0.5 A) -> warning (not error).
    let mut h100 = Harness::new();
    h100.register_part("ldo-500ma", "LDO 0.5A", &source_pin(), Some("0.5"), None);
    h100.register_part("load-500ma", "Load 0.5A", &load_pin(), None, Some("0.5"));
    let u1 = h100.place_part("ldo-500ma", None, "U1", "LDO");
    let u2 = h100.place_part("load-500ma", None, "U2", "LOAD500");
    h100.connect(&u1, "1", &u2, "1");
    h100.label_pin(&u1, "1", "V3V3");

    let r100 = check(h100.session.project().unwrap(), h100.session.revision());
    assert_eq!((r100.total_within_budget, r100.total_findings, r100.total_errors), (0, 1, 0));
    assert_eq!(r100.findings[0].severity, "warning");
    assert_eq!(r100.findings[0].percent, "100");

    // Case 3: >100% (0.3 A + 0.3 A on 0.5 A -> 120% error listing both contributors).
    let mut h120 = Harness::new();
    h120.register_part("ldo-500ma", "LDO 0.5A", &source_pin(), Some("0.5"), None);
    h120.register_part("load-300ma", "Load 0.3A", &load_pin(), None, Some("0.3"));
    let u1 = h120.place_part("ldo-500ma", None, "U1", "LDO");
    let u2 = h120.place_part("load-300ma", None, "U2", "LOAD_A");
    let u3 = h120.place_part("load-300ma", None, "U3", "LOAD_B");
    h120.connect(&u1, "1", &u2, "1");
    h120.connect(&u1, "1", &u3, "1");
    h120.label_pin(&u1, "1", "V3V3");

    let r120 = check(h120.session.project().unwrap(), h120.session.revision());
    assert_eq!((r120.total_within_budget, r120.total_findings, r120.total_errors), (0, 1, 1));
    let f = &r120.findings[0];
    assert_eq!(f.severity, "error");
    assert_eq!(f.rated_output_amps, "0.5");
    assert_eq!(f.load_sum_amps, "0.6");
    assert_eq!(f.percent, "120");
    assert_eq!(f.contributors.len(), 2);
    assert!(f.message.contains("U2") && f.message.contains("U3") && f.message.contains("120%"));
}

#[test]
fn multi_pin_consumer_counted_once_and_dnp_excluded() {
    let mut h = Harness::new();
    h.register_part("ldo-500ma", "LDO 0.5A", &source_pin(), Some("0.5"), None);
    h.register_part(
        "dual-pin-mcu",
        "Dual-pin MCU 0.35A",
        &[
            PinSpec { number: "1", name: "VDD1", electrical_type: ElectricalType::PowerIn },
            PinSpec { number: "2", name: "VDD2", electrical_type: ElectricalType::PowerIn },
        ],
        None,
        Some("0.35"),
    );
    h.register_part("dnp-load", "DNP Load 0.4A", &load_pin(), None, Some("0.4"));

    let u1 = h.place_part("ldo-500ma", None, "U1", "LDO");
    let u2 = h.place_part("dual-pin-mcu", None, "U2", "MCU");
    let u3 = h.place_part("dnp-load", None, "U3", "OPT");
    h.connect(&u1, "1", &u2, "1");
    h.connect(&u1, "1", &u2, "2");
    h.connect(&u1, "1", &u3, "1");
    h.label_pin(&u1, "1", "V3V3");

    // Mark U3 as DNP: U2 (0.35 A, 2 pins) must be counted once -> 70% within budget.
    h.mark_dnp(&u3);

    let r = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!((r.total_within_budget, r.total_findings, r.total_not_checked), (1, 0, 0));
}

#[test]
fn mpn_specification_precedence_and_missing_ambiguous_not_checked() {
    let mut h = Harness::new();
    // Generic part without fixed rating (for MPN selection) and generic part with fixed 0.5 A fallback.
    h.register_part("ldo-mpn-base", "LDO", &source_pin(), None, None);
    h.register_mpn("ldo-mpn-base", "ldo-1a", Some("1"), None);
    h.register_mpn("ldo-mpn-base", "ldo-unspec", None, None);
    h.register_part("ldo-generic", "LDO 0.5A", &source_pin(), Some("0.5"), None);
    h.register_part("load-600ma", "Load 0.6A", &load_pin(), None, Some("0.6"));
    h.register_part("load-unspec", "Load Unspec", &load_pin(), None, None);

    // Rail 1: MPN-1A (1 A) feeding 0.6 A -> 60% within budget (MPN specification drives budget).
    let u1 = h.place_part("ldo-mpn-base", Some("ldo-1a"), "U1", "LDO1A");
    let u2 = h.place_part("load-600ma", None, "U2", "L600");
    h.connect(&u1, "1", &u2, "1");
    h.label_pin(&u1, "1", "R1");

    // Rail 2: MPN-UNSPEC (no spec on MPN) -> MissingRatedOutputCurrent.
    let u3 = h.place_part("ldo-mpn-base", Some("ldo-unspec"), "U3", "LDOU");
    let u4 = h.place_part("load-600ma", None, "U4", "L600B");
    h.connect(&u3, "1", &u4, "1");
    h.label_pin(&u3, "1", "R2");

    // Rail 3: Generic 0.5 A feeding load-unspec -> MissingLoadCurrent (never treated as 0 A).
    let u5 = h.place_part("ldo-generic", None, "U5", "LDO500");
    let u6 = h.place_part("load-unspec", None, "U6", "LU");
    h.connect(&u5, "1", &u6, "1");
    h.label_pin(&u5, "1", "R3");

    let r = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!(r.total_within_budget, 1);
    assert_eq!(r.total_findings, 0);
    assert_eq!(r.total_not_checked, 2);
    assert!(r.not_checked.iter().any(|n| n.reason == Reason::MissingRatedOutputCurrent && n.reference.as_deref() == Some("U3")));
    assert!(r.not_checked.iter().any(|n| n.reason == Reason::MissingLoadCurrent && n.reference.as_deref() == Some("U6")));
}

#[test]
fn undo_stale_report_waiver_and_reopen_round_trip() {
    let mut h = Harness::new();
    h.register_part("ldo-500ma", "LDO 0.5A", &source_pin(), Some("0.5"), None);
    h.register_part("load-300ma", "Load 0.3A", &load_pin(), None, Some("0.3"));

    let u1 = h.place_part("ldo-500ma", None, "U1", "LDO");
    let u2 = h.place_part("load-300ma", None, "U2", "LOAD_A");
    let u3 = h.place_part("load-300ma", None, "U3", "LOAD_B");
    h.connect(&u1, "1", &u2, "1");
    h.connect(&u1, "1", &u3, "1");
    h.label_pin(&u1, "1", "V3V3");

    // Run ERC via session command: read-only, leaves revision unchanged.
    let rev_before = h.session.revision();
    let ran = h.session.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(h.session.revision(), rev_before);
    assert_eq!(ran["status"], "current");
    let key = h.session.erc_report().unwrap().0.power_budget().unwrap().findings[0].key.clone();

    // Waive the finding, verify it moves to waived, then undo -> finding returns.
    h.session
        .apply(
            erc::waivers::WAIVE,
            &json!({"finding": {"key": key}, "reason": "Pulsed loads never overlap", "expected_revision": h.session.revision()}),
        )
        .unwrap();
    assert_eq!(h.session.execute(erc::REPORT, &json!({})).unwrap()["status"], "stale");

    h.session.execute(erc::RUN, &json!({})).unwrap();
    let after_waive = h.session.erc_report().unwrap().0;
    assert_eq!(after_waive.power_budget().unwrap().total_findings, 0);
    assert_eq!(after_waive.waived.len(), 1);

    h.session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(h.session.execute(erc::REPORT, &json!({})).unwrap()["status"], "stale");
    h.session.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(h.session.erc_report().unwrap().0.power_budget().unwrap().total_findings, 1);

    // Save and reopen preserves the exact finding without any format version bump.
    let encoded = encode_documents(h.session.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&encoded).unwrap();
    let r = check(&reopened, 0);
    assert_eq!((r.total_findings, r.total_errors), (1, 1));
    assert_eq!(r.findings[0].percent, "120");
}