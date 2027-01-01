use super::*;
use crate::{
    CONNECT_PINS, Session,
    authoring::{Action, Item, Kind, Primitive, Session as AuthoringSession, publishing::new_library},
    erc,
    library::{
        parts::{CATEGORY_FORMAT, Category, CategoryBinding, Field, FieldType, Package, Quantity, Reference},
        sources,
    },
    net_labels, nets,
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
    /// Start a boardless project and load the current-field category and fixture footprint.
    /// Extend the template to four pads if pad 2 is present. Setup or publication errors panic.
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

    /// Publish a symbol and generic part, mapping up to four pins in order to the fixture pads.
    /// Insert pins after the third through the editor and store only supplied fixed currents in A.
    /// Invalid drafts, edits, publication or library reloads panic.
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
        part.category =
            Some(CategoryBinding { definition: Reference { library: LIB.into(), id: "power-part".into(), revision: 1 }, primary_value: None });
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

    /// Publish and reload an orderable for revision 1 of a registered generic part. Set only
    /// the supplied amp specifications; missing parts or invalid records panic during setup.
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

    /// Place revision 1 on the current sheet, pinning the requested MPN if given. Advance the
    /// placement cursor, set reference and value, and return the symbol ID. Resolution, placement
    /// or field errors panic rather than leaving a usable fixture.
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
        self.set_reference(&sym_id, reference, value);
        sym_id
    }

    fn set_reference(&mut self, sym_id: &str, reference: &str, value: &str) {
        let sheet = self.session.project().unwrap().sheet_target();
        let rev = self.session.revision();
        self.session
            .apply(
                crate::SET_SYMBOL_FIELDS,
                &json!({
                    "sheet": sheet.id(),
                    "symbol": sym_id,
                    "reference": reference,
                    "value": value,
                    "expected_revision": rev
                }),
            )
            .unwrap();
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

    /// Promote the current sheet's net anchored by this symbol terminal and return its persistent
    /// ID from the matching connectivity group. Panic if promotion or any lookup fails.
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

/// The budget report and the waiver counts (used, stale) of a run at `margin` through the shared command.
fn run_at(h: &mut Harness, margin: u8) -> (Report, usize, usize) {
    h.session.execute(erc::RUN, &json!({"power_budget_margin_percent": margin})).unwrap();
    let (report, _) = h.session.erc_report().unwrap();
    (report.power_budget().unwrap().clone(), report.waived.len(), report.stale_waivers.len())
}

fn waive(h: &mut Harness, key: &str) {
    let params = json!({"finding": {"key": key}, "reason": "Reviewed", "expected_revision": h.session.revision()});
    h.session.apply(erc::waivers::WAIVE, &params).unwrap();
}

/// A finding is waived at the margin its run used. The margin is not part of the circuit, so the
/// waiver holds at every margin that reports the finding and is not stale at one that does not.
#[test]
fn waivers_work_at_every_configured_margin() {
    // 120% is an error at any margin.
    let mut h = Harness::new();
    h.register_part("ldo-500ma", "LDO 0.5A", &source_pin(), Some("0.5"), None);
    h.register_part("load-600ma", "Load 0.6A", &load_pin(), None, Some("0.6"));
    let u1 = h.place_part("ldo-500ma", None, "U1", "LDO");
    let u2 = h.place_part("load-600ma", None, "U2", "LOAD");
    h.connect(&u1, "1", &u2, "1");
    h.label_pin(&u1, "1", "V3V3");
    let (budget, ..) = run_at(&mut h, 90);
    assert_eq!((budget.margin_percent, budget.total_errors), (90, 1));
    waive(&mut h, &budget.findings[0].key);
    for margin in [90, 80, 100] {
        let (budget, waived, stale) = run_at(&mut h, margin);
        assert_eq!((budget.total_findings, waived, stale), (0, 1, 0), "margin {margin}");
    }

    // 78% is a warning only below that margin.
    let mut h = Harness::new();
    h.register_part("ldo-500ma", "LDO 0.5A", &source_pin(), Some("0.5"), None);
    h.register_part("load-390ma", "Load 0.39A", &load_pin(), None, Some("0.39"));
    let u1 = h.place_part("ldo-500ma", None, "U1", "LDO");
    let u2 = h.place_part("load-390ma", None, "U2", "LOAD");
    h.connect(&u1, "1", &u2, "1");
    h.label_pin(&u1, "1", "V3V3");
    let (budget, ..) = run_at(&mut h, 75);
    assert_eq!((budget.total_findings, budget.total_errors, budget.findings[0].percent.as_str()), (1, 0, "78"));
    let key = budget.findings[0].key.clone();
    waive(&mut h, &key);
    let (budget, waived, stale) = run_at(&mut h, 75);
    assert_eq!((budget.total_findings, waived, stale), (0, 1, 0));
    let (budget, waived, stale) = run_at(&mut h, 80);
    assert_eq!((budget.total_within_budget, budget.total_findings, waived, stale), (1, 0, 0, 0), "set aside, not stale");

    // The latest run did not report the finding, so there is nothing to waive.
    h.session.apply("edit.undo", &json!({})).unwrap();
    run_at(&mut h, 80);
    let params = json!({"finding": {"key": key}, "reason": "Reviewed", "expected_revision": h.session.revision()});
    assert!(h.session.apply(erc::waivers::WAIVE, &params).is_err());
}

/// Consumers are listed by reference, but a waiver knows them by component: renumbering them into
/// another order keeps the waiver, used or set aside. Removing one of them still makes it stale.
#[test]
fn renumbering_consumers_keeps_a_budget_waiver() {
    // 120% is an error at every margin; 78% is a warning at 75 and set aside at 80.
    for (first, second, percent, waived_at_80) in [("0.3", "0.3", "120", 1), ("0.2", "0.19", "78", 0)] {
        let mut h = Harness::new();
        h.register_part("ldo-500ma", "LDO 0.5A", &source_pin(), Some("0.5"), None);
        h.register_part("load-a", "Load A", &load_pin(), None, Some(first));
        h.register_part("load-b", "Load B", &load_pin(), None, Some(second));
        let u1 = h.place_part("ldo-500ma", None, "U1", "LDO");
        let u2 = h.place_part("load-a", None, "U2", "LOAD_A");
        let u3 = h.place_part("load-b", None, "U3", "LOAD_B");
        h.connect(&u1, "1", &u2, "1");
        h.connect(&u1, "1", &u3, "1");
        h.label_pin(&u1, "1", "V3V3");
        // The finding without waivers, as listed.
        let listed = |h: &Harness| {
            let report = screen(h.session.project().unwrap(), h.session.revision(), 75, &mut Screen::default());
            let found = report.findings[0].clone();
            (found.key, found.percent, found.contributors.into_iter().map(|c| (c.reference, c.component)).collect::<Vec<_>>())
        };

        let (budget, ..) = run_at(&mut h, 75);
        waive(&mut h, &budget.findings[0].key);
        let (key, share, before) = listed(&h);
        assert_eq!((share.as_str(), before[0].0.as_str(), before[1].0.as_str()), (percent, "U2", "U3"));

        h.set_reference(&u2, "U9", "LOAD_A");
        let (renumbered_key, _, after) = listed(&h);
        assert_eq!((after[0].0.as_str(), after[1].0.as_str()), ("U3", "U9"));
        assert_eq!((&renumbered_key, &after[0].1, &after[1].1), (&key, &before[1].1, &before[0].1), "the listed order is reversed");
        for (margin, expected) in [(75, 1), (80, waived_at_80)] {
            let (budget, waived, stale) = run_at(&mut h, margin);
            assert_eq!((budget.total_findings, waived, stale), (0, expected, 0), "{percent}% at margin {margin}");
        }

        h.mark_dnp(&u3);
        let (budget, waived, stale) = run_at(&mut h, 75);
        assert_eq!((budget.total_findings, waived, stale), (0, 0, 1), "another set of consumers is another circuit");
    }
}

/// Ground pins on a declared 0 V return are not a second supply, whether the rail is declared
/// against Earth or against that return. An undeclared ground stays unchecked, whatever its name.
#[test]
fn a_declared_ground_return_is_not_a_supply_rail() {
    let mut h = Harness::new();
    let pins = |supply, kind| {
        [PinSpec { number: "1", name: supply, electrical_type: kind }, PinSpec { number: "2", name: "GND", electrical_type: ElectricalType::PowerIn }]
    };
    h.register_part("ldo-500ma", "LDO 0.5A", &pins("VOUT", ElectricalType::PowerOut), Some("0.5"), None);
    h.register_part("load-300ma", "Load 0.3A", &pins("VDD", ElectricalType::PowerIn), None, Some("0.3"));
    let u1 = h.place_part("ldo-500ma", None, "U1", "LDO");
    let u2 = h.place_part("load-300ma", None, "U2", "LOAD_A");
    let u3 = h.place_part("load-300ma", None, "U3", "LOAD_B");
    for symbol in [&u1, &u2, &u3] {
        h.label_pin(symbol, "1", "+3V3");
        h.label_pin(symbol, "2", "GND");
    }

    h.declare(&u1, "1", "3.3", None);
    let r = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!((r.total_findings, r.total_within_budget), (0, 0), "an undeclared ground is not guessed from its name");
    let unallocated = r.not_checked.iter().filter(|n| n.reason == Reason::UnallocatableMultiRailConsumer);
    assert_eq!(unallocated.filter_map(|n| n.reference.as_deref()).collect::<Vec<_>>(), ["U2", "U3"]);

    let ground = h.declare(&u1, "2", "0", None);
    for reference in [None, Some(ground)] {
        h.declare(&u1, "1", "3.3", reference);
        let r = check(h.session.project().unwrap(), h.session.revision());
        assert_eq!((r.total_findings, r.total_errors, r.total_not_checked), (1, 1, 0), "{reference:?}: {:?}", r.not_checked);
        assert_eq!((r.findings[0].percent.as_str(), r.findings[0].contributors.len()), ("120", 2));
    }
}

/// Two sources on a rail, one source on two rails and one consumer on two rails are never summed.
#[test]
fn ambiguous_sources_and_consumers_are_not_checked() {
    let two = |kind| [PinSpec { number: "1", name: "A", electrical_type: kind }, PinSpec { number: "2", name: "B", electrical_type: kind }];
    let mut h = Harness::new();
    h.register_part("source", "Source", &source_pin(), Some("0.5"), None);
    h.register_part("dual-source", "Dual source", &two(ElectricalType::PowerOut), Some("0.5"), None);
    h.register_part("load", "Load", &load_pin(), None, Some("0.1"));
    h.register_part("dual-load", "Dual load", &two(ElectricalType::PowerIn), None, Some("0.1"));
    for (part, reference, nets) in [
        ("source", "U1", &["SHARED"][..]),
        ("source", "U2", &["SHARED"]),
        ("load", "U3", &["SHARED"]),
        ("dual-source", "U4", &["OUT_A", "OUT_B"]),
        ("load", "U5", &["OUT_A"]),
        ("load", "U6", &["OUT_B"]),
        ("source", "U7", &["IN_A"]),
        ("source", "U8", &["IN_B"]),
        ("dual-load", "U9", &["IN_A", "IN_B"]),
    ] {
        let symbol = h.place_part(part, None, reference, part);
        for (pin, net) in ["1", "2"].into_iter().zip(nets) {
            h.label_pin(&symbol, pin, net);
        }
    }
    let r = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!((r.total_findings, r.total_within_budget), (0, 0));
    let mut rows: Vec<_> = r.not_checked.iter().map(|n| (n.rail_name.as_deref().unwrap(), n.reason)).collect();
    rows.sort_by_key(|(rail, _)| *rail);
    assert_eq!(
        rows,
        [
            ("IN_A", Reason::UnallocatableMultiRailConsumer),
            ("IN_B", Reason::UnallocatableMultiRailConsumer),
            ("OUT_A", Reason::MultiRailSource),
            ("OUT_B", Reason::MultiRailSource),
            ("SHARED", Reason::MultipleSources),
        ]
    );
}

/// A converter's stated input current counts on its input rail, and its rating covers its output rail.
#[test]
fn a_converter_draws_from_its_input_rail() {
    let mut h = Harness::new();
    let converter = [
        PinSpec { number: "1", name: "VIN", electrical_type: ElectricalType::PowerIn },
        PinSpec { number: "2", name: "VOUT", electrical_type: ElectricalType::PowerOut },
    ];
    h.register_part("source", "Source", &source_pin(), Some("0.5"), None);
    h.register_part("buck", "Buck", &converter, Some("1"), Some("0.45"));
    h.register_part("load", "Load", &load_pin(), None, Some("0.3"));
    let u1 = h.place_part("source", None, "U1", "SRC");
    let u2 = h.place_part("buck", None, "U2", "BUCK");
    let u3 = h.place_part("load", None, "U3", "LOAD");
    for (symbol, pin, net) in [(&u1, "1", "+12V"), (&u2, "1", "+12V"), (&u2, "2", "+5V"), (&u3, "1", "+5V")] {
        h.label_pin(symbol, pin, net);
    }
    let r = check(h.session.project().unwrap(), h.session.revision());
    assert_eq!((r.total_findings, r.total_errors, r.total_within_budget, r.total_not_checked), (1, 0, 1, 0), "{:?}", r.not_checked);
    let found = &r.findings[0];
    assert_eq!((found.rail_name.as_str(), found.percent.as_str()), ("+12V", "90"));
    assert_eq!((found.contributors[0].reference.as_str(), found.contributors[0].role), ("U2", "converter_input"));
}

/// The text never shows a whole percent for a share that only rounds to it.
#[test]
fn percentages_near_a_whole_percent_are_not_shown_as_it() {
    for (sum, expected) in [(100_000, "100"), (100_010, ">100"), (99_990, "<100"), (80_500, "80.5"), (120_000, "120")] {
        assert_eq!(format_percent(sum * 100, 100_000), expected);
    }
}

/// The exact margin comparison fits even though multiplying the percentage remainder by ten would overflow.
#[test]
fn large_current_warning_reports_the_actual_share() {
    let mut h = Harness::new();
    h.register_part("source", "Source", &source_pin(), Some("100000000000000000000"), None);
    h.register_part("load", "Load", &load_pin(), None, Some("1200000000000000000"));
    let source = h.place_part("source", None, "U1", "SRC");
    let load = h.place_part("load", None, "U2", "LOAD");
    h.connect(&source, "1", &load, "1");
    let (budget, ..) = run_at(&mut h, 1);
    assert_eq!((budget.total_findings, budget.total_errors, budget.total_not_checked), (1, 0, 0));
    let finding = &budget.findings[0];
    assert_eq!((finding.severity, finding.percent.as_str()), ("warning", "1.2"));
    assert!(finding.message.contains("(1.2%)"));
}
