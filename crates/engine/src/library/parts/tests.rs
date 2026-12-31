use super::*;
use crate::library::sources::{Catalog, Documents, Kind, NativeSource};
use serde_json::json;
use std::{collections::BTreeMap, sync::Arc};

/// Shared definitions must preserve the published category vocabulary and native
/// command value shape; parsing a standard quantity remains a read-only operation.
#[test]
fn shared_registry_matches_native_schema_and_command_values() {
    use pcbcraft_units::quantity::{CanonicalQuantity, standard_quantities};
    use std::collections::BTreeSet;
    let schema: serde_json::Value = serde_json::from_str(include_str!("../../../../../docs/schemas/library-common-v1.schema.json")).unwrap();
    let published: BTreeSet<_> = schema["$defs"]["field_type"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|field| {
            Some((field["properties"]["quantity"]["const"].as_str()?.to_owned(), field["properties"]["unit"]["const"].as_str()?.to_owned()))
        })
        .collect();
    let shared: BTreeSet<_> = standard_quantities()
        .map(|definition| (serde_json::to_value(definition.quantity).unwrap().as_str().unwrap().to_owned(), definition.canonical_unit.to_owned()))
        .collect();
    assert_eq!(shared, published);
    assert_eq!(shared.len(), Quantity::ALL.len());
    let stored_units: BTreeSet<_> = schema["$defs"]["parameter_value"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|variant| variant["properties"]["type"]["const"] == "quantity")
        .unwrap()["properties"]["unit"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .map(|unit| unit.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(stored_units, standard_quantities().map(|definition| definition.canonical_unit.to_owned()).collect());
    let mut session = crate::Session::default();
    let revision = session.revision();
    for definition in standard_quantities() {
        let canonical = CanonicalQuantity::new("0.1", definition.canonical_unit).unwrap();
        let native = Value::from(canonical);
        native.validate().unwrap();
        let expected = json!({"type":"quantity","value":"0.1","unit":definition.canonical_unit});
        assert_eq!(serde_json::to_value(native).unwrap(), expected);
        let result = session
            .execute("library.parse_quantity", &json!({"quantity":definition.quantity,"value":format!("0.1 {}", definition.canonical_unit)}))
            .unwrap();
        assert_eq!(result, expected);
        assert_eq!(session.revision(), revision);
    }
}

/// Original native data, shared with schema and folder/bundle verification.
fn documents() -> Documents {
    [
        ("library.json", include_str!("../../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../../examples/native-parts/parts/resistor.json")),
    ]
    .into_iter()
    .map(|(path, text)| (path.into(), text.into()))
    .collect()
}

/// Native commands load, search and resolve the same exact definitions without editing project data.
#[test]
fn actual_source_commands_resolve_parts_without_project_mutation() {
    let bundle = json!({"format":"pcbcraft-library-bundle/1","documents":documents()}).to_string();
    let uploaded = NativeSource::from_bundle(bundle.as_bytes()).unwrap();
    assert_eq!(uploaded.items().len(), 4);
    assert!(uploaded.problems().is_empty());
    let mut session = crate::Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let before = crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    let revision = session.revision();
    let loaded = session.execute("library.load_source", &json!({"source":"parts-demo","documents":documents()})).unwrap();
    let source = loaded.as_array().unwrap().iter().find(|s| s["library"] == "parts-demo").unwrap();
    assert_eq!(source["parts"], 1);
    assert_eq!(source["categories"], 1);
    assert_eq!(source["problems"], json!([]));
    let found = session.execute("library.search", &json!({"kind":"part","query":"resistor"})).unwrap();
    assert_eq!(found[0]["resolution"]["status"], "resolved");
    let resolved = session.execute("library.resolve_part", &json!({"library":"parts-demo","definition":"resistor","definition_revision":1})).unwrap();
    assert_eq!(resolved["symbol"]["format"], "pcbcraft-symbol/3");
    assert_eq!(resolved["category"]["fields"]["pcbcraft:resistance"]["value_type"]["unit"], "Ohm");
    assert_eq!(resolved["footprints"]["0603"]["id"], "resistor-0603");
    assert_eq!(session.revision(), revision);
    assert_eq!(crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap(), before);
    assert!(session.execute("library.resolve_part", &json!({"library":"parts-demo","definition":"resistor","definition_revision":2})).is_err());
}

/// A missing dependency remains a useful unresolved listing, never a guessed latest revision.
#[test]
fn missing_and_conflicting_dependencies_prevent_resolution_and_recover_on_removal() {
    let mut docs = documents();
    let category = docs.remove("categories/resistor.json").unwrap();
    let mut catalog = Catalog::default();
    catalog.install("demo", Arc::new(NativeSource::load(&docs).unwrap())).unwrap();
    let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    assert_eq!(catalog.search("", Some(Kind::Part)).len(), 1);
    assert!(catalog.resolve_part(&reference).unwrap_err().contains("Category"));
    docs.insert("categories/resistor.json".into(), category);
    catalog.install("demo", Arc::new(NativeSource::load(&docs).unwrap())).unwrap();
    assert!(catalog.resolve_part(&reference).is_ok());
    let mut conflicting = docs.clone();
    let mut footprint: serde_json::Value = serde_json::from_str(&conflicting["footprints/resistor-0603.json"]).unwrap();
    footprint["name"] = json!("Conflicting copy");
    conflicting.insert("footprints/resistor-0603.json".into(), footprint.to_string());
    catalog.install("conflicting", Arc::new(NativeSource::load(&conflicting).unwrap())).unwrap();
    assert!(catalog.resolve_part(&reference).unwrap_err().contains("Conflicting Footprint"));
    catalog.remove("conflicting").unwrap();
    assert!(catalog.resolve_part(&reference).is_ok());
    catalog.mark_unavailable("demo");
    assert!(catalog.resolve_part(&reference).is_err());
}

/// Multiple lands per terminal and explicit non-electrical pads retain identity, including leading zeros.
#[test]
fn package_maps_cover_every_terminal_and_pad_once() {
    let docs = documents();
    let symbol = crate::library::parse_symbol(&docs["symbols/resistor.json"]).unwrap();
    let mut footprint = (*crate::board::definition::read_saved(docs["footprints/resistor-0603.json"].as_bytes()).unwrap()).clone();
    let mut pad = footprint.pads[0].clone();
    pad.number = "EP".into();
    footprint.pads.push(pad.clone());
    pad.number = "01".into();
    footprint.pads.push(pad);
    let mut package = PartDefinition::read(&docs["parts/resistor.json"]).unwrap().packages["0603"].clone();
    package.mapping.get_mut("1").unwrap().push("EP".into());
    package.unconnected_pads.push("01".into());
    package.validate_definitions(&symbol, &footprint).unwrap();
    package.unconnected_pads.push("EP".into());
    let both = Err("Pad EP cannot be both mapped and unconnected, or repeated.".to_owned());
    assert_eq!(package.validate_definitions(&symbol, &footprint), both);
    let assigned: BTreeMap<String, mapping::PadIds> =
        package.mapping.iter().map(|(terminal, pads)| (terminal.clone(), mapping::PadIds::from(pads.clone()))).collect();
    assert_eq!(mapping::validate(&assigned, &package.unconnected_pads, &symbol, &footprint), both);
    package.unconnected_pads.pop();
    package.mapping.get_mut("2").unwrap().push("EP".into());
    assert!(package.validate_definitions(&symbol, &footprint).is_err());
    package.mapping.get_mut("2").unwrap().pop();
    package.unconnected_pads.clear();
    assert!(package.validate_definitions(&symbol, &footprint).is_err());
    package.unconnected_pads.push("01".into());
    package.mapping.remove("2");
    assert!(package.validate_definitions(&symbol, &footprint).is_err());
}

/// A package's independent unconnected-pad vector accepts 1,024 unique pads and names the next count.
#[test]
fn package_unconnected_pad_vector_stops_at_the_footprint_limit() {
    let mut package = PartDefinition::read(&documents()["parts/resistor.json"]).unwrap().packages["0603"].clone();
    package.mapping.clear();
    package.unconnected_pads = (1..=1024).map(|n| format!("P{n}")).collect();
    assert_eq!(package.validate(), Ok(()));
    package.unconnected_pads.push("P1025".into());
    assert_eq!(package.validate(), Err("A package's `unconnected_pads` holds at most 1024 pads, not 1025.".into()));
}

/// One native package terminal can own the entire footprint, independently of command-array limits.
#[test]
fn package_terminal_pad_vector_stops_at_the_footprint_limit() {
    let mut package = PartDefinition::read(&documents()["parts/resistor.json"]).unwrap().packages["0603"].clone();
    package.mapping = BTreeMap::from([("1".into(), (1..=1024).map(|n| format!("P{n}")).collect())]);
    package.unconnected_pads.clear();
    assert_eq!(package.validate(), Ok(()));
    package.mapping.get_mut("1").unwrap().push("P1025".into());
    assert_eq!(package.validate(), Err("A package's `mapping` for terminal 1 requires 1–1024 pads, not 1025.".into()));
}

/// The native package pad budget includes both mapped and explicitly unconnected identities.
#[test]
fn package_mapped_and_unconnected_pads_share_the_footprint_limit() {
    let mut package = PartDefinition::read(&documents()["parts/resistor.json"]).unwrap().packages["0603"].clone();
    package.mapping = BTreeMap::from([("1".into(), (1..=1023).map(|n| format!("P{n}")).collect())]);
    package.unconnected_pads = vec!["P1024".into()];
    assert_eq!(package.validate(), Ok(()));
    package.unconnected_pads.push("P1025".into());
    assert_eq!(package.validate(), Err("A package has at most 1024 pads, not 1025.".into()));
}

/// A remap preserves exact pad IDs, other lands, native row order and explicit NC ownership.
#[test]
fn pin_map_moves_and_swaps_without_inferring_pad_identity() {
    let docs = documents();
    let mut symbol = crate::library::parse_symbol(&docs["symbols/resistor.json"]).unwrap();
    symbol.pins.reverse();
    let mut footprint = (*crate::board::definition::read_saved(docs["footprints/resistor-0603.json"].as_bytes()).unwrap()).clone();
    for number in ["EP", "01"] {
        let mut pad = footprint.pads[0].clone();
        pad.number = number.into();
        footprint.pads.push(pad);
    }
    let mut package = PartDefinition::read(&docs["parts/resistor.json"]).unwrap().packages["0603"].clone();
    package.mapping.get_mut("2").unwrap().push("EP".into());
    package.unconnected_pads.push("01".into());
    let initial = package.pin_map(&symbol, &footprint).unwrap();
    assert_eq!(initial.rows.iter().map(|row| row.terminal.as_str()).collect::<Vec<_>>(), ["2", "1"]);
    assert_eq!(initial.rows[0].pads, ["2", "EP"]);
    assert_eq!(initial.unconnected_pads, ["01"]);
    let edit =
        PinMapEdit { package: "0603".into(), terminal: "1".into(), old_pad: "1".into(), new_pad: "EP".into(), released: ReleasedPad::Unconnected };
    let (moved, change) = package.prepare_pin_map(&symbol, &footprint, &edit).unwrap();
    assert_eq!(moved.mapping["1"], ["EP"]);
    assert_eq!(moved.mapping["2"], ["2"]);
    assert_eq!(change.changes[0].terminal, "2");
    assert_eq!(change.unconnected_before, ["01"]);
    assert_eq!(change.unconnected_after, ["01", "1"]);
    let move_again = PinMapEdit { old_pad: "EP".into(), new_pad: "2".into(), ..edit.clone() };
    assert!(moved.prepare_pin_map(&symbol, &footprint, &move_again).unwrap_err().contains("Terminal 2"));
    let swap_nc = PinMapEdit { new_pad: "01".into(), released: ReleasedPad::Swap, ..edit.clone() };
    let (swapped, _) = package.prepare_pin_map(&symbol, &footprint, &swap_nc).unwrap();
    assert_eq!(swapped.mapping["1"], ["01"]);
    assert_eq!(swapped.unconnected_pads, ["1"]);
    for (old, new, reason) in [("01", "EP", "does not own"), ("1", "1", "already owns"), ("1", "004", "No footprint pad")] {
        let invalid = PinMapEdit { old_pad: old.into(), new_pad: new.into(), ..edit.clone() };
        assert!(package.prepare_pin_map(&symbol, &footprint, &invalid).unwrap_err().contains(reason));
    }
    package.unconnected_pads.clear();
    assert!(package.pin_map(&symbol, &footprint).unwrap_err().contains("every footprint pad"));
}

/// Shared 16-bank (14 I/O + 2 supply) 1,024-pin BGA fixture staged through the pin table.
struct BankedBgaFixture {
    plan: crate::authoring::pin_table::ImportPlan,
    symbol: crate::schematic::SymbolDefinition,
    footprint: crate::board::definition::FootprintDefinition,
    footprint_text: String,
    part: PartDefinition,
    documents: Documents,
}

fn banked_bga_1024_fixture() -> BankedBgaFixture {
    use crate::authoring::pin_table::{Delimiter, MAX_BYTES, PIN_PITCH_NM, preview};
    let (_, footprint, _, footprint_text) = synthetic_bga_1024_fixture(&[]);
    let mut csv = String::from("Number,Name,Type,Unit,Side\n");
    let mut mapping = BTreeMap::new();
    for (index, pad) in footprint.pads.iter().enumerate() {
        let bank = index / 64;
        let unit = if bank < 14 { format!("io-{bank}") } else { format!("supply-{bank}") };
        let (name, kind) = if bank < 14 { ("IO", "bidirectional") } else { ("VDD", "power_in") };
        csv.push_str(&format!("{},{name},{kind},{unit},left\n", pad.number));
        mapping.insert(pad.number.clone(), vec![pad.number.clone()]);
    }
    assert!(csv.len() <= MAX_BYTES);
    let plan = preview(&csv, Delimiter::Comma, true, None).into_import_plan(0).unwrap();
    assert_eq!(plan.units.len(), 16);
    let mut units = Vec::new();
    for bank in &plan.units {
        assert_eq!(bank.left, 64);
        assert_eq!(bank.estimated_height_nm, 65 * PIN_PITCH_NM);
        let pins: Vec<_> = plan
            .pins
            .iter()
            .filter(|pin| pin.unit == bank.unit)
            .enumerate()
            .map(|(i, pin)| {
                let y = (i as i64 - 32) * PIN_PITCH_NM;
                assert!(y.abs() < 85_090_000);
                json!({"terminal":pin.number,"at_nm":[-12_700_000,y]})
            })
            .collect();
        units.push(
            json!({"id":bank.unit,"drawing":[{"type":"rect","min_nm":[-10_160_000,-85_090_000],"max_nm":[10_160_000,85_090_000]}],"pins":pins}),
        );
    }
    let terminals: Vec<_> = plan.pins.iter().map(|p| json!({"id":p.number,"name":p.name,"electrical_type":p.electrical_type})).collect();
    let native = json!({"format":"pcbcraft-symbol/6","id":"banked","revision":1,"name":"Banked BGA","reference_prefix":"U",
        "default_value":"BGA1024","terminals":terminals,"units":units});
    let symbol_text = native.to_string();
    let symbol = crate::library::parse_symbol(&symbol_text).unwrap();
    let package = Package {
        name: "Banked BGA".into(),
        footprint: Reference { library: "bga-review".into(), id: "bga-1024".into(), revision: 1 },
        mapping,
        unconnected_pads: Vec::new(),
        model: None,
    };
    let part = PartDefinition {
        format: PART_FORMAT.into(),
        library: "bga-review".into(),
        id: "banked-bga".into(),
        revision: 1,
        name: "Banked BGA".into(),
        license: "MIT OR Apache-2.0".into(),
        source: crate::board::definition::Source {
            kind: "original".into(),
            reference: "Synthetic 16-bank 32x32 BGA fixture".into(),
            locator: "banked-bga".into(),
        },
        symbol: Some(Reference { library: "bga-review".into(), id: "banked".into(), revision: 1 }),
        category: None,
        fixed_parameters: BTreeMap::new(),
        packages: BTreeMap::from([("bga".into(), package)]),
        terminal_ratings: BTreeMap::new(),
        capacitor_polarity: None,
        description: None,
        keywords: Vec::new(),
        links: Vec::new(),
    };
    let documents: Documents = [
        ("library.json", r#"{"format":"pcbcraft-library/1","id":"bga-review","name":"BGA review","license":"MIT OR Apache-2.0"}"#.to_owned()),
        ("symbols/banked.json", symbol_text),
        ("footprints/bga-1024.json", footprint_text.clone()),
        ("parts/banked-bga-r1.json", part.encode().unwrap()),
    ]
    .into_iter()
    .map(|(path, text)| (path.into(), text))
    .collect();
    BankedBgaFixture { plan, symbol, footprint, footprint_text, part, documents }
}

/// Stage a full BGA through the pin table, then read one physical map across signal and supply units.
#[test]
fn pin_map_covers_sixteen_banks_on_one_bga() {
    let fixture = banked_bga_1024_fixture();
    let package = &fixture.part.packages["bga"];
    let map = package.pin_map(&fixture.symbol, &fixture.footprint).unwrap();
    assert_eq!(map.rows.len(), 1024);
    for (row, pin) in map.rows.iter().zip(&fixture.plan.pins) {
        assert_eq!(row.terminal, pin.number);
        assert_eq!(row.name, pin.name);
        assert_eq!(row.electrical_type, pin.electrical_type);
        assert_eq!(row.pads, [pin.number.as_str()]);
    }
}

/// Qualify the 16-bank 1,024-pin BGA through real multi-sheet placement, transforms, connectivity,
/// supported ERC, cross-probing, board updates, unit removal, definition revisions, clipboard,
/// undo/redo, and folder/archive round trips.
#[test]
fn banked_bga_project_preserves_identity_and_maps_across_consumers_and_round_trips() {
    use crate::{
        APPLY_FOOTPRINT_REVISION, APPLY_UPDATE, CONNECT_PINS, DELETE_SYMBOL, INITIALIZE_BOARD_SETUP, MOVE_SYMBOL, PLACE_ASSIGNED_FOOTPRINT,
        PLACE_UNIT, PREVIEW_UPDATE, ROTATE_SYMBOL, Session,
        board::{
            Pad,
            correspondence::{PadTarget, Source, Status, TerminalTarget},
        },
        library::sources::{APPLY_ADOPTION, LOAD, PART_PIN_MAP, PREVIEW_ADOPTION, PREVIEW_FOOTPRINT_REVISION, part_digest},
        part_instances::PLACE_PART,
        persistence::{decode_documents, decode_packed, encode_documents, encode_packed},
    };

    let apply = |session: &mut Session, command: &str, mut params: serde_json::Value| {
        params["expected_revision"] = json!(session.revision());
        session.apply(command, &params).unwrap();
    };

    let fixture = banked_bga_1024_fixture();
    let mut docs = fixture.documents.clone();
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    session.execute(LOAD, &json!({"source":"bga-review","documents":docs})).unwrap();

    // 1. Definition-level pin map query matches the 1,024-pin oracle.
    let queried =
        session.execute(PART_PIN_MAP, &json!({"library":"bga-review","definition":"banked-bga","definition_revision":1,"package":"bga"})).unwrap();
    let rows = queried["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1024);
    assert_eq!(queried["unconnected_pads"], json!([]));
    for (row, pin) in rows.iter().zip(&fixture.plan.pins) {
        assert_eq!(row["terminal"], pin.number);
        assert_eq!(row["pads"], json!([pin.number]));
    }

    // 2. Place 14 I/O banks on sheet 1 and 2 supply banks on sheet 2.
    apply(&mut session, crate::sheets::CREATE_SHEET, json!({"name":"Power"}));
    let sheet1 = session.project().unwrap().sheets().next().unwrap().target;
    let sheet2 = session.project().unwrap().sheets().nth(1).unwrap().target;
    let reference = Reference { library: "bga-review".into(), id: "banked-bga".into(), revision: 1 };
    let digest = part_digest(session.libraries().resolve_part(&reference).unwrap());
    let io_units: Vec<String> = (0..14).map(|i| format!("io-{i}")).collect();
    apply(
        &mut session,
        PLACE_PART,
        json!({"sheet":sheet1.id(),"library":"bga-review","definition":"banked-bga","definition_revision":1,
            "definition_digest":digest,"package":"bga","units":io_units,"columns":7,"x_nm":0,"y_nm":0}),
    );
    let component_id = session.project().unwrap().components().next().unwrap().id();
    apply(&mut session, PLACE_UNIT, json!({"sheet":sheet2.id(),"component":component_id,"unit":"supply-14","x_nm":0,"y_nm":0}));
    // Leave room for the full 85.09 mm half-height to swing into the horizontal axis.
    apply(&mut session, PLACE_UNIT, json!({"sheet":sheet2.id(),"component":component_id,"unit":"supply-15","x_nm":127_000_000,"y_nm":0}));

    {
        let project = session.project().unwrap();
        assert_eq!(project.components().count(), 1);
        assert_eq!(project.all_symbols().count(), 16);
        assert_eq!(project.for_sheet(sheet1).unwrap().symbols().len(), 14);
        assert_eq!(project.for_sheet(sheet2).unwrap().symbols().len(), 2);
        assert!(project.available_units(&component_id).is_empty());
        assert_eq!(project.check_symbol_overlaps(session.revision()).total_groups, 0);
    }

    // 3. Move and rotate units across both sheets.
    let unit_symbol = |project: &crate::Project, sheet: crate::SheetTarget, unit: &str| {
        project.for_sheet(sheet).unwrap().symbols().iter().find(|s| s.unit == unit).unwrap().clone()
    };
    let io0_id = unit_symbol(session.project().unwrap(), sheet1, "io-0").id();
    let supply14_id = unit_symbol(session.project().unwrap(), sheet2, "supply-14").id();
    let supply15_id = unit_symbol(session.project().unwrap(), sheet2, "supply-15").id();
    apply(&mut session, MOVE_SYMBOL, json!({"sheet":sheet1.id(),"symbol":io0_id,"x_nm":-38_100_000,"y_nm":0}));
    apply(&mut session, MOVE_SYMBOL, json!({"sheet":sheet2.id(),"symbol":supply14_id,"x_nm":-25_400_000,"y_nm":0}));
    apply(&mut session, ROTATE_SYMBOL, json!({"sheet":sheet2.id(),"symbol":supply15_id}));
    {
        let project = session.project().unwrap();
        assert_eq!(unit_symbol(project, sheet1, "io-0").position.x_nm, -38_100_000);
        assert_eq!(unit_symbol(project, sheet2, "supply-14").position.x_nm, -25_400_000);
        assert_eq!(unit_symbol(project, sheet2, "supply-15").rotation, 1);
        assert_eq!(project.check_symbol_overlaps(session.revision()).total_groups, 0);
    }

    // 4. Connect pins on sheet 1 and across sheets via a global net label, then verify connectivity & netlist.
    let io0 = unit_symbol(session.project().unwrap(), sheet1, "io-0");
    let io1 = unit_symbol(session.project().unwrap(), sheet1, "io-1");
    let supply14 = unit_symbol(session.project().unwrap(), sheet2, "supply-14");
    let supply15 = unit_symbol(session.project().unwrap(), sheet2, "supply-15");
    let io0_p0 = io0.terminals()[0];
    let io1_p0 = io1.terminals()[0];
    let io0_p1 = io0.terminals()[1];
    let io0_p2 = io0.terminals()[2];
    let s14_p0 = supply14.terminals()[0];
    let s15_p0 = supply15.terminals()[0];
    let s15_p1 = supply15.terminals()[1];
    apply(&mut session, CONNECT_PINS, json!({"sheet":sheet1.id(),"from":io0_p0.inspect(),"to":io1_p0.inspect()}));
    let io0_p1_at = session.project().unwrap().for_sheet(sheet1).unwrap().terminal_position(io0_p1).unwrap();
    let s14_p0_at = session.project().unwrap().for_sheet(sheet2).unwrap().terminal_position(s14_p0).unwrap();
    apply(
        &mut session,
        crate::net_labels::ADD,
        json!({"sheet":sheet1.id(),"name":"VDD_CORE","style":"global","x_nm":io0_p1_at.x_nm,"y_nm":io0_p1_at.y_nm}),
    );
    apply(
        &mut session,
        crate::net_labels::ADD,
        json!({"sheet":sheet2.id(),"name":"VDD_CORE","style":"global","x_nm":s14_p0_at.x_nm,"y_nm":s14_p0_at.y_nm}),
    );
    {
        let project = session.project().unwrap();
        let export = project.netlist().unwrap();
        assert!(export.findings.is_empty(), "{:?}", export.findings);
        assert_eq!(export.netlist.components.len(), 1);
        assert_eq!(export.netlist.components[0].units.len(), 16);
        assert_eq!(export.netlist.components[0].terminals.len(), 1024);
        assert_eq!(export.netlist.nets.len(), 2);
        assert_eq!(export.netlist.unconnected.len(), 1020);
        let vdd = export.netlist.nets.iter().find(|n| n.name == "VDD_CORE").unwrap();
        let vdd_pins: Vec<&str> = vdd.terminals.iter().map(|t| t.terminal.as_str()).collect();
        assert!(vdd_pins.contains(&io0_p1.number()) && vdd_pins.contains(&s14_p0.number()), "{vdd_pins:?}");
        let conn = project.electrical_connectivity();
        assert_eq!(
            conn.net_index_for_endpoint(crate::WireEndpoint::Terminal(io0_p1)),
            conn.net_index_for_endpoint(crate::WireEndpoint::Terminal(s14_p0))
        );
    }

    // 5. Check the full registry in order, including pin_conflict after multiply_driven.
    // Neither the bidirectional pair nor the bidirectional/power_in pair on VDD_CORE conflicts.
    let check_erc = |session: &mut Session, unconnected: usize| {
        let erc = session.execute(crate::erc::RUN, &json!({})).unwrap();
        let report = &erc["erc_report"];
        let runs = report["rules"].as_array().unwrap();
        assert_eq!(runs.len(), crate::erc::rules().len());
        for (run, rule) in runs.iter().zip(crate::erc::rules()) {
            assert_eq!(run["rule"], rule.id);
            let expected = if rule.id == crate::erc::NO_CONNECT.id { unconnected } else { 0 };
            assert_eq!(run["total_findings"], expected, "{}", rule.id);
        }
        assert_eq!(report["total_findings"], unconnected);
        assert_eq!(runs[0]["truncated"], true);
    };
    check_erc(&mut session, 1020);
    apply(&mut session, crate::no_connect::SET, json!({"target":{"part":component_id,"terminal":s15_p0.number()},"marked":true}));
    check_erc(&mut session, 1019);
    assert_eq!(session.project().unwrap().check_no_connects(session.revision()).total_findings, 1019);

    // 6. Cross-probing before placement, board update baseline, footprint placement, and all 1,024 counterparts.
    let io0_source = Source::Terminal(TerminalTarget { sheet: sheet1, terminal: io0_p0 });
    let s15_source = Source::Terminal(TerminalTarget { sheet: sheet2, terminal: s15_p0 });
    assert_eq!(session.resolve_counterparts(io0_source, session.revision()).status, Status::UnplacedPackage);
    assert_eq!(session.resolve_counterparts(s15_source, session.revision()).status, Status::UnplacedPackage);

    let review = session.execute(PREVIEW_UPDATE, &json!({"expected_revision":session.revision()})).unwrap();
    apply(&mut session, APPLY_UPDATE, json!({"plan_token":review["board_update_preview"]["plan_token"]}));
    apply(&mut session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component_id,"x_nm":0,"y_nm":0}));
    assert_eq!(session.project().unwrap().board.footprints().len(), 1);

    let verify_all_1024_counterparts = |project: &crate::Project, expected_map: &BTreeMap<String, Vec<String>>| {
        let board = project.board_target().unwrap();
        let fp_id = format!("footprint-{}", project.board.footprints()[0].id);
        let mut checked = std::collections::BTreeSet::new();
        for sheet_info in project.sheets() {
            let projection = project.for_sheet(sheet_info.target).unwrap();
            for symbol in projection.symbols() {
                if symbol.component_id() != component_id {
                    continue;
                }
                for term in symbol.terminals() {
                    let expected_pads = &expected_map[term.number()];
                    let t_src = Source::Terminal(TerminalTarget { sheet: sheet_info.target, terminal: term });
                    let fwd = project.resolve_counterparts(t_src);
                    assert_eq!(fwd.status, Status::Resolved, "terminal {}", term.number());
                    let expected_targets: Vec<_> =
                        expected_pads.iter().map(|pad| PadTarget { board, pad: Pad::parse(&fp_id, pad).unwrap().on_board(board.board) }).collect();
                    assert_eq!(fwd.pads, expected_targets);
                    let p_src = Source::Pad(PadTarget { board, pad: Pad::parse(&fp_id, &expected_pads[0]).unwrap().on_board(board.board) });
                    let rev = project.resolve_counterparts(p_src);
                    assert_eq!(rev.status, Status::Resolved, "pad {}", expected_pads[0]);
                    assert_eq!(rev.terminals, vec![TerminalTarget { sheet: sheet_info.target, terminal: term }]);
                    assert!(checked.insert(term.number().to_owned()));
                }
            }
        }
        assert_eq!(checked.len(), 1024);
        assert!(checked.iter().eq(expected_map.keys()));
    };
    verify_all_1024_counterparts(session.project().unwrap(), &fixture.part.packages["bga"].mapping);
    assert_eq!(session.resolve_counterparts(io0_source, session.revision() - 1).status, Status::Stale);

    // Add a cross-sheet net and run another board update; verify board netlist has 1 component and 1,024 pads.
    let io0_p2_at = session.project().unwrap().for_sheet(sheet1).unwrap().terminal_position(io0_p2).unwrap();
    let s15_p1_at = session.project().unwrap().for_sheet(sheet2).unwrap().terminal_position(s15_p1).unwrap();
    apply(
        &mut session,
        crate::net_labels::ADD,
        json!({"sheet":sheet1.id(),"name":"IO_LINK","style":"global","x_nm":io0_p2_at.x_nm,"y_nm":io0_p2_at.y_nm}),
    );
    apply(
        &mut session,
        crate::net_labels::ADD,
        json!({"sheet":sheet2.id(),"name":"IO_LINK","style":"global","x_nm":s15_p1_at.x_nm,"y_nm":s15_p1_at.y_nm}),
    );
    let review2 = session.execute(PREVIEW_UPDATE, &json!({"expected_revision":session.revision()})).unwrap();
    apply(&mut session, APPLY_UPDATE, json!({"plan_token":review2["board_update_preview"]["plan_token"]}));
    {
        let board_netlist = session.project().unwrap().boards().next().unwrap().netlist().unwrap();
        assert_eq!(board_netlist.netlist.components.len(), 1);
        assert_eq!(board_netlist.netlist.components[0].terminals.len(), 1024);
        assert!(board_netlist.netlist.nets.iter().any(|n| n.name == "IO_LINK"));
        for row in &board_netlist.netlist.components[0].terminals {
            assert_eq!(row.pads.as_deref(), Some(&fixture.part.packages["bga"].mapping[&row.terminal][..]));
        }
    }

    // 7. Unit removal retains one component and footprint, reports unplaced_unit/UnplacedSymbol, and Undo restores it.
    let board_target = session.project().unwrap().board_target().unwrap();
    let fp_id = format!("footprint-{}", session.project().unwrap().board.footprints()[0].id);
    let s15_pad_source =
        Source::Pad(PadTarget { board: board_target, pad: Pad::parse(&fp_id, s15_p0.number()).unwrap().on_board(board_target.board) });
    let io0_pad_source =
        Source::Pad(PadTarget { board: board_target, pad: Pad::parse(&fp_id, io0_p0.number()).unwrap().on_board(board_target.board) });
    apply(&mut session, DELETE_SYMBOL, json!({"sheet":sheet2.id(),"symbol":supply15_id}));
    {
        let project = session.project().unwrap();
        assert_eq!(project.components().count(), 1);
        assert_eq!(project.board.footprints().len(), 1);
        let export = project.netlist().unwrap();
        assert!(export.findings.iter().any(|f| f["kind"] == "unplaced_unit" && f["unit"] == "supply-15"), "{:?}", export.findings);
        assert_eq!(project.resolve_counterparts(s15_pad_source).status, Status::UnplacedSymbol);
        assert_eq!(project.resolve_counterparts(io0_pad_source).status, Status::Resolved);
    }
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(session.project().unwrap().resolve_counterparts(s15_pad_source).status, Status::Resolved);

    // 8. Definition revision: name-only adoption succeeds; footprint+map revision refuses naive adoption & bad map, then succeeds.
    let mut part_r2 = fixture.part.clone();
    part_r2.revision = 2;
    part_r2.name = "Banked BGA Rev 2".into();
    docs.insert("parts/banked-bga-r2.json".into(), part_r2.encode().unwrap());
    session.execute(LOAD, &json!({"source":"bga-review","documents":docs})).unwrap();
    let adopt_preview = session.execute(PREVIEW_ADOPTION, &json!({"instances":[component_id],"expected_revision":session.revision()})).unwrap();
    apply(&mut session, APPLY_ADOPTION, json!({"instances":[component_id],"preview":adopt_preview["preview"]}));
    assert_eq!(session.project().unwrap().components().count(), 1);
    assert_eq!(session.project().unwrap().board.footprints().len(), 1);

    let mut fp_r2: serde_json::Value = serde_json::from_str(&fixture.footprint_text).unwrap();
    fp_r2["revision"] = json!(2);
    fp_r2["pads"][0]["center"]["x_nm"] = json!(fp_r2["pads"][0]["center"]["x_nm"].as_i64().unwrap() + 100_000);
    docs.insert("footprints/bga-1024-r2.json".into(), fp_r2.to_string());
    let mut part_r3 = part_r2.clone();
    part_r3.revision = 3;
    let pkg_r3 = part_r3.packages.get_mut("bga").unwrap();
    pkg_r3.footprint.revision = 2;
    let swapped_a = fixture.plan.pins[0].number.clone();
    let swapped_b = fixture.plan.pins[1].number.clone();
    pkg_r3.mapping.insert(swapped_a.clone(), vec![swapped_b.clone()]);
    pkg_r3.mapping.insert(swapped_b.clone(), vec![swapped_a.clone()]);
    let expected_r3_map = pkg_r3.mapping.clone();
    docs.insert("parts/banked-bga-r3.json".into(), part_r3.encode().unwrap());
    session.execute(LOAD, &json!({"source":"bga-review","documents":docs})).unwrap();

    let adopt_err = session.execute(PREVIEW_ADOPTION, &json!({"instances":[component_id],"expected_revision":session.revision()})).unwrap_err();
    assert!(adopt_err.to_string().contains("changes part semantics or exact dependencies"), "{adopt_err}");

    let fp_target = json!({"board":board_target.board,"part_instance":component_id});
    let fp_preview = session.execute(PREVIEW_FOOTPRINT_REVISION, &fp_target).unwrap();
    let before_fp_rev = session.snapshot().unwrap();
    let bad_fp_err = session
        .apply(
            APPLY_FOOTPRINT_REVISION,
            &json!({"board":board_target.board,"part_instance":component_id,"expected_revision":session.revision(),
                "acceptance":fp_preview["acceptance"],"mapping":fixture.part.packages["bga"].mapping}),
        )
        .unwrap_err();
    assert!(bad_fp_err.to_string().contains("declared map"), "{bad_fp_err}");
    assert!(Arc::ptr_eq(&before_fp_rev, &session.snapshot().unwrap()));

    apply(
        &mut session,
        APPLY_FOOTPRINT_REVISION,
        json!({"board":board_target.board,"part_instance":component_id,"acceptance":fp_preview["acceptance"],"mapping":expected_r3_map}),
    );
    assert_eq!(session.project().unwrap().board.footprints()[0].definition_revision, 2);
    assert_eq!(session.project().unwrap().components().count(), 1);
    verify_all_1024_counterparts(session.project().unwrap(), &expected_r3_map);

    // 9. Clipboard copy/paste, Undo/Redo, and folder/archive save/reopen preserve identity and all 1,024 mappings.
    let pre_paste = session.snapshot().unwrap();
    let copied = session
        .execute(
            crate::clipboard::COPY,
            &json!({"sheet":sheet2.id(),"items":{"symbols":[supply14_id, supply15_id],"wires":[]},"expected_revision":session.revision()}),
        )
        .unwrap();
    apply(
        &mut session,
        crate::clipboard::PASTE,
        json!({"sheet":sheet2.id(),"text":copied["clipboard"],"x_nm":101_600_000,"y_nm":0,"connect_pins":false}),
    );
    assert_eq!(session.project().unwrap().components().count(), 2);
    let pasted_component = session.project().unwrap().components().find(|c| c.id() != component_id).unwrap().ordinal;
    let check_paste = |project: &crate::Project| {
        let assignment = &project.board.assignments[&pasted_component];
        assert_eq!(assignment.mapping.len(), 1024);
        for (terminal, pads) in &expected_r3_map {
            assert_eq!(assignment.mapping[terminal].pads(), pads.as_slice());
        }
        assert_eq!(project.board.footprints().len(), 1);
    };
    check_paste(session.project().unwrap());
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(session.project().unwrap().components().count(), 1);
    session.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(session.project().unwrap().components().count(), 2);
    check_paste(session.project().unwrap());
    session.apply("edit.undo", &json!({})).unwrap();
    // Undo restores authored data but must not recycle numeric IDs allocated by paste.
    crate::assert_same_content(&pre_paste, &session.snapshot().unwrap());

    let saved_docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let reopened_folder = decode_documents(&saved_docs).unwrap();
    assert_eq!(encode_documents(reopened_folder.clone()).unwrap(), saved_docs);
    verify_all_1024_counterparts(&reopened_folder, &expected_r3_map);

    let saved_archive = encode_packed(session.snapshot().unwrap()).unwrap();
    let reopened_archive = decode_packed(&saved_archive).unwrap().project;
    assert_eq!(encode_packed(reopened_archive.clone()).unwrap(), saved_archive);
    verify_all_1024_counterparts(&reopened_archive, &expected_r3_map);
}

/// Project complete terminal tables through the native limit; duplicate display names are not identities.
#[test]
fn pin_map_keeps_every_row_through_the_native_limit() {
    let docs = documents();
    let mut symbol = crate::library::parse_symbol(&docs["symbols/resistor.json"]).unwrap();
    let mut footprint = (*crate::board::definition::read_saved(docs["footprints/resistor-0603.json"].as_bytes()).unwrap()).clone();
    let mut package = PartDefinition::read(&docs["parts/resistor.json"]).unwrap().packages["0603"].clone();
    let pin = symbol.pins[0].clone();
    let pad = footprint.pads[0].clone();
    for count in [128, 1024] {
        symbol.pins.clear();
        footprint.pads.clear();
        package.mapping.clear();
        for index in 0..count {
            let number = index.to_string();
            let land = format!("P{index}");
            let mut entry = pin.clone();
            entry.number.clone_from(&number);
            symbol.pins.push(entry);
            let mut contact = pad.clone();
            contact.number.clone_from(&land);
            footprint.pads.push(contact);
            package.mapping.insert(number, vec![land]);
        }
        let map = package.pin_map(&symbol, &footprint).unwrap();
        assert_eq!(map.rows.len(), count);
        for (i, row) in map.rows.iter().enumerate() {
            assert_eq!(row.terminal, i.to_string());
            assert_eq!(row.pads, [format!("P{i}")]);
        }
        let swap = PinMapEdit {
            package: "0603".into(),
            terminal: "0".into(),
            old_pad: "P0".into(),
            new_pad: format!("P{}", count - 1),
            released: ReleasedPad::Swap,
        };
        let (swapped, preview) = package.prepare_pin_map(&symbol, &footprint, &swap).unwrap();
        assert_eq!(preview.changes.len(), 2);
        assert_eq!(swapped.mapping["0"], [format!("P{}", count - 1)]);
        assert_eq!(swapped.mapping[&(count - 1).to_string()], ["P0"]);
    }
}

/// Fixed part parameters require declared, correctly typed category fields and canonical quantities.
#[test]
fn typed_fixed_values_and_uncategorized_parts_have_distinct_meanings() {
    let docs = documents();
    let mut category = Category::read(&docs["categories/resistor.json"]).unwrap();
    category.fields.insert("parts-demo:description".into(), Field { name: "Description".into(), value_type: FieldType::Text {} });
    category.fields.insert("parts-demo:shielded".into(), Field { name: "Shielded".into(), value_type: FieldType::Boolean {} });
    let mut part = PartDefinition::read(&docs["parts/resistor.json"]).unwrap();
    part.fixed_parameters.insert("parts-demo:description".into(), Value::Text { value: "Original generic part".into() });
    part.fixed_parameters.insert("parts-demo:shielded".into(), Value::Boolean { value: false });
    part.fixed_parameters.insert("pcbcraft:resistance".into(), Value::Quantity { value: "0.1".into(), unit: "Ohm".into() });
    part.validate_category(Some(&category)).unwrap();
    for value in [
        Value::Text { value: "MPN-1".into() },
        Value::Quantity { value: "0.1".into(), unit: "V".into() },
        Value::Quantity { value: "0.10".into(), unit: "Ohm".into() },
    ] {
        part.fixed_parameters.insert("pcbcraft:resistance".into(), value);
        assert!(part.validate_category(Some(&category)).is_err());
    }
    part.fixed_parameters.clear();
    part.category = None;
    part.packages.clear();
    part.validate_category(None).unwrap();
    let encoded = part.encode().unwrap();
    assert_eq!(PartDefinition::read(&encoded).unwrap().encode().unwrap(), encoded);
    let encoded = category.encode().unwrap();
    assert_eq!(Category::read(&encoded).unwrap().encode().unwrap(), encoded);
}

/// Closed formats reject metadata from other record kinds, duplicate IDs and incompatible versions.
#[test]
fn strict_native_files_reject_ambiguous_or_misowned_content() {
    let docs = documents();
    let mut part: serde_json::Value = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
    for (key, value) in [("manufacturer", json!("Vendor")), ("mpn", json!("ABC")), ("pads", json!([])), ("format", json!("pcbcraft-part/99"))] {
        let mut changed = part.clone();
        changed[key] = value;
        assert!(PartDefinition::read(&changed.to_string()).is_err());
    }
    let package = part["packages"]["0603"].to_string();
    part["packages"] = json!({});
    let mut encoded = part.to_string();
    encoded = encoded.replace("\"packages\":{}", &format!("\"packages\":{{\"same\":{package},\"same\":{package}}}"));
    assert!(PartDefinition::read(&encoded).unwrap_err().contains("duplicate native record identities"));
    let mut category: serde_json::Value = serde_json::from_str(&docs["categories/resistor.json"]).unwrap();
    category["fields"]["pcbcraft:resistance"]["value_type"]["unit"] = json!("V");
    assert!(Category::read(&category.to_string()).is_err());
    category["fields"]["pcbcraft:resistance"]["value_type"] = json!({"type":"text","unit":"V"});
    assert!(Category::read(&category.to_string()).is_err());
}

/// Cached resolution is stable within a generation and cannot survive a conflicting field meaning.
#[test]
fn category_field_conflicts_invalidate_resolution_without_changing_old_snapshots() {
    let docs = documents();
    let mut catalog = Catalog::default();
    catalog.install("demo", Arc::new(NativeSource::load(&docs).unwrap())).unwrap();
    let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    assert!(std::ptr::eq(catalog.resolve_part(&reference).unwrap(), catalog.resolve_part(&reference).unwrap()));
    let old = catalog.clone();
    let mut category: serde_json::Value = serde_json::from_str(&docs["categories/resistor.json"]).unwrap();
    category["id"] = json!("incompatible-field");
    category["fields"]["pcbcraft:resistance"]["value_type"] = json!({"type":"quantity","quantity":"voltage","unit":"V"});
    let changed = Documents::from([("library.json".into(), docs["library.json"].clone()), ("categories/other.json".into(), category.to_string())]);
    catalog.install("conflicting-field", Arc::new(NativeSource::load(&changed).unwrap())).unwrap();
    assert!(catalog.resolve_part(&reference).unwrap_err().contains("Conflicting type definitions"));
    assert!(old.resolve_part(&reference).is_ok());
    catalog.remove("conflicting-field").unwrap();
    assert!(catalog.resolve_part(&reference).is_ok());
}

/// Symbol defaults survive native authoring export, project pinning and offline save/reopen.
#[test]
fn symbol_category_binding_round_trips_without_reinterpreting_older_formats() {
    let docs = documents();
    let mut symbol = crate::library::parse_symbol(&docs["symbols/resistor.json"]).unwrap();
    symbol.library = "parts-demo".into();
    symbol.provenance =
        Some(crate::library::sources::Provenance { library_name: "Native Parts Demo".into(), license: "MIT OR Apache-2.0".into(), origin: None });
    let mut item = crate::authoring::Item::from_symbol(&symbol).unwrap();
    item.behavior = Some(crate::library::Behavior::Power { terminal: "1".into() });
    item.defaults = Some(crate::library::Defaults::default());
    let exported = item.export_native().unwrap();
    assert_eq!(exported["format"], crate::library::SYMBOL_FORMAT_V5);
    assert_eq!(exported["category"], json!(symbol.category));
    assert!(exported["terminals"][0].get("name").is_none());
    let reopened = crate::library::parse_symbol(&exported.to_string()).unwrap();
    assert_eq!(reopened.power_terminal(), Some("1"));
    assert_eq!(reopened.defaults, item.defaults);

    item.behavior = None;
    item.defaults = None;
    item.category = None;
    let exported = item.export_native().unwrap();
    assert_eq!(exported["format"], crate::library::SYMBOL_FORMAT_V5);
    for field in ["behavior", "defaults", "category"] {
        assert!(exported.get(field).is_none());
    }
    let saved = serde_json::to_value(crate::library::saved_copy(&symbol)).unwrap();
    assert_eq!(*crate::library::read_saved_copy(saved).unwrap(), symbol);
    let mut old: serde_json::Value = serde_json::from_str(&docs["symbols/resistor.json"]).unwrap();
    old["format"] = json!("pcbcraft-symbol/2");
    assert!(crate::library::parse_symbol(&old.to_string()).is_err());
    old.as_object_mut().unwrap().remove("category");
    assert!(crate::library::parse_symbol(&old.to_string()).is_ok());
}

/// Plain canonical decimals preserve precision and reject alternate spellings, floats and exponents.
#[test]
fn canonical_decimals_are_exact_bounded_and_language_independent() {
    for value in ["0", "1", "-1", "0.1", "-0.1", "100000000000000000000000000000000000", "0.000000000000000001"] {
        assert!(decimal(value), "{value}");
    }
    for value in [
        "",
        "-0",
        "00",
        "01",
        "1.",
        ".1",
        "1.0",
        "1e3",
        "NaN",
        "1 V",
        "+1",
        " 1",
        "1\n",
        "0.0000000000000000001",
        "1000000000000000000000000000000000000",
    ] {
        assert!(!decimal(value), "{value}");
    }
}

/// Equivalent input spellings yield byte-equivalent canonical values through the shared command.
#[test]
fn quantity_input_normalizes_prefixes_units_and_precision_without_floats() {
    let mut session = crate::Session::default();
    let expected = json!({"type":"quantity","value":"0.1","unit":"Ohm"});
    for input in ["100m", "0.1R", "100 mΩ", "100 milli ohms", "0.100 Ohm", "1e-1Ω"] {
        let parsed = session.execute("library.parse_quantity", &json!({"quantity":"resistance","value":input})).unwrap();
        assert_eq!(parsed, expected, "{input}");
    }
    for (quantity, input, value, unit) in [
        (Quantity::Resistance, "1M", "1000000", "Ohm"),
        (Quantity::Capacitance, "100nF", "0.0000001", "F"),
        (Quantity::Length, "100 mm", "0.1", "m"),
        (Quantity::Ratio, "1%", "0.01", "1"),
        (Quantity::Voltage, "-1.2 mV", "-0.0012", "V"),
    ] {
        assert_eq!(
            serde_json::to_value(quantity.parse(input).map(Value::from).unwrap()).unwrap(),
            json!({"type":"quantity","value":value,"unit":unit})
        );
    }
    for input in ["1 V", "MPN-1", "1e999", "1.2.3", "1e-19", "", "NaN", "100 μV"] {
        assert!(Quantity::Resistance.parse(input).is_err(), "{input}");
    }
    assert_eq!(Quantity::Resistance.parse("-0.000 Ω").map(Value::from).unwrap(), Value::Quantity { value: "0".into(), unit: "Ohm".into() });
}

/// A part's single exact symbol reference includes every unit and its complete physical map.
#[test]
fn multiunit_part_resolves_one_symbol_and_whole_package_map() {
    let mut documents = documents();
    documents.insert("symbols/dual-amplifier.json".into(), include_str!("../../../../../examples/native-parts/symbols/dual-amplifier.json").into());
    documents.insert("parts/dual-amplifier.json".into(), include_str!("../../../../../examples/native-parts/parts/dual-amplifier.json").into());
    documents.insert(
        "footprints/illustrative-six-pad.json".into(),
        include_str!("../../../../../examples/native-parts/footprints/illustrative-six-pad.json").into(),
    );
    let mut catalog = Catalog::default();
    let source = Arc::new(NativeSource::load(&documents).unwrap());
    assert!(source.problems().is_empty(), "{:?}", source.problems());
    catalog.install("multiunit", source).unwrap();
    let reference = Reference { library: "parts-demo".into(), id: "dual-amplifier".into(), revision: 1 };
    let resolved = catalog.resolve_part(&reference).unwrap();
    assert_eq!(resolved.symbol.as_ref().unwrap().units().len(), 2);
    assert_eq!(resolved.symbol.as_ref().unwrap().pins().len(), 6);
    assert_eq!(resolved.definition.packages["six-pad"].mapping.len(), 6);
    assert_eq!(resolved.footprints.len(), 1);
    assert_eq!(resolved.inspect()["symbol"]["format"], "pcbcraft-symbol/4");
}

/// Canonical decimal comparisons retain all 18 fractional places across signs and magnitude changes.
#[test]
fn requirements_preserve_precision_types_and_unknown_specifications() {
    let category = Category::read(include_str!("../../../../../examples/native-parts/categories/resistor.json")).unwrap();
    let field = &category.fields["pcbcraft:resistance"];
    let quantity = |value: &str| Value::Quantity { value: value.into(), unit: "Ohm".into() };
    let range = Requirement::Range { minimum: quantity("-10.000000000000000001"), maximum: quantity("0.000000000000000001") };
    range.validate(field).unwrap();
    for value in ["-10", "-0.000000000000000001", "0", "0.000000000000000001"] {
        assert!(range.matches(&quantity(value)), "{value}");
    }
    for value in ["-10.000000000000000002", "0.000000000000000002", "100"] {
        assert!(!range.matches(&quantity(value)), "{value}");
    }
    assert!(!range.matches(&Value::Quantity { value: "0".into(), unit: "V".into() }));
    assert!(Requirement::Range { minimum: quantity("10"), maximum: quantity("9") }.validate(field).is_err());
    let one = Requirement::OneOf { values: vec![quantity("0.1"), quantity("100")] };
    one.validate(field).unwrap();
    assert!(one.matches(&quantity("0.1")));
    assert!(!one.matches(&quantity("1")));
    assert!(Requirement::OneOf { values: vec![quantity("0.1"), quantity("0.1")] }.validate(field).is_err());
    assert!(Requirement::AtMost { value: Value::Choice { value: "thin-film".into() } }.validate(&category.fields["parts-demo:technology"]).is_err());
    assert_eq!(field.parse_input("100 mΩ").unwrap(), quantity("0.1"));
}

/// The advertised value shape for a quantity requires `unit`, as the parser does, in every operator branch.
#[test]
fn advertised_quantity_requirements_require_a_unit() {
    let schema = unit_requirements_schema();
    let branches = schema["additionalProperties"]["oneOf"].as_array().unwrap();
    let mut shapes =
        vec![branches[0]["properties"]["value"].clone(), branches[1]["properties"]["minimum"].clone(), branches[1]["properties"]["maximum"].clone()];
    shapes.push(branches[2]["properties"]["values"]["items"].clone());
    for shape in shapes {
        let variants = shape["oneOf"].as_array().expect("value shape lists one variant per value type");
        let quantity = variants.iter().find(|variant| variant["properties"]["type"]["const"] == "quantity").expect("quantity variant");
        let required: Vec<&str> = quantity["required"].as_array().unwrap().iter().filter_map(|name| name.as_str()).collect();
        assert!(required.contains(&"unit"), "{required:?}");
        let others = variants.iter().find(|variant| variant["properties"]["type"]["enum"].is_array()).expect("other variant");
        assert_eq!(others["properties"]["type"]["enum"], json!(["integer", "choice", "text", "boolean"]));
    }
    // The runtime parser refuses the same quantity without a unit, so the advertised shape and the parser agree.
    assert!(serde_json::from_value::<Requirement>(json!({"operator":"exact","value":{"type":"quantity","value":"1"}})).is_err());
}

/// Manufacturer records accept only canonical declared fields and explicit native package relationships.
#[test]
fn manufacturer_records_validate_metadata_and_category_meaning() {
    let text = include_str!("../../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json");
    let record = ManufacturerPart::read(text).unwrap();
    assert_eq!(ManufacturerPart::read(&record.encode().unwrap()).unwrap(), record);
    let mut catalog = Catalog::default();
    catalog.install("test", Arc::new(NativeSource::load(&documents()).unwrap())).unwrap();
    let part = catalog.resolve_part(&record.part).unwrap();
    record.validate_part(part).unwrap();
    let mut bad = record.clone();
    bad.specifications.insert("pcbcraft:resistance".into(), Value::Quantity { value: "100".into(), unit: "mOhm".into() });
    assert!(bad.validate().is_err());
    bad = record.clone();
    bad.package = "missing".into();
    assert!(bad.validate_part(part).is_err());
    bad = record.clone();
    bad.specifications.insert("vendor:unknown".into(), Value::Boolean { value: true });
    assert!(bad.validate_part(part).is_err());
    for url in ["https://", "file:///tmp/example.pdf", "https://example.invalid/a b.pdf"] {
        bad = record.clone();
        bad.datasheet = Some(url.into());
        assert!(bad.validate().is_err(), "{url}");
    }
    assert!(
        ManufacturerPart::read(
            &text.replace(
                "\"specifications\": {",
                "\"specifications\": {\"pcbcraft:tolerance\":{\"type\":\"quantity\",\"value\":\"1\",\"unit\":\"1\"},"
            )
        )
        .is_err()
    );
}

/// Native textual values keep their literal spelling when quantity formatting is shared.
#[test]
fn native_text_display_remains_literal() {
    assert_eq!(Value::Text { value: "DNP".into() }.display(), "DNP");
}

/// The original /1 document, and a /2 copy of it, are the unchanged encoding baselines.
fn legacy_bytes() -> &'static str {
    include_str!("../../../../../examples/native-parts/parts/resistor.json")
}
fn plain_part() -> PartDefinition {
    let mut part = PartDefinition::read(legacy_bytes()).unwrap();
    part.format = PART_FORMAT.into();
    part
}
fn metadata_json() -> serde_json::Value {
    let mut value: serde_json::Value = serde_json::from_str(legacy_bytes()).unwrap();
    value["format"] = json!(METADATA_PART_FORMAT);
    value["description"] = json!("Precision thin-film resistor");
    value["keywords"] = json!(["precision", "thin film"]);
    value["links"] = json!([{"label":"Datasheet","url":"https://example.invalid/ds.pdf"}]);
    value
}
fn read_json(value: &serde_json::Value) -> Result<PartDefinition, String> {
    PartDefinition::read(&value.to_string())
}

/// Retained /1, plain /2 and rated /4 bytes stay byte-for-byte stable, while /3 remains unused.
#[test]
fn older_part_formats_stay_byte_for_byte_stable() {
    let legacy = legacy_bytes();
    let part = PartDefinition::read(legacy).unwrap();
    assert_eq!(part.format, LEGACY_PART_FORMAT);
    assert_eq!(part.encode().unwrap(), legacy);

    let plain = plain_part();
    let plain_text = plain.encode().unwrap();
    assert_eq!(PartDefinition::read(&plain_text).unwrap().encode().unwrap(), plain_text);
    let plain_value: serde_json::Value = serde_json::from_str(&plain_text).unwrap();
    assert!(plain_value.get("description").is_none() && plain_value.get("keywords").is_none() && plain_value.get("links").is_none());

    let mut rated = plain.clone();
    rated.set_supply_range("1", "4.5 V", "36 V").unwrap();
    rated.format = RATED_PART_FORMAT.into();
    let rated_text = rated.encode().unwrap();
    assert_eq!(PartDefinition::read(&rated_text).unwrap().encode().unwrap(), rated_text);
    let rated_value: serde_json::Value = serde_json::from_str(&rated_text).unwrap();
    assert_eq!(rated_value["terminal_ratings"]["1"]["supply_min"]["value"], "4.5");
    assert!(rated_value.get("description").is_none());

    rated.set_supply_range("1", "", "").unwrap();
    assert_eq!(rated.format, CURRENT_PART_FORMAT);
    assert!(rated.terminal_ratings.is_empty());
    assert_eq!(PartDefinition::read(&rated.encode().unwrap()).unwrap(), rated);

    let mut sentinel = plain;
    sentinel.format = "pcbcraft-part/3".into();
    assert!(sentinel.encode().unwrap_err().contains("Unsupported native format"));
    let mut forged = metadata_json();
    forged["format"] = json!("pcbcraft-part/3");
    assert!(read_json(&forged).is_err());
}

/// Description, keyword and link fields accept exact bounds and reject malformed or ambiguous input.
#[test]
fn part_metadata_fields_are_bounded_canonical_and_null_intolerant() {
    let valid = metadata_json();
    let part = read_json(&valid).unwrap();
    assert_eq!(part.format, METADATA_PART_FORMAT);
    let encoded = part.encode().unwrap();
    assert_eq!(PartDefinition::read(&encoded).unwrap(), part);
    assert_eq!(serde_json::from_str::<serde_json::Value>(&encoded).unwrap()["keywords"][0], "precision");

    for (field, value) in [
        ("description", json!(null)),
        ("description", json!("")),
        ("description", json!(" leading")),
        ("description", json!("line\nbreak")),
        ("description", json!("x".repeat(MAX_DESCRIPTION_CHARS + 1))),
        ("keywords", json!(null)),
        ("keywords", json!([])),
        ("keywords", json!([""])),
        ("keywords", json!(["   "])),
        ("keywords", json!(["x".repeat(MAX_KEYWORD_CHARS + 1)])),
        ("keywords", json!(["tab\there"])),
        ("keywords", json!(vec!["k"; MAX_KEYWORDS + 1])),
        ("keywords", json!(["Precision", "precision"])),
        ("keywords", json!(["Precision", " precision "])),
        ("links", json!(null)),
        ("links", json!([])),
        ("links", json!([{"label":"","url":"https://example.invalid"}])),
        ("links", json!([{"label":"x".repeat(MAX_LINK_LABEL_CHARS + 1),"url":"https://example.invalid"}])),
        ("links", json!([{"label":"Datasheet","url":"https://example.invalid"},{"label":" datasheet ","url":"https://other.invalid"}])),
        ("links", json!((0..MAX_LINKS + 1).map(|_| json!({"label":"A","url":"https://example.invalid"})).collect::<Vec<_>>())),
        ("links", json!([{"label":"Datasheet","url":"file:///tmp/x.pdf"}])),
    ] {
        let mut changed = valid.clone();
        changed[field] = value;
        assert!(read_json(&changed).is_err(), "{field}: {changed}");
    }

    // Exact limits still round-trip, and keyword/label whitespace is normalized on storage.
    let mut edge = valid.clone();
    edge["description"] = json!("x".repeat(MAX_DESCRIPTION_CHARS));
    edge["keywords"] = json!((0..MAX_KEYWORDS).map(|i| format!("k{i}")).collect::<Vec<_>>());
    edge["links"] = json!((0..MAX_LINKS).map(|i| json!({"label":format!("L{i}"),"url":format!("https://example.invalid/{i}")})).collect::<Vec<_>>());
    read_json(&edge).unwrap();
    let mut trimmed = valid.clone();
    trimmed["keywords"] = json!(["  Precision  "]);
    trimmed["links"] = json!([{"label":"  Datasheet  ","url":"http://example.invalid/a?b=1#c"}]);
    let stored = read_json(&trimmed).unwrap();
    assert_eq!(stored.keywords, ["Precision"]);
    assert_eq!(stored.links[0].label, "Datasheet");
    assert_eq!(stored.encode().unwrap(), PartDefinition::read(&stored.encode().unwrap()).unwrap().encode().unwrap());
}

/// Link URLs use one shared HTTP(S) rule with the manufacturer datasheet field.
#[test]
fn part_link_urls_reject_every_malformed_form_but_accept_bounded_https() {
    let valid = metadata_json();
    let malformed: Vec<serde_json::Value> = vec![
        json!("ftp://example.invalid/x"),
        json!("file:///tmp/x.pdf"),
        json!("//example.invalid/x"),
        json!("http://"),
        json!("https://?x"),
        json!("https://#x"),
        json!("https://example.invalid:abc/datasheet"),
        json!("https://example.invalid:65536/datasheet"),
        json!("https://[bogus]/datasheet"),
        json!("https://example.invalid/a b"),
        json!("https://exa mple.invalid"),
        json!("https://example.invalid/\t"),
        json!("HTTP://example.invalid"),
        json!("example.invalid/x"),
        json!(format!("https://e.invalid/{}", "a".repeat(MAX_LINK_URL_CHARS - 18 + 1))),
    ];
    for url in malformed {
        let mut changed = valid.clone();
        changed["links"] = json!([{"label":"Datasheet","url":url}]);
        assert!(read_json(&changed).is_err(), "{url}");
    }
    let mut edge = valid.clone();
    edge["links"] = json!([{"label":"Datasheet","url":format!("https://e.invalid/{}", "a".repeat(MAX_LINK_URL_CHARS - 18))}]);
    let part = read_json(&edge).unwrap();
    assert_eq!(part.links[0].url.chars().count(), MAX_LINK_URL_CHARS);
    for url in ["http://example.invalid", "https://example.invalid/a?b=1#c", "https://example.invalid:8443/datasheet", "https://[::1]:443/x"] {
        let mut changed = valid.clone();
        changed["links"] = json!([{"label":"Datasheet","url":url}]);
        assert!(read_json(&changed).is_ok(), "{url}");
    }
    // The extracted helper keeps the manufacturer error and refusal behavior intact.
    let mut manufacturer: serde_json::Value =
        serde_json::from_str(include_str!("../../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")).unwrap();
    for url in ["ftp://example.invalid/x", "https://", "https://example.invalid/a b"] {
        manufacturer["datasheet"] = json!(url);
        assert!(ManufacturerPart::read(&manufacturer.to_string()).is_err(), "{url}");
    }
}

/// Format ownership is strict: metadata requires /5, ratings require /4 or /5, and /5 needs content.
#[test]
fn part_metadata_and_ratings_require_their_exact_envelope() {
    for format in [LEGACY_PART_FORMAT, PART_FORMAT, RATED_PART_FORMAT] {
        let mut changed = metadata_json();
        changed["format"] = json!(format);
        assert!(read_json(&changed).unwrap_err().contains("pcbcraft-part/5"), "{format}");
    }
    let mut empty = metadata_json();
    for field in ["description", "keywords", "links"] {
        empty.as_object_mut().unwrap().remove(field);
    }
    let error = read_json(&empty).unwrap_err();
    assert!(error.contains("pcbcraft-part/5"), "{error}");

    let mut rated_plain: serde_json::Value = serde_json::from_str(&plain_part().encode().unwrap()).unwrap();
    rated_plain["terminal_ratings"] = json!({"1":{"supply_min":{"type":"quantity","value":"4.5","unit":"V"}}});
    assert!(read_json(&rated_plain).unwrap_err().contains("pcbcraft-part/4"));

    let mut unrated = metadata_json();
    unrated["terminal_ratings"] = json!({});
    assert!(read_json(&unrated).is_err());
    let mut rated = metadata_json();
    rated["terminal_ratings"] = json!({"1":{"supply_min":null}});
    assert!(read_json(&rated).is_err());
    let mut rated_and_described = metadata_json();
    rated_and_described["terminal_ratings"] = json!({"1":{"supply_min":{"type":"quantity","value":"4.5","unit":"V"}}});
    let part = read_json(&rated_and_described).unwrap();
    assert_eq!(part.format, METADATA_PART_FORMAT);
    assert_eq!(part.encode().unwrap(), PartDefinition::read(&part.encode().unwrap()).unwrap().encode().unwrap());

    // A rating always names a power_in terminal of the exact symbol, with or without metadata.
    let symbol = crate::library::parse_symbol(&documents()["symbols/resistor.json"]).unwrap();
    assert!(part.validate_rating_terminals(Some(&symbol)).unwrap_err().contains("power_in"));
    assert!(part.validate_rating_terminals(None).unwrap_err().contains("exact symbol"));
}

/// Search text is lowercase description plus normalized keywords, never link text.
#[test]
fn part_search_text_uses_only_description_and_keywords() {
    let mut part = plain_part();
    part.description = Some("Präzisions-Widerstand".into());
    part.keywords = vec!["LOW-Noise".into(), "Präzision".into()];
    part.links = vec![PartLink { label: "Supplier Portal".into(), url: "https://vendor.invalid/portal".into() }];
    let text = part.search_text();
    assert_eq!(text, "präzisions-widerstand low-noise präzision");
    assert!(!text.contains("supplier") && !text.contains("vendor"));
    let without = plain_part();
    assert_eq!(without.search_text(), "");
}

/// Catalog search finds a part by description or keyword (including Unicode case), not by link text.
#[test]
fn part_description_and_keywords_are_searchable_but_links_are_not() {
    let mut docs = documents();
    let mut part: serde_json::Value = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
    part["format"] = json!(METADATA_PART_FORMAT);
    part["description"] = json!("Cryogenic cryostat interface");
    part["keywords"] = json!(["Präzision", "low-noise"]);
    part["links"] = json!([{"label":"Supplier Portal","url":"https://vendor.invalid/portal"}]);
    docs.insert("parts/resistor.json".into(), part.to_string());
    let source = NativeSource::load(&docs).unwrap();
    assert!(source.problems().is_empty(), "{:?}", source.problems());
    let mut catalog = Catalog::default();
    catalog.install("search", Arc::new(source)).unwrap();
    for query in ["cryogenic", "CRYOSTAT", "präzision", "PRÄZISION", "LOW-NOISE", "interface"] {
        assert_eq!(catalog.search(query, Some(Kind::Part)).len(), 1, "{query}");
    }
    for query in ["supplier", "portal", "vendor.invalid", "datasheet"] {
        assert!(catalog.search(query, Some(Kind::Part)).is_empty(), "{query}");
    }
    assert_eq!(catalog.search("low-noise", Some(Kind::Symbol)).len(), 0);
}

/// Build a synthetic 32×32 (1,024-pad) BGA footprint via the shared ball-grid array generator
/// (0.8 mm pitch, JEDEC skip set per IPC-SM-782A Section 14.0 ¶4.5 / IPC-7351 §14.2.5) and a
/// matching symbol omitting `omitted_terminals`.
fn synthetic_bga_1024_fixture(
    omitted_terminals: &[&str],
) -> (crate::schematic::SymbolDefinition, crate::board::definition::FootprintDefinition, String, String) {
    use crate::authoring::{Action, ArrayNumbering, Item, Kind as AuthoringKind, Session as AuthoringSession};
    use crate::schematic::Point;

    let mut authoring = AuthoringSession::new(Item::new(AuthoringKind::Footprint).unwrap(), false).unwrap();
    authoring.execute(0, Action::Delete { objects: vec![2, 3] }).unwrap();
    authoring
        .execute(
            1,
            Action::Array {
                objects: vec![1],
                columns: 32,
                rows: 32,
                column_step: Point { x_nm: 800_000, y_nm: 0 },
                row_step: Point { x_nm: 0, y_nm: 800_000 },
                numbering: Some(ArrayNumbering::BallGrid { skip_jedec: true }),
            },
        )
        .unwrap();
    let mut native_fp = authoring.snapshot().export_native().unwrap();
    native_fp["library"] = json!("bga-review");
    native_fp["id"] = json!("bga-1024");
    native_fp["revision"] = json!(1);
    let footprint_text = serde_json::to_string_pretty(&native_fp).unwrap();
    let footprint: crate::board::definition::FootprintDefinition = serde_json::from_value(native_fp).unwrap();
    footprint.validate().unwrap();
    assert_eq!(footprint.pads.len(), 1024);

    let names: Vec<String> = footprint.pads.iter().map(|pad| pad.number.clone()).filter(|name| !omitted_terminals.contains(&name.as_str())).collect();
    let units: Vec<_> = names
        .chunks(128)
        .enumerate()
        .map(|(unit, chunk)| {
            let pins: Vec<_> = chunk
                .iter()
                .enumerate()
                .map(|(index, name)| json!({"terminal":name,"at_nm":[(index as i64 % 16 - 8) * 1_270_000,(index as i64 / 16 - 4) * 1_270_000]}))
                .collect();
            json!({"id":format!("u{}", unit + 1),"drawing":[{"type":"rect","min_nm":[-11_430_000,-6_350_000],"max_nm":[10_160_000,5_080_000]}],"pins":pins})
        })
        .collect();
    let terminals: Vec<_> = names.iter().map(|name| json!({"id":name,"electrical_type":"passive"})).collect();
    let symbol_json = json!({"format":"pcbcraft-symbol/4","id":"bga-1024","revision":1,"name":"BGA 32x32","reference_prefix":"U",
        "default_value":"BGA1024","terminals":terminals,"units":units});
    let symbol_text = serde_json::to_string_pretty(&symbol_json).unwrap();
    let mut symbol = crate::library::parse_symbol(&symbol_text).unwrap();
    symbol.library = "bga-review".into();
    (symbol, footprint, symbol_text, footprint_text)
}

/// Save-time `Package::validate` and `Package::validate_definitions` preserve their exact existing
/// error strings alongside the new bounded review API.
#[test]
fn package_validate_preserves_existing_error_messages() {
    let docs = documents();
    let symbol = crate::library::parse_symbol(&docs["symbols/resistor.json"]).unwrap();
    let footprint = (*crate::board::definition::read_saved(docs["footprints/resistor-0603.json"].as_bytes()).unwrap()).clone();
    let base = PartDefinition::read(&docs["parts/resistor.json"]).unwrap().packages["0603"].clone();

    let mut dup = base.clone();
    dup.mapping.get_mut("1").unwrap().push("2".into());
    assert_eq!(dup.validate(), Err("Pad 2 is mapped more than once.".into()));

    let mut both = base.clone();
    both.unconnected_pads.push("1".into());
    assert_eq!(both.validate(), Err("Pad 1 cannot be both mapped and unconnected, or repeated.".into()));

    let mut wrong_fp = base.clone();
    wrong_fp.footprint.revision = 99;
    assert_eq!(wrong_fp.validate_definitions(&symbol, &footprint), Err("Package footprint identity/revision does not match.".into()));

    let mut missing_term = base.clone();
    missing_term.mapping.remove("2");
    assert_eq!(
        missing_term.validate_definitions(&symbol, &footprint),
        Err("Package must map every symbol terminal exactly once; missing terminal 2.".into())
    );

    let mut extra_fp = footprint.clone();
    let mut pad = extra_fp.pads[0].clone();
    pad.number = "3".into();
    extra_fp.pads.push(pad);
    assert_eq!(
        base.validate_definitions(&symbol, &extra_fp),
        Err("Package must account for every footprint pad, mapped or explicitly unconnected; missing pad 3.".into())
    );
}

/// Done test: a synthetic 32×32 (1,024-pad) BGA with 3 unmapped pads and 1 pad mapped to two
/// terminals produces exactly 4 naturally sorted findings and returns all 1,024 pads via the
/// shared read-only `library.review_package_map` command.
#[test]
fn package_map_review_bga_1024_done_test() {
    let omitted = ["A2", "A10", "AA1"];
    let (symbol, footprint, symbol_text, footprint_text) = synthetic_bga_1024_fixture(&omitted);
    assert_eq!(symbol.pins.len(), 1021);

    let mut mapping: BTreeMap<String, Vec<String>> = symbol.pins.iter().map(|pin| (pin.number.clone(), vec![pin.number.clone()])).collect();
    // Map pad A3 to two terminals (A1 and A3) while leaving A2, A10, AA1 unmapped.
    mapping.get_mut("A1").unwrap().push("A3".into());
    let package = Package {
        name: "BGA-1024".into(),
        footprint: Reference { library: "bga-review".into(), id: "bga-1024".into(), revision: 1 },
        mapping,
        unconnected_pads: Vec::new(),
        model: None,
    };

    let review = package.review_definitions(&symbol, &footprint);
    assert!(!review.is_clean());
    assert_eq!(review.total_findings, 4);
    assert_eq!(review.truncated_count, 0);
    assert_eq!(review.truncated_notice.as_deref(), None);
    assert_eq!(review.findings.len(), 4);
    assert_eq!(
        review.findings.iter().map(|f| (f.kind, f.pad.as_deref())).collect::<Vec<_>>(),
        vec![
            (PackageMapFindingKind::UnmappedPad, Some("A2")),
            (PackageMapFindingKind::PadMappedTwice, Some("A3")),
            (PackageMapFindingKind::UnmappedPad, Some("A10")),
            (PackageMapFindingKind::UnmappedPad, Some("AA1")),
        ]
    );
    assert_eq!(review.findings[1].terminals, vec!["A1", "A3"]);
    assert!(review.findings[1].message.contains("mapped to two terminals"), "{}", review.findings[1].message);

    // Run through the shared read-only engine command in both Edit and ReadOnly sessions.
    let part = PartDefinition {
        format: PART_FORMAT.into(),
        library: "bga-review".into(),
        id: "bga-1024-part".into(),
        revision: 1,
        name: "BGA 1024".into(),
        license: "MIT OR Apache-2.0".into(),
        source: crate::board::definition::Source {
            kind: "original".into(),
            reference: "Synthetic 32x32 BGA review fixture".into(),
            locator: "bga-1024".into(),
        },
        symbol: Some(Reference { library: "bga-review".into(), id: "bga-1024".into(), revision: 1 }),
        category: None,
        fixed_parameters: BTreeMap::new(),
        packages: BTreeMap::from([("bga".into(), package)]),
        terminal_ratings: BTreeMap::new(),
        capacitor_polarity: None,
        description: None,
        keywords: Vec::new(),
        links: Vec::new(),
    };
    let source_docs: Documents = [
        ("library.json", r#"{"format":"pcbcraft-library/1","id":"bga-review","name":"BGA review","license":"MIT OR Apache-2.0"}"#.to_owned()),
        ("symbols/bga-1024.json", symbol_text),
        ("footprints/bga-1024.json", footprint_text),
    ]
    .into_iter()
    .map(|(path, text)| (path.into(), text))
    .collect();
    let loaded_source = Arc::new(NativeSource::load(&source_docs).unwrap());
    assert!(loaded_source.problems().is_empty(), "{:?}", loaded_source.problems());

    let mut session = crate::Session::default();
    session.install_library_source("bga-review", Arc::clone(&loaded_source)).unwrap();
    assert!(session.available(crate::library::sources::REVIEW_PACKAGE_MAP));
    assert!(session.available(crate::library::sources::PREPARE_PART_PUBLICATION));
    assert!(crate::command(crate::library::sources::REVIEW_PACKAGE_MAP).is_some());
    assert!(crate::command(crate::library::sources::PREPARE_PART_PUBLICATION).is_some());
    let revision = session.revision();
    let params = json!({"record": part, "package": "bga"});
    let result = session.execute(crate::library::sources::REVIEW_PACKAGE_MAP, &params).unwrap();
    assert_eq!(session.revision(), revision);

    let mut reader = crate::Session::with_scope(crate::SessionScope::ReadOnly);
    reader.install_library_source("bga-review", loaded_source).unwrap();
    assert!(reader.available(crate::library::sources::REVIEW_PACKAGE_MAP));
    assert_eq!(reader.execute(crate::library::sources::REVIEW_PACKAGE_MAP, &params).unwrap(), result);

    let pkg = &result["packages"][0];
    assert_eq!(pkg["pad_count"], 1024);
    assert_eq!(pkg["terminal_count"], 1021);
    let pads = pkg["pads"].as_array().unwrap();
    assert_eq!(pads.len(), 1024);
    let pad_names: Vec<&str> = pads.iter().map(|entry| entry["pad"].as_str().unwrap()).collect();
    let pos = |label: &str| pad_names.iter().position(|p| *p == label).unwrap();
    assert!(pos("A2") < pos("A10"));
    assert!(pos("Y32") < pos("AA1"));
    assert_eq!(pads[pos("A2")]["status"], "unmapped");
    assert_eq!(pads[pos("A3")]["status"], "duplicate");
    assert_eq!(pads[pos("A3")]["terminals"], json!(["A1", "A3"]));
    assert_eq!(pads[pos("A1")]["status"], "mapped");
    assert_eq!(pkg["review"]["total_findings"], 4);
    assert_eq!(pkg["review"]["truncated_count"], 0);
    assert_eq!(pkg["review"]["findings"].as_array().unwrap().len(), 4);
    assert!(pkg["review"].get("truncated_notice").is_none());
    let decoded_review: PackageMapReview = serde_json::from_value(pkg["review"].clone()).unwrap();
    assert_eq!(decoded_review, review);

    // One package at the footprint and symbol limits fits the inventory budget alone, with or
    // without `package`; two such packages are refused as an aggregate before any inventory is
    // built, the refusal names the `package` selector, and each package still reviews alone.
    let mut both = part.clone();
    both.packages.insert("bga-alt".into(), both.packages["bga"].clone());
    let alone = session.execute(crate::library::sources::REVIEW_PACKAGE_MAP, &json!({"record": &part})).unwrap();
    assert_eq!(alone, result);
    let aggregate = session.execute(crate::library::sources::REVIEW_PACKAGE_MAP, &json!({"record": &both}));
    assert!(
        matches!(&aggregate, Err(crate::CommandError::InvalidParams(message))
            if message == &format!("Reviewing all 2 packages needs 6134 inventory entries (footprint pads, symbol terminals and assigned pads); the limit is {MAX_MAP_REVIEW_INVENTORY_ENTRIES}. Name one `package` to review it alone.")),
        "{aggregate:?}"
    );
    for package in ["bga", "bga-alt"] {
        let named = session.execute(crate::library::sources::REVIEW_PACKAGE_MAP, &json!({"record": &both, "package": package})).unwrap();
        assert_eq!(named["packages"][0]["pad_count"], 1024);
        assert_eq!(named["packages"][0]["review"], result["packages"][0]["review"]);
    }

    // A draft key that `package` cannot name (not a portable ID) turns the refusal into a rename
    // request rather than a retry the selector would refuse; portable keys still review alone.
    let mut upper = part.clone();
    upper.packages.insert("BGA".into(), upper.packages["bga"].clone());
    let aggregate = session.execute(crate::library::sources::REVIEW_PACKAGE_MAP, &json!({"record": &upper}));
    assert!(
        matches!(&aggregate, Err(crate::CommandError::InvalidParams(message))
            if message == &format!("Reviewing all 2 packages needs 6134 inventory entries (footprint pads, symbol terminals and assigned pads); the limit is {MAX_MAP_REVIEW_INVENTORY_ENTRIES}. 1 package key(s) are not portable package IDs (1 to 64 lowercase letters, digits and inner hyphens) and cannot be named with `package`; rename them as save requires, then name one `package` to review it alone.")),
        "{aggregate:?}"
    );
    assert!(session.execute(crate::library::sources::REVIEW_PACKAGE_MAP, &json!({"record": &upper, "package": "BGA"})).is_err());
    let named = session.execute(crate::library::sources::REVIEW_PACKAGE_MAP, &json!({"record": &upper, "package": "bga"})).unwrap();
    assert_eq!(named["packages"][0]["review"], result["packages"][0]["review"]);
    assert_eq!(session.revision(), revision);
}

/// A draft over the part package limit, a named draft package whose assigned pads overrun the
/// inventory budget, and a draft with a terminal or pad ID over the review ID limit are refused
/// before any review or inventory is built.
#[test]
fn review_package_map_refuses_oversized_drafts() {
    use crate::{CommandError, library::sources::REVIEW_PACKAGE_MAP};

    let docs = documents();
    let part = PartDefinition::read(&docs["parts/resistor.json"]).unwrap();
    let mut session = crate::Session::default();
    session.execute("library.load_source", &json!({"source":"parts-demo","documents": docs})).unwrap();
    let revision = session.revision();

    let mut at_limit = part.clone();
    let template = at_limit.packages["0603"].clone();
    for index in at_limit.packages.len()..crate::library::check::MAX_PACKAGES {
        at_limit.packages.insert(format!("copy-{index}"), template.clone());
    }
    assert_eq!(at_limit.packages.len(), 64);
    let accepted = session.execute(REVIEW_PACKAGE_MAP, &json!({"record": &at_limit})).unwrap();
    assert_eq!(accepted["packages"].as_array().unwrap().len(), 64);

    let mut oversized = at_limit.clone();
    oversized.packages.insert("copy-64".into(), template.clone());
    for selector in [json!({"record": &oversized}), json!({"record": &oversized, "package": "0603"})] {
        let refused = session.execute(REVIEW_PACKAGE_MAP, &selector);
        assert!(
            matches!(&refused, Err(CommandError::InvalidParams(message)) if message == "A part supports at most 64 packages, not 65; review a smaller draft."),
            "{refused:?}"
        );
    }

    // A mapping row with an empty pad list costs one entry, so rows that list no pad cannot
    // carry unknown-terminal findings past the budget: three packages of 1,024 rows (1,022 of
    // them empty) cost 3 × (2 pads + 2 terminals + 1,024 rows) = 3,084 entries.
    let mut empty_rows = part.clone();
    let package = empty_rows.packages.get_mut("0603").unwrap();
    for index in package.mapping.len()..crate::library::MAX_TERMINALS {
        package.mapping.insert(format!("e{index}"), Vec::new());
    }
    let template = package.clone();
    empty_rows.packages.insert("copy-1".into(), template.clone());
    empty_rows.packages.insert("copy-2".into(), template);
    let refused = session.execute(REVIEW_PACKAGE_MAP, &json!({"record": &empty_rows}));
    assert!(
        matches!(&refused, Err(CommandError::InvalidParams(message))
            if message == &format!("Reviewing all 3 packages needs 3084 inventory entries (footprint pads, symbol terminals and assigned pads); the limit is {MAX_MAP_REVIEW_INVENTORY_ENTRIES}. Name one `package` to review it alone.")),
        "{refused:?}"
    );
    let alone = session.execute(REVIEW_PACKAGE_MAP, &json!({"record": &empty_rows, "package": "copy-1"})).unwrap();
    assert_eq!(alone["packages"][0]["review"]["total_findings"], 2 * 1022);

    let mut flooded = part.clone();
    let package = flooded.packages.get_mut("0603").unwrap();
    package.mapping.insert("1".into(), vec!["1".into(); MAX_MAP_REVIEW_INVENTORY_ENTRIES]);
    let refused = session.execute(REVIEW_PACKAGE_MAP, &json!({"record": &flooded, "package": "0603"}));
    assert!(
        matches!(&refused, Err(CommandError::InvalidParams(message))
            if message.starts_with("Package 0603 needs ") && message.ends_with(&format!("the limit is {MAX_MAP_REVIEW_INVENTORY_ENTRIES}."))),
        "{refused:?}"
    );

    // A terminal or pad ID at the review ID limit is reviewed and reported as a finding; one byte
    // more, as a mapping key, a mapped pad or an unconnected pad, refuses the draft before its IDs
    // are copied into any pad row or finding, with or without `package`.
    let at_id_limit = "T".repeat(MAX_MAP_REVIEW_ID_BYTES);
    let mut long_ok = part.clone();
    long_ok.packages.get_mut("0603").unwrap().mapping.insert(at_id_limit.clone(), vec!["1".into()]);
    let reviewed = session.execute(REVIEW_PACKAGE_MAP, &json!({"record": &long_ok, "package": "0603"})).unwrap();
    let findings = reviewed["packages"][0]["review"]["findings"].as_array().unwrap();
    assert!(findings.iter().any(|finding| finding["kind"] == "invalid_package" && finding["terminal"] == at_id_limit.as_str()), "{findings:?}");
    let over = "T".repeat(MAX_MAP_REVIEW_ID_BYTES + 1);
    let expected = format!(
        "Package 0603 has a terminal or pad ID of {} bytes; review IDs of at most {MAX_MAP_REVIEW_ID_BYTES} bytes (pin numbers are 1 to 8 characters).",
        MAX_MAP_REVIEW_ID_BYTES + 1
    );
    let edits: [fn(&mut Package, String); 3] = [
        |package, id| {
            package.mapping.insert(id, vec!["1".into()]);
        },
        |package, id| package.mapping.get_mut("1").unwrap().push(id),
        |package, id| package.unconnected_pads.push(id),
    ];
    for edit in edits {
        let mut long = part.clone();
        edit(long.packages.get_mut("0603").unwrap(), over.clone());
        for selector in [json!({"record": &long}), json!({"record": &long, "package": "0603"})] {
            let refused = session.execute(REVIEW_PACKAGE_MAP, &selector);
            assert!(matches!(&refused, Err(CommandError::InvalidParams(message)) if message == &expected), "{refused:?}");
        }
    }
    assert_eq!(session.revision(), revision);
}

/// Package-map review collects every finding category, caps at `MAX_MAP_REVIEW_FINDINGS` with an
/// `"and N more"` notice, and rejects unknown fields during strict JSON decoding.
#[test]
fn package_map_review_collects_all_finding_kinds_and_caps_at_limit() {
    let docs = documents();
    let symbol = crate::library::parse_symbol(&docs["symbols/resistor.json"]).unwrap();
    let footprint = (*crate::board::definition::read_saved(docs["footprints/resistor-0603.json"].as_bytes()).unwrap()).clone();
    let package = Package {
        name: "Mixed errors".into(),
        footprint: Reference { library: "parts-demo".into(), id: "resistor-0603".into(), revision: 99 },
        mapping: BTreeMap::from([("1".into(), vec!["1".into(), "GHOST".into()]), ("EXTRA".into(), vec!["1".into()])]),
        unconnected_pads: vec!["1".into()],
        model: None,
    };
    let review = package.review_definitions(&symbol, &footprint);
    let kinds: Vec<PackageMapFindingKind> = review.findings.iter().map(|f| f.kind).collect();
    assert!(kinds.contains(&PackageMapFindingKind::FootprintMismatch));
    assert!(kinds.contains(&PackageMapFindingKind::PadMappedTwice));
    assert!(kinds.contains(&PackageMapFindingKind::TerminalWithoutPad));
    assert!(kinds.contains(&PackageMapFindingKind::UnmappedPad));
    assert!(kinds.contains(&PackageMapFindingKind::UnknownPad));
    assert!(kinds.contains(&PackageMapFindingKind::UnknownTerminal));

    // Verify truncation cap on a 300-pad unmapped footprint.
    let mut many_fp = footprint.clone();
    many_fp.pads.clear();
    for i in 1..=300 {
        let mut pad = footprint.pads[0].clone();
        pad.number = format!("P{i}");
        many_fp.pads.push(pad);
    }
    let empty_pkg = Package {
        name: "Empty".into(),
        footprint: Reference { library: many_fp.library.clone(), id: many_fp.id.clone(), revision: many_fp.revision },
        mapping: BTreeMap::new(),
        unconnected_pads: Vec::new(),
        model: None,
    };
    let capped = empty_pkg.review_definitions(&symbol, &many_fp);
    assert_eq!(capped.findings.len(), MAX_MAP_REVIEW_FINDINGS);
    assert_eq!(capped.total_findings, 302); // 300 unmapped pads + 2 unmapped symbol terminals
    assert_eq!(capped.truncated_count, 302 - MAX_MAP_REVIEW_FINDINGS);
    assert_eq!(capped.truncated_notice.as_deref(), Some("and 102 more"));

    // Command output for a capped review round-trips through strict PackageMapReview decoding.
    let mut cap_docs = docs.clone();
    cap_docs.insert("footprints/resistor-0603.json".into(), serde_json::to_string_pretty(&many_fp).unwrap());
    let mut cap_part = PartDefinition::read(&docs["parts/resistor.json"]).unwrap();
    cap_part.packages.insert("0603".into(), empty_pkg);
    let mut cap_session = crate::Session::default();
    cap_session.execute("library.load_source", &json!({"source":"parts-demo","documents": cap_docs})).unwrap();
    let cap_result = cap_session.execute(crate::library::sources::REVIEW_PACKAGE_MAP, &json!({"record": cap_part, "package": "0603"})).unwrap();
    let cap_decoded: PackageMapReview = serde_json::from_value(cap_result["packages"][0]["review"].clone()).unwrap();
    assert_eq!(cap_decoded, capped);
    assert_eq!(cap_decoded.truncated_notice.as_deref(), Some("and 102 more"));

    // Negative raw-JSON tests: unknown fields are rejected by strict serde decoding.
    let decoded_finding = serde_json::from_str::<PackageMapFinding>(r#"{"kind":"unmapped_pad","pad":"A1","message":"m","extra":true}"#);
    let decoded_review =
        serde_json::from_str::<PackageMapReview>(r#"{"findings":[],"total_findings":0,"truncated_count":0,"max_findings":200,"extra":1}"#);
    assert!(matches!(&decoded_finding, Err(error) if error.is_data() && error.to_string().contains("unknown field `extra`")), "{decoded_finding:?}");
    assert!(matches!(&decoded_review, Err(error) if error.is_data() && error.to_string().contains("unknown field `extra`")), "{decoded_review:?}");
}

/// `library.review_package_map` rejects missing or ambiguous inputs, unknown packages or
/// parameters, and orderable records; it reports repeated pads in accepted generic records.
#[test]
fn review_package_map_command_refuses_malformed_requests() {
    use crate::{CommandError, library::sources::REVIEW_PACKAGE_MAP};

    let docs = documents();
    let mut part = PartDefinition::read(&docs["parts/resistor.json"]).unwrap();
    let mut session = crate::Session::default();
    session.execute("library.load_source", &json!({"source":"parts-demo","documents": docs})).unwrap();
    let rev_before = session.revision();
    let root_before = session.history_root_revision();
    let inspect_before = session.inspect();

    let missing_input = session.execute(REVIEW_PACKAGE_MAP, &json!({}));
    assert!(matches!(&missing_input, Err(CommandError::InvalidParams(message)) if message.contains("Provide either")), "{missing_input:?}");
    let ambiguous_input =
        session.execute(REVIEW_PACKAGE_MAP, &json!({"record": &part, "library":"parts-demo","definition":"resistor","definition_revision":1}));
    assert!(matches!(&ambiguous_input, Err(CommandError::InvalidParams(message)) if message.contains("Provide either")), "{ambiguous_input:?}");
    let partial_ref_library = session.execute(REVIEW_PACKAGE_MAP, &json!({"library":"parts-demo"}));
    assert!(
        matches!(&partial_ref_library, Err(CommandError::InvalidParams(message)) if message.contains("Missing `definition`")),
        "{partial_ref_library:?}"
    );
    let partial_ref_rev = session.execute(REVIEW_PACKAGE_MAP, &json!({"library":"parts-demo","definition":"resistor"}));
    assert!(matches!(&partial_ref_rev, Err(CommandError::InvalidParams(message)) if message.contains("definition_revision")), "{partial_ref_rev:?}");
    let zero_rev = session.execute(REVIEW_PACKAGE_MAP, &json!({"library":"parts-demo","definition":"resistor","definition_revision":0}));
    assert!(matches!(&zero_rev, Err(CommandError::InvalidParams(_))), "{zero_rev:?}");
    let missing_package =
        session.execute(REVIEW_PACKAGE_MAP, &json!({"library":"parts-demo","definition":"resistor","definition_revision":1,"package":"missing"}));
    assert!(matches!(&missing_package, Err(CommandError::NotFound(message)) if message == "Unknown package missing."), "{missing_package:?}");
    let unknown_parameter =
        session.execute(REVIEW_PACKAGE_MAP, &json!({"library":"parts-demo","definition":"resistor","definition_revision":1,"unknown":true}));
    assert!(
        matches!(&unknown_parameter, Err(CommandError::InvalidParams(message)) if message.contains("has no parameter `unknown`")),
        "{unknown_parameter:?}"
    );
    let orderable = ManufacturerPart::read(include_str!("../../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")).unwrap();
    let orderable_record = session.execute(REVIEW_PACKAGE_MAP, &json!({"record": orderable}));
    assert!(
        matches!(&orderable_record, Err(CommandError::InvalidParams(message)) if message == "Expected a generic part record, not an orderable manufacturer part."),
        "{orderable_record:?}"
    );
    assert_eq!((session.revision(), session.history_root_revision()), (rev_before, root_before));
    assert_eq!(session.inspect(), inspect_before);

    // Symbol-less part: clean with empty mapping/unconnected_pads, reports finding when mapping is present.
    let mut symbolless = part.clone();
    symbolless.symbol = None;
    symbolless.packages.get_mut("0603").unwrap().mapping.clear();
    symbolless.packages.get_mut("0603").unwrap().unconnected_pads.clear();
    let clean_symbolless = session.execute(REVIEW_PACKAGE_MAP, &json!({"record": &symbolless, "package": "0603"})).unwrap();
    assert_eq!(clean_symbolless["packages"][0]["review"]["total_findings"], 0);
    assert_eq!(clean_symbolless["packages"][0]["terminal_count"], 0);
    symbolless.packages.get_mut("0603").unwrap().mapping.insert("1".into(), vec!["1".into()]);
    let dirty_symbolless = session.execute(REVIEW_PACKAGE_MAP, &json!({"record": &symbolless, "package": "0603"})).unwrap();
    assert_eq!(dirty_symbolless["packages"][0]["review"]["total_findings"], 1);
    assert_eq!(dirty_symbolless["packages"][0]["review"]["findings"][0]["kind"], "invalid_package");

    // Repeated pad on the same terminal and repeated pad in unconnected_pads both report status "duplicate".
    let pkg = part.packages.get_mut("0603").unwrap();
    pkg.mapping.insert("1".into(), vec!["1".into(), "1".into()]);
    pkg.mapping.remove("2");
    pkg.unconnected_pads = vec!["2".into(), "2".into()];
    let reviewed = session.execute(REVIEW_PACKAGE_MAP, &json!({"record": part, "package": "0603"})).unwrap();
    let pads = reviewed["packages"][0]["pads"].as_array().unwrap();
    assert_eq!(pads[0]["pad"], "1");
    assert_eq!(pads[0]["status"], "duplicate");
    assert_eq!(pads[1]["pad"], "2");
    assert_eq!(pads[1]["status"], "duplicate");
}

/// A pad repeated inside one terminal is reported as a repeat even when another terminal also
/// claims it; a pad claimed once by each of two terminals gives only the cross-terminal finding.
#[test]
fn package_map_review_reports_in_terminal_repeats_beside_cross_terminal_claims() {
    let docs = documents();
    let symbol = crate::library::parse_symbol(&docs["symbols/resistor.json"]).unwrap();
    let footprint = (*crate::board::definition::read_saved(docs["footprints/resistor-0603.json"].as_bytes()).unwrap()).clone();
    let base = PartDefinition::read(&docs["parts/resistor.json"]).unwrap().packages["0603"].clone();
    let twice = |review: &PackageMapReview| -> Vec<(Option<String>, Vec<String>, String)> {
        review
            .findings
            .iter()
            .filter(|f| f.kind == PackageMapFindingKind::PadMappedTwice)
            .map(|f| (f.terminal.clone(), f.terminals.clone(), f.message.clone()))
            .collect()
    };

    // Terminal 1 lists pad 1 twice and terminal 2 also claims it: both findings.
    let mut both = base.clone();
    both.mapping.insert("1".into(), vec!["1".into(), "1".into()]);
    both.mapping.insert("2".into(), vec!["1".into(), "2".into()]);
    let mut found = twice(&both.review_definitions(&symbol, &footprint));
    found.sort();
    assert_eq!(
        found,
        vec![
            (None, vec!["1".into(), "2".into()], "Pad 1 is mapped to two terminals (1, 2).".into()),
            (Some("1".into()), vec!["1".into()], "Pad 1 is mapped more than once on terminal 1.".into()),
        ]
    );

    // Pad 1 claimed once by each terminal: only the cross-terminal finding.
    let mut once_each = base.clone();
    once_each.mapping.insert("2".into(), vec!["1".into(), "2".into()]);
    assert_eq!(
        twice(&once_each.review_definitions(&symbol, &footprint)),
        vec![(None, vec!["1".into(), "2".into()], "Pad 1 is mapped to two terminals (1, 2).".into())]
    );

    // Mapped pad 1 listed twice in `unconnected_pads`: the conflict and the repeat.
    let mut repeated = base.clone();
    repeated.unconnected_pads = vec!["1".into(), "1".into()];
    for review in [repeated.review(), repeated.review_definitions(&symbol, &footprint)] {
        assert_eq!(
            twice(&review),
            vec![
                (None, vec!["1".into()], "Pad 1 cannot be both mapped and unconnected.".into()),
                (None, Vec::new(), "Pad 1 is listed more than once in unconnected_pads.".into()),
            ]
        );
    }

    // Mapped pad 1 listed once in `unconnected_pads`: only the conflict.
    let mut listed_once = base.clone();
    listed_once.unconnected_pads = vec!["1".into()];
    assert_eq!(
        twice(&listed_once.review_definitions(&symbol, &footprint)),
        vec![(None, vec!["1".into()], "Pad 1 cannot be both mapped and unconnected.".into())]
    );
}

/// A selected symbol without terminals and an empty map gives the package-level publication
/// failure; a symbol with terminals keeps its per-terminal findings, and a symbol-less package
/// with an empty map stays clean.
#[test]
fn package_map_review_reports_empty_map_for_terminal_less_symbol() {
    let docs = documents();
    let symbol = crate::library::parse_symbol(&docs["symbols/resistor.json"]).unwrap();
    let footprint = (*crate::board::definition::read_saved(docs["footprints/resistor-0603.json"].as_bytes()).unwrap()).clone();
    let mut package = PartDefinition::read(&docs["parts/resistor.json"]).unwrap().packages["0603"].clone();
    package.mapping.clear();
    package.unconnected_pads = footprint.pads.iter().map(|pad| pad.number.clone()).collect();

    let mut terminal_less = crate::library::parse_symbol(&docs["symbols/resistor.json"]).unwrap();
    terminal_less.pins.clear();
    let review = package.review_definitions(&terminal_less, &footprint);
    assert_eq!(review.total_findings, 1, "{review:?}");
    assert_eq!(review.findings[0].kind, PackageMapFindingKind::InvalidPackage);
    assert_eq!(review.findings[0].message, "A package with a symbol requires a terminal mapping.");

    let with_terminals = package.review_definitions(&symbol, &footprint);
    assert!(with_terminals.findings.iter().all(|f| f.kind == PackageMapFindingKind::TerminalWithoutPad), "{with_terminals:?}");
    assert_eq!(with_terminals.total_findings, symbol.pins.len());

    package.unconnected_pads.clear();
    assert!(package.review_without_symbol().is_clean());
}

/// `library.review_package_map` publishes its two input forms as a top-level `oneOf`, live and in
/// the committed contract: `record` alone, or `library` + `definition` + `definition_revision`
/// alone, with `package` optional in both.
#[test]
fn review_package_map_schema_publishes_two_input_forms() {
    /// Keys-only evaluation of `required`, `not`, `anyOf` and `oneOf` (the keywords the forms use).
    fn matches(schema: &serde_json::Value, keys: &[&str]) -> bool {
        let required = schema["required"].as_array().is_none_or(|names| names.iter().all(|name| keys.contains(&name.as_str().unwrap())));
        let not = schema.get("not").is_none_or(|neg| !matches(neg, keys));
        let any = schema["anyOf"].as_array().is_none_or(|subs| subs.iter().any(|sub| matches(sub, keys)));
        let one = schema["oneOf"].as_array().is_none_or(|subs| subs.iter().filter(|sub| matches(sub, keys)).count() == 1);
        required && not && any && one
    }
    /// The parameter names `keys` plus the optional `package`.
    fn with<'a>(keys: &[&'a str], package: Option<&'a str>) -> Vec<&'a str> {
        keys.iter().copied().chain(package).collect()
    }
    let live = crate::command(crate::library::sources::REVIEW_PACKAGE_MAP).unwrap().to_json()["params"].clone();
    let snapshot: serde_json::Value = serde_json::from_str(include_str!("../../../../../docs/schemas/command-contracts.json")).unwrap();
    let committed = snapshot["commands"][crate::library::sources::REVIEW_PACKAGE_MAP]["params"].clone();
    let reference = ["library", "definition", "definition_revision"];
    for schema in [&live, &committed] {
        assert_eq!(schema["oneOf"].as_array().map(Vec::len), Some(2), "{schema}");
        for package in [None, Some("package")] {
            assert!(matches(schema, &with(&["record"], package)));
            assert!(matches(schema, &with(&reference, package)));
            assert!(!matches(schema, &with(&[], package)));
            assert!(!matches(schema, &with(&["library"], package)));
            assert!(!matches(schema, &with(&["library", "definition"], package)));
            assert!(!matches(schema, &with(&["record", "library"], package)));
            assert!(!matches(schema, &with(&["record", "definition_revision"], package)));
            assert!(!matches(schema, &with(&["record", "library", "definition", "definition_revision"], package)));
        }
    }
}

/// A fixed quantity written `"1.0"` is refused with the parameter, the rule and the canonical
/// spelling, and that reason reaches the load problems, `library.check` and
/// `library.resolve_part` instead of a bare "Unavailable" (#877). `"1"` and `"2.5"` resolve.
#[test]
fn noncanonical_fixed_quantity_reports_why_the_part_is_unavailable() {
    use crate::CommandError;
    use std::sync::atomic::AtomicBool;
    let with_resistance = |value: &str| {
        let mut docs = documents();
        let mut part: serde_json::Value = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
        part["fixed_parameters"] = json!({"pcbcraft:resistance": {"type":"quantity","value":value,"unit":"Ohm"}});
        docs.insert("parts/resistor.json".into(), part.to_string());
        docs
    };
    let reference = json!({"library":"parts-demo","definition":"resistor","definition_revision":1});
    for accepted in ["1", "2.5"] {
        let mut session = crate::Session::default();
        session.execute("library.load_source", &json!({"source":"parts-demo","documents":with_resistance(accepted)})).unwrap();
        session.execute("library.resolve_part", &reference).unwrap();
    }

    let docs = with_resistance("1.0");
    let reason = "Fixed parameter pcbcraft:resistance (unit \"Ohm\"): Quantity value \"1.0\" is not a canonical decimal; write \"1\"";
    let source = NativeSource::load(&docs).unwrap();
    assert!(
        source.problems().iter().any(|problem| problem.starts_with("parts/resistor.json: ") && problem.contains(reason)),
        "{:?}",
        source.problems()
    );

    let mut session = crate::Session::default();
    let loaded = session.execute("library.load_source", &json!({"source":"parts-demo","documents":docs.clone()})).unwrap();
    let listed = loaded.as_array().unwrap().iter().find(|s| s["library"] == "parts-demo").unwrap();
    assert!(listed["problems"].as_array().unwrap().iter().any(|problem| problem.as_str().unwrap().contains(reason)), "{listed}");

    let Err(CommandError::InvalidParams(resolve)) = session.execute("library.resolve_part", &reference) else { panic!("1.0 must not resolve") };
    assert!(resolve.starts_with("Unavailable Part parts-demo/resistor r1: parts/resistor.json: ") && resolve.contains(reason), "{resolve}");

    let checked = session.library_check_job().run(&json!({"documents":docs}), Arc::new(AtomicBool::new(false)));
    let Err(CommandError::InvalidParams(check)) = checked else { panic!("library.check must refuse 1.0: {checked:?}") };
    assert!(check.starts_with("parts/resistor.json: ") && check.contains(reason), "{check}");

    let Err(CommandError::InvalidParams(missing)) =
        session.execute("library.resolve_part", &json!({"library":"parts-demo","definition":"resistor","definition_revision":2}))
    else {
        panic!("an absent revision must not resolve")
    };
    assert_eq!(missing, "Unavailable Part parts-demo/resistor r2.");
}

/// A refused `.pcrelease.json` part keeps its file diagnostic in `library.resolve_part` and
/// `library.check`, both when the enclosed native part is refused (such as a non-canonical
/// quantity `"1.0"`) and when the release wrapper itself is refused with readable native text.
#[test]
fn noted_part_refusal_reports_same_reason_through_resolve_part() {
    use crate::CommandError;
    use crate::library::revision_change::{Change, Reason};
    use std::sync::atomic::AtomicBool;

    let mut docs = documents();
    let mut part: serde_json::Value = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
    part["fixed_parameters"] = json!({"pcbcraft:resistance": {"type":"quantity","value":"1.0","unit":"Ohm"}});
    let native_bad = part.to_string();
    let change = Change { reason: Reason::Specification, note: "Update fixed resistance".into() };
    docs.remove("parts/resistor.json");
    docs.insert("parts/resistor.pcrelease.json".into(), change.encode_record(&native_bad).unwrap());

    let reference = json!({"library":"parts-demo","definition":"resistor","definition_revision":1});
    let reason = "Fixed parameter pcbcraft:resistance (unit \"Ohm\"): Quantity value \"1.0\" is not a canonical decimal; write \"1\"";

    let mut session = crate::Session::default();
    session.execute("library.load_source", &json!({"source":"parts-demo","documents":docs.clone()})).unwrap();
    let Err(CommandError::InvalidParams(resolve)) = session.execute("library.resolve_part", &reference) else {
        panic!("noted 1.0 part must not resolve")
    };
    assert!(resolve.starts_with("Unavailable Part parts-demo/resistor r1: parts/resistor.pcrelease.json: ") && resolve.contains(reason), "{resolve}");

    let checked = session.library_check_job().run(&json!({"documents":docs}), Arc::new(AtomicBool::new(false)));
    let Err(CommandError::InvalidParams(check)) = checked else { panic!("library.check must refuse noted 1.0: {checked:?}") };
    assert!(check.starts_with("parts/resistor.pcrelease.json: ") && check.contains(reason), "{check}");

    // An invalid change still has an address, but a foreign library must not claim this one.
    let mut docs = documents();
    let native = docs.remove("parts/resistor.json").unwrap();
    let mut foreign: serde_json::Value = serde_json::from_str(&native).unwrap();
    foreign["library"] = json!("other-library");
    for (text, reason, note, diagnostic) in [
        (native.clone(), "typo", "Bad reason", Some("release change reason")),
        (native, "other", "two\nlines", Some("change note")),
        (foreign.to_string(), "other", "two\nlines", None),
    ] {
        let wrapper = json!({"format":"pcbcraft-library-release/1", "change":{"reason":reason,"note":note}, "native":text});
        docs.insert("parts/resistor.pcrelease.json".into(), wrapper.to_string());
        let mut session = crate::Session::default();
        session.execute("library.load_source", &json!({"source":"parts-demo","documents":docs})).unwrap();
        let Err(CommandError::InvalidParams(resolve)) = session.execute("library.resolve_part", &reference) else {
            panic!("part with invalid release wrapper must not resolve")
        };
        if let Some(diagnostic) = diagnostic {
            assert!(
                resolve.starts_with("Unavailable Part parts-demo/resistor r1: parts/resistor.pcrelease.json: ") && resolve.contains(diagnostic),
                "{resolve}"
            );
        } else {
            assert_eq!(resolve, "Unavailable Part parts-demo/resistor r1.");
        }
    }
}

/// A broken note must not mask a readable address, but duplicate `native` fields or duplicate
/// enclosed `library`, `id`, or `revision` keys do not identify one part. Keep the file error
/// in every case and attribute only unambiguous identities.
#[test]
fn noted_part_diagnostics_skip_invalid_unicode_without_guessing_between_documents() {
    use crate::CommandError;

    let mut docs = documents();
    let raw_native = docs.remove("parts/resistor.json").unwrap();
    let native = serde_json::to_string(&raw_native).unwrap();
    let dup_id = serde_json::to_string(&raw_native.replacen(r#""id": "resistor""#, r#""id": "other", "id": "resistor""#, 1)).unwrap();
    let dup_library =
        serde_json::to_string(&raw_native.replacen(r#""library": "parts-demo""#, r#""library": "other", "library": "parts-demo""#, 1)).unwrap();
    let dup_revision = serde_json::to_string(&raw_native.replacen(r#""revision": 1"#, r#""revision": 2, "revision": 1"#, 1)).unwrap();
    let null_library = serde_json::to_string(&raw_native.replacen(r#""library": "parts-demo""#, r#""library": null"#, 1)).unwrap();
    assert_ne!(dup_id, native);
    assert_ne!(dup_library, native);
    assert_ne!(dup_revision, native);
    assert_ne!(null_library, native);

    let path = "parts/resistor.pcrelease.json";
    let reference = json!({"library":"parts-demo","definition":"resistor","definition_revision":1});
    let cases = [
        (r"\uD800", "", &native, true),
        ("Two documents", r#""native":"{}","#, &native, false),
        (r"\uD800", "", &dup_id, false),
        (r"\uD800", "", &dup_library, false),
        (r"\uD800", "", &dup_revision, false),
        (r"\uD800", "", &null_library, false),
    ];
    for (note, extra, enclosed, attributed) in cases {
        let wrapper =
            format!(r#"{{"format":"pcbcraft-library-release/1","change":{{"reason":"other","note":"{note}"}},{extra}"native":{enclosed}}}"#);
        docs.insert(path.into(), wrapper);
        let mut session = crate::Session::default();
        let loaded = session.execute("library.load_source", &json!({"source":"parts-demo","documents":docs})).unwrap();
        let source = loaded.as_array().unwrap().iter().find(|s| s["library"] == "parts-demo").unwrap();
        let error = source["problems"][0].as_str().unwrap();
        assert!(error.starts_with(path), "{error}");
        let Err(CommandError::InvalidParams(resolve)) = session.execute("library.resolve_part", &reference) else {
            panic!("malformed release must not resolve")
        };
        if attributed {
            assert_eq!(resolve, format!("Unavailable Part parts-demo/resistor r1: {error}"));
        } else {
            assert_eq!(resolve, "Unavailable Part parts-demo/resistor r1.");
        }
    }
}

/// A model binding on the `0603` package, aligned with a quarter turn and a seating offset.
fn bound_model() -> ModelBinding {
    serde_json::from_value(json!({"kind":"library","definition":{"library":"parts-demo","id":"resistor-0603-body","revision":1},
        "alignment":{"offset":{"x_nm":0,"y_nm":0,"z_nm":-50000},"rotation_mdeg":{"x":0,"y":0,"z":90000}}}))
    .unwrap()
}

/// Format 7 carries bindings beside metadata and ratings; writers return to format 6 once the
/// last binding is removed, and older formats refuse a binding instead of dropping it.
#[test]
fn model_bindings_round_trip_as_format_seven() {
    let mut part = read_json(&metadata_json()).unwrap();
    part.set_supply_range("1", "4.5 V", "36 V").unwrap();
    part.packages.get_mut("0603").unwrap().model = Some(bound_model());
    part.use_authored_format();
    assert_eq!(part.format, BOUND_PART_FORMAT);
    let text = part.encode().unwrap();
    let reread = PartDefinition::read(&text).unwrap();
    assert_eq!(reread, part);
    assert_eq!(reread.encode().unwrap(), text);
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["packages"]["0603"]["model"]["alignment"]["rotation_mdeg"]["z"], 90000);
    assert_eq!(value["description"], "Precision thin-film resistor");

    // Every older format refuses the binding, so a format-6 reader never silently loses it.
    for format in [LEGACY_PART_FORMAT, PART_FORMAT, RATED_PART_FORMAT, METADATA_PART_FORMAT, CURRENT_PART_FORMAT] {
        let mut older = value.clone();
        older["format"] = json!(format);
        assert!(read_json(&older).unwrap_err().contains("require pcbcraft-part/7"), "{format}");
    }

    // Removing the binding, then the range, keeps the metadata and writes format 6 each time.
    part.packages.get_mut("0603").unwrap().model = None;
    part.use_authored_format();
    assert_eq!(part.format, CURRENT_PART_FORMAT);
    part.set_supply_range("1", "", "").unwrap();
    assert_eq!((part.format.as_str(), part.description.is_some()), (CURRENT_PART_FORMAT, true));
    assert!(!part.encode().unwrap().contains("\"model\""));

    // A format-7 record without a binding stays readable, and a format-6 revision stays format 6.
    let mut unbound = value.clone();
    unbound["packages"]["0603"].as_object_mut().unwrap().remove("model");
    assert_eq!(read_json(&unbound).unwrap().format, BOUND_PART_FORMAT);
    let six = PartDefinition::read(&part.encode().unwrap()).unwrap();
    assert_eq!(six.format, CURRENT_PART_FORMAT);

    // Explicit nulls and non-canonical alignments are refused rather than repaired.
    for model in [json!(null), json!({"kind":"library","definition":{"library":"parts-demo","id":"body","revision":1},"alignment":{}})] {
        let mut refused = value.clone();
        refused["packages"]["0603"]["model"] = model.clone();
        assert!(read_json(&refused).is_err(), "{model}");
    }
}

/// A footprint-only part with no symbol and a deliberate `no_body` binding round-trips as format 7.
#[test]
fn footprint_only_part_with_no_body_round_trips() {
    let mut value: serde_json::Value = serde_json::from_str(legacy_bytes()).unwrap();
    value["format"] = json!(BOUND_PART_FORMAT);
    let object = value.as_object_mut().unwrap();
    object.remove("symbol");
    object.remove("category");
    value["packages"]["0603"]["mapping"] = json!({});
    value["packages"]["0603"]["model"] = json!({"kind":"no_body"});
    let part = read_json(&value).unwrap();
    assert_eq!(part.packages["0603"].model, Some(ModelBinding::NoBody {}));
    assert_eq!((part.authored_format(), part.symbol.is_none()), (BOUND_PART_FORMAT, true));
    let text = part.encode().unwrap();
    assert_eq!(PartDefinition::read(&text).unwrap().encode().unwrap(), text);
    assert!(text.contains("\"kind\": \"no_body\""));
}

/// `RotationMdeg::inverse` undoes the rotation: single-axis turns negate exactly, quarter turns
/// stay exact, and compound and gimbal-locked turns compose with their inverse to the identity.
#[test]
fn rotation_inverse_composes_to_identity() {
    let matrix = |r: RotationMdeg| {
        let [(sx, cx), (sy, cy), (sz, cz)] = [r.x, r.y, r.z].map(|v| (f64::from(v) * 0.001).to_radians().sin_cos());
        [
            [cy * cz, -cy * sz, sy],
            [cx * sz + sx * sy * cz, cx * cz - sx * sy * sz, -sx * cy],
            [sx * sz - cx * sy * cz, sx * cz + cx * sy * sz, cx * cy],
        ]
    };
    let r = |x, y, z| RotationMdeg { x, y, z };
    assert_eq!(r(0, 0, 0).inverse(), r(0, 0, 0));
    assert_eq!(r(0, 90_000, 0).inverse(), r(0, 270_000, 0));
    assert_eq!(r(0, 0, 12_345).inverse(), r(0, 0, 347_655));
    // Rz(-90°) · Rx(-90°) is gimbal-locked in X, Y, Z form: Y is +90° and X takes the whole turn.
    assert_eq!(r(90_000, 0, 90_000).inverse(), r(270_000, 90_000, 0));
    for rotation in [r(20_000, 30_000, 40_000), r(90_000, 0, 90_000), r(359_999, 1, 180_000), r(45_000, 90_000, 30_000), r(10_000, 270_000, 0)] {
        let inverse = rotation.inverse();
        assert!([inverse.x, inverse.y, inverse.z].iter().all(|v| *v < 360_000), "{inverse:?}");
        let (a, b) = (matrix(rotation), matrix(inverse));
        for (row, a_row) in a.iter().enumerate() {
            for column in 0..3 {
                let product: f64 = a_row.iter().zip(&b).map(|(x, b_row)| x * b_row[column]).sum();
                let expected = if row == column { 1.0 } else { 0.0 };
                assert!((product - expected).abs() < 1e-4, "{rotation:?} -> {inverse:?}: [{row}][{column}] = {product}");
            }
        }
    }
}
