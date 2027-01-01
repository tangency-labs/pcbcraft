//! A full 32 x 32 ball grid array at the footprint, symbol and terminal-map limits, built as an
//! original native library and placed through the shared library, schematic and board commands.
use super::*;
use crate::{
    Project,
    board::definition::{MAX_ARTWORK, MAX_PADS},
    board::update::INITIALIZE_BASELINE,
    library::MAX_TERMINALS,
};

/// Ball row names, the usual letters for grid arrays with I, O, Q, S, X and Z left out; the last
/// row exists only to name pads past the limit.
const ROWS: [&str; 33] = [
    "A", "B", "C", "D", "E", "F", "G", "H", "J", "K", "L", "M", "N", "P", "R", "T", "U", "V", "W", "Y", "AA", "AB", "AC", "AD", "AE", "AF", "AG",
    "AH", "AJ", "AK", "AL", "AM", "AN",
];
/// Pins drawn in each symbol unit; a unit has only 441 grid spots within the pin reach.
const PINS_PER_UNIT: usize = 128;

/// Row-letter, column-number ball names in row order, 32 balls to a row.
fn balls(count: usize) -> Vec<String> {
    (0..count).map(|index| format!("{}{}", ROWS[index / 32], index % 32 + 1)).collect()
}

/// Round 0.5 mm lands at a 1 mm pitch, centered on the origin, with `artwork` fabrication strokes.
fn footprint(pads: usize, artwork: usize) -> Json {
    let pads: Vec<_> = balls(pads)
        .into_iter()
        .enumerate()
        .map(|(index, number)| {
            let (row, column) = ((index / 32) as i64, (index % 32) as i64);
            json!({"number":number,"center":{"x_nm":(2 * column - 31) * 500_000,"y_nm":(2 * row - 31) * 500_000},
                "width_nm":500_000,"height_nm":500_000,"rotation":0,"shape":"circle","copper":"component_side"})
        })
        .collect();
    let artwork: Vec<_> = (0..artwork as i64)
        .map(|index| {
            let x = index * 100_000 - 12_800_000;
            json!({"purpose":"fabrication","graphic":{"geometry":{"type":"line","from":{"x_nm":x,"y_nm":-17_000_000},"to":{"x_nm":x,"y_nm":-16_600_000}},
                "stroke_nm":50_000,"fill":"none"}})
        })
        .collect();
    let mut footprint = json!({"format":"pcbcraft-footprint/1","library":"grid","id":"bga-1024","revision":1,"name":"Ball grid array, 32 x 32",
        "license":"MIT OR Apache-2.0","source":{"kind":"original","reference":"PCBcraft capacity fixture","locator":"Synthetic 1 mm pitch grid"},
        "pads":pads,"graphics":[{"purpose":"courtyard","center":{"x_nm":0,"y_nm":0},"width_nm":34_000_000,"height_nm":34_000_000,"rotation":0}]});
    if !artwork.is_empty() {
        footprint["artwork"] = json!(artwork);
    }
    footprint
}

/// One terminal per ball, drawn on as many units as needed with `PINS_PER_UNIT` pins each.
fn symbol(terminals: usize) -> Json {
    let names = balls(terminals);
    let units: Vec<_> = names
        .chunks(PINS_PER_UNIT)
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
    json!({"format":"pcbcraft-symbol/4","id":"bga-1024","revision":1,"name":"Ball grid array, 32 x 32","reference_prefix":"U",
        "default_value":"BGA","terminals":terminals,"units":units})
}

/// A part whose only package maps each of `terminals` terminals to the ball of the same name.
fn part(terminals: usize) -> Json {
    let mapping: serde_json::Map<_, _> = balls(terminals).into_iter().map(|name| (name.clone(), json!([name]))).collect();
    json!({"format":"pcbcraft-part/1","library":"grid","id":"bga-1024","revision":1,"name":"Ball grid array, 32 x 32",
        "license":"MIT OR Apache-2.0","source":{"kind":"original","reference":"PCBcraft capacity fixture","locator":"Synthetic 1 mm pitch grid"},
        "symbol":{"library":"grid","id":"bga-1024","revision":1},
        "packages":{"bga":{"name":"BGA","footprint":{"library":"grid","id":"bga-1024","revision":1},"mapping":mapping}}})
}

/// Load the three records as one native source through the shared command and return its problems.
fn load(session: &mut Session, symbol: Json, footprint: Json, part: Json) -> Json {
    let documents: sources::Documents = [
        ("library.json", r#"{"format":"pcbcraft-library/1","id":"grid","name":"Grid arrays","license":"MIT OR Apache-2.0"}"#.to_owned()),
        ("symbols/bga-1024.json", serde_json::to_string_pretty(&symbol).unwrap()),
        ("footprints/bga-1024.json", serde_json::to_string_pretty(&footprint).unwrap()),
        ("parts/bga-1024.json", part.to_string()),
    ]
    .into_iter()
    .map(|(path, text)| (path.into(), text))
    .collect();
    let loaded = session.execute(sources::LOAD, &json!({"source":"grid","documents":documents})).unwrap();
    loaded.as_array().unwrap().iter().find(|source| source["source"] == "grid").unwrap()["problems"].clone()
}

/// A 1,024-ball footprint with 256 artwork objects and a 1,024-terminal symbol place, map every
/// pin, save and reopen byte-identical; one more pad, terminal, map entry or artwork object is
/// refused with an error naming the limit.
#[test]
fn ball_grid_array_at_the_pad_and_terminal_limits_places_saves_and_reopens() {
    assert_eq!((MAX_PADS, MAX_TERMINALS, MAX_ARTWORK), (1024, 1024, 256));
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    assert_eq!(load(&mut session, symbol(MAX_TERMINALS), footprint(MAX_PADS, MAX_ARTWORK), part(MAX_TERMINALS)), json!([]));
    let resolved = session.execute(sources::RESOLVE_PART, &json!({"library":"grid","definition":"bga-1024","definition_revision":1})).unwrap();
    apply(
        &mut session,
        PLACE_PART,
        json!({"library":"grid","definition":"bga-1024","definition_revision":1,"definition_digest":resolved["digest"],"x_nm":0,"y_nm":0}),
    );
    let component = session.project().unwrap().symbols()[0].component_id();
    for unit in 2..=MAX_TERMINALS / PINS_PER_UNIT {
        let x = unit as i64 * 30_480_000;
        apply(&mut session, crate::PLACE_UNIT, json!({"component":component,"unit":format!("u{unit}"),"x_nm":x,"y_nm":0}));
    }
    let id = session.project().unwrap().components().next().unwrap().id();
    apply(&mut session, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":id,"x_nm":0,"y_nm":0}));
    apply(&mut session, INITIALIZE_BASELINE, json!({}));

    let project = session.snapshot().unwrap();
    assert_eq!(project.symbols().len(), MAX_TERMINALS / PINS_PER_UNIT);
    assert_eq!(project.symbols().iter().map(|symbol| symbol.pins().len()).sum::<usize>(), MAX_TERMINALS);
    let definition = project.footprint_catalog().into_iter().find(|d| d.library == "grid" && d.id == "bga-1024").unwrap();
    assert_eq!((definition.pads.len(), definition.artwork.len()), (MAX_PADS, MAX_ARTWORK));
    let mapping = project.board.footprints()[0].mapping.clone().unwrap();
    assert_eq!(mapping.len(), MAX_TERMINALS);
    assert!(mapping.iter().all(|(terminal, pads)| *pads == terminal.as_str()));
    assert_eq!(project.default_footprint_mapping(&id, &definition).unwrap(), mapping);
    let baseline = project.board.baseline.as_ref().unwrap();
    assert_eq!(baseline.components.values().map(|component| component.terminals.len()).sum::<usize>(), MAX_TERMINALS);
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    let view = board.footprints().next().unwrap();
    let inspect = project.board.footprints()[0].inspect_with_catalog(&project, None);
    let pins = inspect["pins"].as_array().unwrap();
    let accepted_nets = baseline.terminal_net_index();
    assert_eq!(view.pads.len(), MAX_PADS);
    assert_eq!(pins.len(), MAX_PADS);
    for ((physical, projected), pin) in definition.pads.iter().zip(&view.pads).zip(pins) {
        let number = physical.number.as_str();
        assert_eq!(projected.number, number);
        assert_eq!(projected.center, physical.center);
        assert_eq!(projected.shape, physical.shape);
        assert!(projected.copper.is_some());
        assert_eq!(
            pin["terminal"],
            project.component_terminal(project.board.footprints()[0].component, number).map(crate::Terminal::inspect).unwrap()
        );
        assert_eq!(pin["x_nm"], physical.center.x_nm);
        assert_eq!(pin["y_nm"], physical.center.y_nm);
        let net = accepted_nets.get(&(project.board.footprints()[0].component, number)).and_then(|index| baseline.net_name(*index));
        assert_eq!(projected.net, net);
    }

    let documents = encode_documents(project.clone()).unwrap();
    let reopened = decode_documents(&documents).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), documents);
    assert_eq!(reopened.board.footprints()[0].mapping.as_ref(), Some(&mapping));
    assert_eq!(reopened.symbols().iter().map(|symbol| symbol.pins().len()).sum::<usize>(), MAX_TERMINALS);
    let archive = encode_packed(project).unwrap();
    let packed_reopened = decode_packed(&archive).unwrap().project;
    assert_eq!(encode_documents(packed_reopened.clone()).unwrap(), documents);
    assert_eq!(encode_packed(packed_reopened).unwrap(), archive);
    session.execute(sources::REMOVE, &json!({"source":"grid"})).unwrap();
    session.open_snapshot(reopened);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), documents);

    let refused = |symbol: Json, footprint: Json, part: Json| {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        let before = session.snapshot().unwrap();
        let revision = session.revision();
        let history = (session.undo.len(), session.redo.len());
        let documents = encode_documents(before.clone()).unwrap();
        let problems = load(&mut session, symbol, footprint, part).to_string();
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(session.revision(), revision);
        assert_eq!((session.undo.len(), session.redo.len()), history);
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), documents);
        problems
    };
    let problems = refused(symbol(MAX_TERMINALS), footprint(MAX_PADS + 1, 0), part(MAX_TERMINALS));
    assert!(problems.contains(&format!("limit pads ({MAX_PADS}) exceeded: count {}", MAX_PADS + 1)), "{problems}");
    let problems = refused(symbol(MAX_TERMINALS), footprint(MAX_PADS, MAX_ARTWORK + 1), part(MAX_TERMINALS));
    assert!(problems.contains("a footprint has at most 256 artwork objects, not 257"), "{problems}");
    let problems = refused(symbol(MAX_TERMINALS + 1), footprint(MAX_PADS, 0), part(MAX_TERMINALS));
    assert!(problems.contains(&format!("limit terminals ({MAX_TERMINALS}) exceeded: count {}", MAX_TERMINALS + 1)), "{problems}");
    let problems = refused(symbol(MAX_TERMINALS), footprint(MAX_PADS, 0), part(MAX_TERMINALS + 1));
    assert!(problems.contains("`mapping` holds at most 1024 identities; read 1025"), "{problems}");
    let mut excessive = part(1);
    excessive["packages"]["bga"]["mapping"] = json!({"A1":balls(MAX_PADS + 1)});
    let error = crate::library::parts::PartDefinition::read(&excessive.to_string()).unwrap_err();
    assert!(error.contains("`mapping` for terminal A1 requires 1–1024 pads, not 1025"), "{error}");
}

/// A legal native 1,024-pad terminal works both at default placement and when selected later.
/// The same pinned choice supplies the physical footprint and survives an offline round trip.
#[test]
fn native_wide_terminal_can_be_selected_placed_and_reopened() {
    let mut wide = part(1);
    let pads = balls(MAX_PADS);
    wide["packages"]["bga"]["mapping"] = json!({"A1": pads});
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    assert_eq!(load(&mut session, symbol(1), footprint(MAX_PADS, 0), wide), json!([]));
    let resolved = session.execute(sources::RESOLVE_PART, &json!({"library":"grid","definition":"bga-1024","definition_revision":1})).unwrap();
    apply(
        &mut session,
        PLACE_PART,
        json!({"library":"grid","definition":"bga-1024","definition_revision":1,"definition_digest":resolved["digest"],"x_nm":0,"y_nm":0}),
    );
    let component = session.project().unwrap().components().next().unwrap().id();
    let id = session.project().unwrap().symbols()[0].component;
    assert_eq!(session.project().unwrap().board.assignments[&id].mapping["A1"].pads(), pads);
    apply(&mut session, SET_PART, json!({"component":component,"package":null}));
    assert!(!session.project().unwrap().board.assignments.contains_key(&id));
    apply(&mut session, SET_PART, json!({"component":component,"package":"bga"}));
    apply(&mut session, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":0,"y_nm":0}));
    apply(&mut session, INITIALIZE_BASELINE, json!({}));
    let snapshot = session.snapshot().unwrap();
    let board = &snapshot.board;
    assert_eq!(board.footprints()[0].mapping.as_ref().unwrap()["A1"].pads(), pads);
    let accepted = &board.baseline.as_ref().unwrap().components[&id];
    assert_eq!(accepted.package.as_ref().unwrap().mapping["A1"].pads(), pads);
    let documents = encode_documents(snapshot.clone()).unwrap();
    let archive = encode_packed(snapshot).unwrap();
    session.execute(sources::REMOVE, &json!({"source":"grid"})).unwrap();
    let reopened = decode_documents(&documents).unwrap();
    session.open_snapshot(reopened);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), documents);
    assert_eq!(encode_packed(decode_packed(&archive).unwrap().project).unwrap(), archive);
}

/// Compact external input can fit the source bound even though its canonical pinned output does
/// not. Project reopen accepts the latter; the external source entry point still refuses it.
#[test]
fn compact_multi_package_source_reopens_from_a_larger_pinned_document() {
    let mut native = part(MAX_TERMINALS);
    let package = native["packages"]["bga"].clone();
    for variant in 1..48 {
        native["packages"][format!("bga-{variant}")] = package.clone();
    }
    assert!(native.to_string().len() < sources::MAX_FILE_BYTES);
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    assert_eq!(load(&mut session, symbol(MAX_TERMINALS), footprint(MAX_PADS, 0), native), json!([]));
    let resolved = session.execute(sources::RESOLVE_PART, &json!({"library":"grid","definition":"bga-1024","definition_revision":1})).unwrap();
    apply(
        &mut session,
        PLACE_PART,
        json!({"library":"grid","definition":"bga-1024","definition_revision":1,"definition_digest":resolved["digest"],
            "package":"bga","x_nm":0,"y_nm":0}),
    );
    let snapshot = session.snapshot().unwrap();
    let documents = encode_documents(snapshot.clone()).unwrap();
    let pinned = std::str::from_utf8(&documents["library/parts/grid/bga-1024.r1.json"]).unwrap();
    assert!(pinned.len() > sources::MAX_FILE_BYTES);
    assert_eq!(crate::library::parts::PartDefinition::read(pinned).unwrap_err(), "Native library record exceeds 1 MiB.");
    let external = session.execute(sources::LOAD, &json!({"source":"oversize","documents":{"parts/bga-1024.json":pinned}}));
    assert!(
        matches!(external, Err(crate::CommandError::InvalidParams(message)) if message == "`documents` must contain bounded native path-to-text entries")
    );
    assert_eq!(encode_documents(decode_documents(&documents).unwrap()).unwrap(), documents);
    let archive = encode_packed(snapshot).unwrap();
    assert_eq!(encode_packed(decode_packed(&archive).unwrap().project).unwrap(), archive);
}

/// Seed only the aggregate-size test, sharing the pinned symbol and footprint across
/// components. The final edits use live commands rather than filling history during setup.
fn nearly_full_choice_document(board: bool) -> (Session, String, u64) {
    use crate::persistence::{ENTRY_POINT, MAX_DOCUMENT_BYTES};
    let long = |id: &Json| format!("{:0>8}", id.as_str().unwrap());
    let mut sym = symbol(MAX_TERMINALS);
    for terminal in sym["terminals"].as_array_mut().unwrap() {
        terminal["id"] = json!(long(&terminal["id"]));
    }
    for unit in sym["units"].as_array_mut().unwrap() {
        for pin in unit["pins"].as_array_mut().unwrap() {
            pin["terminal"] = json!(long(&pin["terminal"]));
        }
    }
    let mut physical = footprint(MAX_PADS, 0);
    for pad in physical["pads"].as_array_mut().unwrap() {
        pad["number"] = json!(long(&pad["number"]));
    }
    let mut native = part(MAX_TERMINALS);
    native["packages"]["bga"]["mapping"] = Json::Object(
        balls(MAX_PADS)
            .into_iter()
            .map(|id| {
                let id = format!("{id:0>8}");
                (id.clone(), json!([id]))
            })
            .collect(),
    );
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":board})).unwrap();
    assert_eq!(load(&mut session, sym, physical, native), json!([]));
    let resolved = session.execute(sources::RESOLVE_PART, &json!({"library":"grid","definition":"bga-1024","definition_revision":1})).unwrap();
    apply(
        &mut session,
        PLACE_PART,
        json!({"library":"grid","definition":"bga-1024","definition_revision":1,
        "definition_digest":resolved["digest"],"x_nm":0,"y_nm":0}),
    );
    let mut project = Project::clone(session.project().unwrap());
    let mut component = project.components.values().next().unwrap().clone();
    let placement = project.symbols()[0].clone();
    let mut choice = project.package_assignments()[&component.ordinal].clone();
    component.part = None;
    // Component and placement IDs both have constant widths throughout this fixture. The two
    // documents have the same record framing after the first assignment; measure that delta.
    let first = 1000;
    let count = 1000;
    let parts = Arc::make_mut(&mut project.components);
    parts.clear();
    let mut units = Vec::new();
    for id in first..first + count {
        parts.insert(id, crate::PartInstance { ordinal: id, reference_number: id as usize, reference: format!("U{id}"), ..component.clone() });
        units.push(crate::SymbolPlacement { ordinal: id + count, component: id, ..placement.clone() });
    }
    Arc::make_mut(&mut project.sheets)[0].symbols = Arc::new(units);
    project.numeric_id_high_water = Some(project.highest_id());
    let path = project.board_document_path().unwrap_or_else(|| ENTRY_POINT.into());
    let insert = |project: &mut Project, choice: &crate::board::assignment::Assignment, id| {
        let choices =
            if board { &mut Arc::make_mut(&mut project.board).assignments } else { &mut Arc::make_mut(&mut project.schematic_packages).assignments };
        choices.insert(id, crate::board::assignment::Assignment { component: id, ..choice.clone() });
    };
    if board {
        Arc::make_mut(&mut project.board).assignments.clear();
    } else {
        Arc::make_mut(&mut project.schematic_packages).assignments.clear();
    }
    choice.component = first;
    insert(&mut project, &choice, first);
    let one = encode_documents(Arc::new(project.clone())).unwrap()[&path].len();
    insert(&mut project, &choice, first + 1);
    let two = encode_documents(Arc::new(project.clone())).unwrap()[&path].len();
    let stride = two - one;
    let n = 2 + (MAX_DOCUMENT_BYTES - two) / stride;
    assert!(n + 2 < count as usize);
    for id in first + 2..first + n as u64 - 1 {
        insert(&mut project, &choice, id);
    }
    session.open_snapshot(Arc::new(project));
    (session, path, first + n as u64 - 1)
}

/// The first refused edit must leave the published Arc, revision, undo/redo, and saved bytes intact.
fn refuse_choice_overflow(session: &mut Session, command: &str, mut params: Json) {
    let before = session.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let history = (session.undo.len(), session.redo.len());
    let revision = session.revision();
    params["expected_revision"] = json!(revision);
    let error = session.apply(command, &params).unwrap_err();
    assert!(matches!(&error, crate::CommandError::InvalidParams(msg) if crate::limits::reports_document_overflow(msg)), "{error:?}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!((session.undo.len(), session.redo.len()), history);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
}

/// Without a baseline, the last fitting assignment saves, and the next assignment or unrouted
/// placement is refused; schematic-only intent likewise cannot overflow the project document.
#[test]
fn large_maps_preflight_unrouted_board_and_schematic_choice_documents() {
    use crate::board::assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT};
    use crate::persistence::MAX_DOCUMENT_BYTES;
    for board in [true, false] {
        let (mut session, path, id) = nearly_full_choice_document(board);
        let project = session.project().unwrap();
        assert!(project.board.baseline.is_none() && project.board.tracks.is_empty() && project.board.vias.is_empty());
        let before = session.snapshot().unwrap();
        let mapping = &before.package_assignments()[&1000].mapping;
        let mut params = json!({"component":format!("component-{id}"),"library":"grid","definition":"bga-1024",
            "definition_revision":1,"mapping":mapping});
        apply(&mut session, ASSIGN_FOOTPRINT, params.clone());
        let saved = encode_documents(session.snapshot().unwrap()).unwrap();
        assert!(saved[&path].len() <= MAX_DOCUMENT_BYTES && saved[&path].len() > MAX_DOCUMENT_BYTES - 24_000);
        drop(saved);
        params["component"] = json!(format!("component-{}", id + 1));
        refuse_choice_overflow(&mut session, ASSIGN_FOOTPRINT, params);
        if board {
            refuse_choice_overflow(&mut session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":"component-1000","x_nm":0,"y_nm":0}));
            session.open_snapshot(before);
            apply(&mut session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":"component-1000","x_nm":0,"y_nm":0}));
            assert!(encode_documents(session.snapshot().unwrap()).is_ok());
            refuse_choice_overflow(&mut session, PLACE_ASSIGNED_FOOTPRINT, json!({"component":"component-1001","x_nm":40_000_000,"y_nm":0}));
        }
    }
}

/// The published schemas and command parameters state the limits the engine enforces.
#[test]
fn published_schemas_state_the_pad_and_terminal_limits() {
    let read = |text: &str| serde_json::from_str::<Json>(text).unwrap();
    let footprints = read(include_str!("../../../../../docs/schemas/footprint-v1.schema.json"));
    assert_eq!(footprints["properties"]["pads"]["maxItems"], MAX_PADS);
    assert_eq!(footprints["properties"]["artwork"]["maxItems"], MAX_ARTWORK);
    let slotted = read(include_str!("../../../../../docs/schemas/footprint-v5.schema.json"));
    assert_eq!(slotted["properties"]["pads"]["maxItems"], MAX_PADS);
    for symbols in [
        include_str!("../../../../../docs/schemas/symbol-v1.schema.json"),
        include_str!("../../../../../docs/schemas/symbol-v2.schema.json"),
        include_str!("../../../../../docs/schemas/symbol-v3.schema.json"),
    ] {
        assert_eq!(read(symbols)["properties"]["terminals"]["maxItems"], 441);
    }
    let multi_unit = read(include_str!("../../../../../docs/schemas/symbol-v4.schema.json"));
    assert_eq!(multi_unit["properties"]["terminals"]["maxItems"], MAX_TERMINALS);
    let swap_groups = read(include_str!("../../../../../docs/schemas/symbol-v12.schema.json"));
    assert_eq!(swap_groups["properties"]["terminals"]["$ref"], "urn:pcbcraft:schema:symbol:8#/properties/terminals");
    let groups = &swap_groups["properties"]["swap_groups"]["properties"];
    // A pin group has at least two terminals and each terminal joins at most one group.
    assert_eq!(groups["pins"]["maxItems"], MAX_TERMINALS / 2);
    assert_eq!(groups["pins"]["items"]["maxItems"], MAX_TERMINALS);
    // A gate row lists every pin of its unit, up to the current symbol terminal limit.
    assert_eq!(groups["gates"]["items"]["items"]["properties"]["terminals"]["maxItems"], MAX_TERMINALS);
    let common = read(include_str!("../../../../../docs/schemas/library-common-v1.schema.json"));
    assert_eq!(common["$defs"]["unit"]["properties"]["pins"]["maxItems"], 441);
    let parts = read(include_str!("../../../../../docs/schemas/part-v2.schema.json"));
    for package in [&common["$defs"]["package"]["properties"], &parts["$defs"]["package"]["properties"]] {
        assert_eq!(package["mapping"]["maxProperties"], MAX_TERMINALS);
        assert_eq!(package["mapping"]["additionalProperties"]["maxItems"], MAX_PADS);
        assert_eq!(package["unconnected_pads"]["maxItems"], MAX_PADS);
    }
    let placement = read(include_str!("../../../../../docs/schemas/footprint-placement-v17.schema.json"));
    let older = read(include_str!("../../../../../docs/schemas/footprint-placement-v15.schema.json"));
    let command = crate::ParamKind::FootprintMapping.schema();
    for mapping in [&placement["properties"]["mapping"], &older["properties"]["mapping"], &command] {
        assert_eq!(mapping["maxProperties"], MAX_TERMINALS);
    }
    assert_eq!(placement["properties"]["mapping"]["additionalProperties"]["oneOf"][1]["maxItems"], MAX_PADS);
    assert_eq!(command["additionalProperties"]["oneOf"][1]["maxItems"], crate::board::MAX_COMMAND_PADS_PER_TERMINAL);
    assert_eq!(placement["properties"]["unconnected_pads"]["maxItems"], MAX_PADS);
    assert_eq!(crate::ParamKind::UnconnectedPads.schema()["maxItems"], MAX_PADS);
}

/// Assign/place retain their published 128-pad command arrays while native packages hold more.
/// Excess arrays name that bound before resolution and leave project bytes and revision unchanged.
#[test]
fn command_pad_arrays_keep_the_released_per_terminal_limit() {
    assert_eq!(crate::board::MAX_COMMAND_PADS_PER_TERMINAL, 128);
    let mapping = json!({"A1":balls(128)});
    assert_eq!(crate::ParamKind::FootprintMapping.validate(&mapping), Ok(()));
    assert_eq!(crate::board::parse_mapping(&mapping).unwrap()["A1"].pads().len(), 128);
    let mut native = part(1);
    native["packages"]["bga"]["mapping"] = mapping.clone();
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    assert_eq!(load(&mut session, symbol(1), footprint(128, 0), native), json!([]));
    let resolved = session.execute(sources::RESOLVE_PART, &json!({"library":"grid","definition":"bga-1024","definition_revision":1})).unwrap();
    apply(
        &mut session,
        PLACE_PART,
        json!({"library":"grid","definition":"bga-1024","definition_revision":1,"definition_digest":resolved["digest"],"x_nm":0,"y_nm":0}),
    );
    let component = session.project().unwrap().components().next().unwrap().id();
    let mut assignment = json!({"component":component,"library":"grid","definition":"bga-1024","definition_revision":1,
        "mapping":mapping,"expected_revision":session.revision()});
    session.apply(crate::board::assignment::ASSIGN_FOOTPRINT, &assignment).unwrap();
    let snapshot = session.snapshot().unwrap();
    let before = encode_documents(snapshot.clone()).unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    let excessive = json!({"A1":balls(129)});
    assert!(crate::board::parse_mapping(&excessive).is_none());
    assignment["mapping"] = excessive.clone();
    assignment["expected_revision"] = json!(revision);
    let placement = json!({"symbol":session.project().unwrap().symbols()[0].id(),
        "definition":crate::board::definition::BASIC_COMPONENT_IDS[0],"mapping":excessive,"x_nm":0,"y_nm":0,"expected_revision":revision});
    for (command, params) in [(crate::board::assignment::ASSIGN_FOOTPRINT, assignment), (crate::PLACE_FOOTPRINT, placement)] {
        let error = session.apply(command, &params).unwrap_err();
        assert!(
            matches!(&error, crate::CommandError::InvalidParams(message) if message == "`mapping` terminal \"A1\" must map to at most 128 pads, not 129"),
            "{error:?}"
        );
        assert_eq!(session.revision(), revision);
        assert_eq!((session.undo.len(), session.redo.len()), history);
        assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Each raised limit accepts its last good value and refuses the next one: command mappings and
/// unconnected pads, one terminal's pad list, and no-connect intent on one part.
#[test]
fn raised_limits_accept_the_last_good_value_and_refuse_the_next() {
    let entries = |count: usize| balls(count).into_iter().map(|ball| (ball.clone(), json!(ball))).collect::<serde_json::Map<_, _>>();
    let mapping = crate::ParamKind::FootprintMapping;
    assert!(mapping.validate(&Json::Object(entries(MAX_TERMINALS))).is_ok());
    let pads = crate::ParamKind::UnconnectedPads;
    assert!(pads.validate(&json!(balls(MAX_PADS))).is_ok());
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let mut params = json!({"component":"component-1","library":"grid","definition":"bga-1024","definition_revision":1,
        "mapping":entries(MAX_TERMINALS + 1),"expected_revision":session.revision()});
    let command = crate::board::assignment::ASSIGN_FOOTPRINT;
    assert!(matches!(session.apply(command, &params), Err(crate::CommandError::InvalidParams(message))
        if message == "`mapping` must contain at most 1024 terminal entries, not 1025"));
    params["mapping"] = json!({"A1":"A1"});
    params["unconnected_pads"] = json!(balls(MAX_PADS + 1));
    assert!(matches!(session.apply(command, &params), Err(crate::CommandError::InvalidParams(message))
        if message == "`unconnected_pads` must contain at most 1024 pads, not 1025"));
    assert!(crate::library::parts::PadIds::Many(balls(MAX_PADS)).valid());
    assert!(!crate::library::parts::PadIds::Many(balls(MAX_PADS + 1)).valid());

    let intents = |count: usize| {
        balls(count)
            .into_iter()
            .map(|terminal| crate::no_connect::Intent { terminal, electrical_type: crate::schematic::ElectricalType::Passive })
            .collect::<Vec<_>>()
    };
    assert_eq!(crate::no_connect::read_intents(intents(MAX_TERMINALS)).unwrap().len(), MAX_TERMINALS);
    let error = crate::no_connect::read_intents(intents(MAX_TERMINALS + 1)).unwrap_err();
    assert!(error.contains("at most 1024 terminals"), "{error}");
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.apply(crate::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let mut project = (*session.snapshot().unwrap()).clone();
    let part = Arc::make_mut(&mut project.components).values_mut().next().unwrap();
    part.no_connects = balls(MAX_TERMINALS).into_iter().map(|token| (token, crate::schematic::ElectricalType::Passive)).collect();
    assert!(project.validate_no_connects().is_ok());
    let part = Arc::make_mut(&mut project.components).values_mut().next().unwrap();
    part.no_connects.insert(balls(MAX_TERMINALS + 1).pop().unwrap(), crate::schematic::ElectricalType::Passive);
    // The message is shared by three causes. The project total stays within its own limit and the
    // added terminal is a valid pin number, so the 1,025th intent on one part is the only cause.
    assert!(project.no_connect_count() <= crate::no_connect::MAX_MARKERS);
    assert_eq!(project.validate_no_connects(), Err("No-connect intent exceeds its terminal or project limits.".to_string()));
}

/// Pinned dependency storage and saved-part reopening report `limit document_bytes` on overflow.
#[test]
fn pinned_dependency_document_limit_names_document_bytes() {
    let maximum = crate::persistence::MAX_DOCUMENT_BYTES;
    let over = maximum + 1;
    let path = "library/parts/grid/bga-1024.r1.json".to_owned();
    let mut documents = crate::persistence::Documents::new();
    let insert_error = crate::part_instances::storage::insert(&mut documents, path.clone(), vec![b' '; over]).unwrap_err();
    assert_eq!(insert_error, format!("{path}: limit document_bytes ({maximum}) exceeded: count {over}"));
    assert!(crate::limits::reports_document_overflow(&insert_error));
    assert!(documents.is_empty());

    let read_error = crate::library::parts::PartDefinition::read_saved(&" ".repeat(over)).unwrap_err();
    assert_eq!(read_error, format!("limit document_bytes ({maximum}) exceeded: count {over}"));
    assert!(crate::limits::reports_document_overflow(&read_error));
}

/// Two single-land components; the first optionally has no assigned net.
fn escape_fixture(first: Option<&str>, second_x: i64) -> (Session, Json) {
    escape_fixture_with_drill(first, second_x, false)
}

/// Use plated holes to exercise intent before geometry refusals on the same two picks.
fn escape_fixture_with_drill(first: Option<&str>, second_x: i64, drilled: bool) -> (Session, Json) {
    use crate::{ADD_DRAWING, INITIALIZE_BOARD_SETUP, board::setup::LayerPurpose};
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let mut grid = footprint(1, 0);
    grid["pads"][0]["center"] = json!({"x_nm":0,"y_nm":0});
    if drilled {
        grid["pads"][0]["copper"] = json!("all_copper");
        grid["pads"][0]["drill_nm"] = json!(200_000);
    }
    grid["pads"][0]["width_nm"] = json!(400_000);
    grid["pads"][0]["height_nm"] = json!(400_000);
    grid["graphics"][0]["width_nm"] = json!(600_000);
    grid["graphics"][0]["height_nm"] = json!(600_000);
    assert_eq!(load(&mut session, symbol(1), grid, part(1)), json!([]));
    let resolved = session.execute(sources::RESOLVE_PART, &json!({"library":"grid","definition":"bga-1024","definition_revision":1})).unwrap();
    for (name, x, bx, by) in [(first, 0, 0, 0), (Some("B"), 38_100_000, second_x, 670_000)] {
        apply(
            &mut session,
            PLACE_PART,
            json!({"library":"grid","definition":"bga-1024","definition_revision":1,"definition_digest":resolved["digest"],"x_nm":x,"y_nm":0}),
        );
        if let Some(name) = name {
            apply(&mut session, crate::net_labels::ADD, json!({"name":name,"style":"global","x_nm":x-10_160_000,"y_nm":-5_080_000}));
        }
        let id = session.project().unwrap().components().last().unwrap().id();
        apply(&mut session, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":id,"x_nm":bx,"y_nm":by}));
    }
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    apply(&mut session, INITIALIZE_BASELINE, json!({}));
    let project = session.project().unwrap();
    let target = project.board_target().unwrap();
    let view = project.board_view(target).unwrap();
    let mut fps: Vec<_> = view.footprints().collect();
    fps.sort_by_key(|fp| fp.position.x_nm);
    let pads = json!([{"footprint":fps[0].id,"pad":"A1"},{"footprint":fps[1].id,"pad":"A1"}]);
    let outline = view.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    apply(
        &mut session,
        ADD_DRAWING,
        json!({"layer":outline,"points":[{"x_nm":-5000000,"y_nm":-5000000},{"x_nm":5000000,"y_nm":-5000000},{"x_nm":5000000,"y_nm":5000000},{"x_nm":-5000000,"y_nm":5000000}],"closed":true}),
    );
    let params =
        json!({"board":target.board,"expected_revision":session.revision(),"pads":pads,"direction":"right","width_nm":500000,"dry_run":true});
    (session, params)
}

#[test]
fn escape_pads_unused_pick_does_not_reserve_the_channel() {
    let (mut session, mut params) = escape_fixture(None, 1_150_000);
    let preview = session.execute(crate::ESCAPE_PADS, &params).unwrap();
    assert_eq!(preview["escape"]["refused"][0]["reason"], "unassigned", "{preview}");
    assert_eq!(preview["escape"]["escaped"][0]["pad"], params["pads"][1]);
    params["dry_run"] = json!(false);
    let applied = session.execute(crate::ESCAPE_PADS, &params).unwrap();
    assert_eq!(applied["escape"]["refused"], preview["escape"]["refused"]);
    assert_eq!(applied["escape"]["escaped"][0]["net"], "B");
    assert_eq!(session.project().unwrap().board.tracks.len(), 1);
}

#[test]
fn escape_pads_distinguishes_a_marked_terminal_from_an_unassigned_pad() {
    let (mut session, mut params) = escape_fixture(None, 1_150_000);
    let component = session.project().unwrap().components().next().unwrap().id();
    apply(&mut session, crate::no_connect::SET, json!({"target":{"part":component,"terminal":"A1"},"marked":true}));
    apply(&mut session, crate::sheets::CREATE_SHEET, json!({"name":"Other"}));
    params["expected_revision"] = json!(session.revision());
    let snapshot = session.snapshot().unwrap();
    for sheet in snapshot.sheets() {
        session.project = Some(std::sync::Arc::new(snapshot.for_sheet(sheet.target).unwrap()));
        let preview = session.execute(crate::ESCAPE_PADS, &params).unwrap();
        assert_eq!(preview["escape"]["refused"][0]["reason"], "unconnected", "{preview}");
        assert_eq!(preview["escape"]["escaped"][0]["pad"], params["pads"][1]);
    }
}

#[test]
fn escape_pads_reports_no_connect_before_through_hole() {
    let (mut session, mut params) = escape_fixture_with_drill(None, 1_150_000, true);
    let component = session.project().unwrap().components().next().unwrap().id();
    apply(&mut session, crate::no_connect::SET, json!({"target":{"part":component,"terminal":"A1"},"marked":true}));
    params["expected_revision"] = json!(session.revision());
    let preview = session.execute(crate::ESCAPE_PADS, &params).unwrap();
    assert_eq!(preview["escape"]["refused"][0]["reason"], "unconnected", "{preview}");
    assert_eq!(preview["escape"]["refused"][1]["reason"], "through_hole", "{preview}");
}

#[test]
fn escape_pads_observes_independent_drill_spacing_in_preview_and_apply() {
    for enabled in [false, true] {
        let (mut session, mut params) = escape_fixture(Some("A"), 3_000_000);
        params["pads"] = json!([params["pads"][0]]);
        apply(&mut session, crate::ADD_VIA, json!({"at":{"x_nm":650000,"y_nm":850000},"via_diameter_nm":600000,"via_drill_nm":300000}));
        if enabled {
            let project = session.project().unwrap();
            let rules = project.board_view(project.board_target().unwrap()).unwrap().effective_rules().values;
            apply(&mut session, crate::SET_RULES, json!({"board":params["board"],"rules":rules,"hole_spacing":{"hole_to_copper_nm":500000}}));
        }
        params["expected_revision"] = json!(session.revision());
        let preview = session.execute(crate::ESCAPE_PADS, &params).unwrap();
        if enabled {
            let block = &preview["escape"]["refused"][0]["blocked"];
            assert_eq!(block["rule"], "hole_to_copper", "{preview}");
            assert_eq!(block["actual_nm"], 450_000);
        } else {
            assert_eq!(preview["escape"]["escaped"][0]["endpoint"], json!({"x_nm":650000,"y_nm":0}));
        }
        params["dry_run"] = json!(false);
        let applied = session.execute(crate::ESCAPE_PADS, &params).unwrap();
        assert_eq!(applied["escape"]["refused"], preview["escape"]["refused"]);
        assert_eq!(session.project().unwrap().board.tracks.len(), usize::from(!enabled));
    }
}

/// The second stub clears the first stub, but not its unpublished continuation.
#[test]
fn escape_pads_names_the_same_reserved_channel_on_replay_and_apply() {
    use crate::ESCAPE_PADS;
    let (mut session, mut params) = escape_fixture(Some("A"), 1_150_000);
    let target = session.project().unwrap().board_target().unwrap();
    let pads = params["pads"].clone();
    let expected = format!("reserved continuation for {}:A1", pads[0]["footprint"].as_str().unwrap());
    let preview = session.execute(ESCAPE_PADS, &params).unwrap();
    let report = &preview["escape"];
    assert_eq!(report["escaped"][0]["pad"], pads[0], "{preview}");
    assert_eq!(report["refused"][0]["pad"], pads[1], "{preview}");
    let block = &report["refused"][0]["blocked"];
    assert_eq!(block["rule"], "copper_clearance", "{preview}");
    assert_eq!(block["other_object"], expected);
    assert_eq!(block["actual_nm"], 170_000);
    assert_eq!(session.execute(ESCAPE_PADS, &params).unwrap(), preview);
    params["dry_run"] = json!(false);
    let applied = session.execute(ESCAPE_PADS, &params).unwrap();
    assert_eq!(applied["escape"]["refused"], report["refused"]);
    assert_eq!(session.project().unwrap().board_view(target).unwrap().tracks().len(), 1);
}

/// Full 32 × 32 grid with assigned signals on B16 and A20.
fn escape_bga(grid: Json) -> Session {
    use crate::{ADD_DRAWING, INITIALIZE_BOARD_SETUP, board::setup::LayerPurpose};
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    assert_eq!(load(&mut session, symbol(1024), grid, part(1024)), json!([]));
    let resolved = session.execute(sources::RESOLVE_PART, &json!({"library":"grid","definition":"bga-1024","definition_revision":1})).unwrap();
    apply(
        &mut session,
        PLACE_PART,
        json!({"library":"grid","definition":"bga-1024","definition_revision":1,"definition_digest":resolved["digest"],"x_nm":0,"y_nm":0}),
    );
    for (name, x, y) in [("INNER", 7, -2), ("OUTER", -5, -3)] {
        apply(&mut session, crate::net_labels::ADD, json!({"name":name,"style":"global","x_nm":x*1_270_000,"y_nm":y*1_270_000}));
    }
    let id = session.project().unwrap().components().next().unwrap().id();
    apply(&mut session, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":id,"x_nm":0,"y_nm":0}));
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    apply(&mut session, INITIALIZE_BASELINE, json!({}));
    let project = session.project().unwrap();
    let target = project.board_target().unwrap();
    let view = project.board_view(target).unwrap();
    let outline = view.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    apply(
        &mut session,
        ADD_DRAWING,
        json!({"layer":outline,"points":[{"x_nm":-20000000,"y_nm":-20000000},{"x_nm":20000000,"y_nm":-20000000},{"x_nm":20000000,"y_nm":20000000},{"x_nm":-20000000,"y_nm":20000000}],"closed":true}),
    );
    session
}

#[test]
fn escape_pads_explains_reach_when_the_only_other_layer_is_a_plane() {
    let mut grid = footprint(1024, 0);
    for pad in grid["pads"].as_array_mut().unwrap() {
        for axis in ["x_nm", "y_nm"] {
            pad["center"][axis] = json!(pad["center"][axis].as_i64().unwrap() * 127 / 100);
        }
    }
    grid["graphics"][0]["width_nm"] = json!(40_000_000);
    grid["graphics"][0]["height_nm"] = json!(40_000_000);
    let mut session = escape_bga(grid);
    let mut setup = session.inspect()["project"]["board"]["setup"].clone();
    setup["stackup"]["strata"][2]["role"] = json!("plane");
    apply(&mut session, crate::SET_BOARD_SETUP, json!({"setup":setup}));
    let project = session.project().unwrap();
    let target = project.board_target().unwrap();
    let fp = project.board_view(target).unwrap().footprints().next().unwrap().id;
    let pads = json!([{"footprint":fp,"pad":"B16"}]);
    let params = json!({"board":target.board,"expected_revision":session.revision(),"pads":pads,"dry_run":true});
    let preview = session.execute(crate::ESCAPE_PADS, &params).unwrap();
    let row = &preview["escape"]["refused"][0];
    assert_eq!(row["pad"], pads[0], "{preview}");
    assert_eq!(row["reason"], "beyond_reach");
    let message = row["message"].as_str().unwrap();
    assert!(message.contains("1270000 nm"), "{message}");
    assert!(message.contains("max_reach_nm: 1000000"), "{message}");
    assert!(message.contains("no other routing layer"), "{message}");
}

/// Unassigned signals on the same package consume one lookup and one planning unit each.
/// Cancel during the refusal pass, after all addresses have been checked.
#[test]
fn escape_pads_yields_for_unassigned_picks() {
    let session = escape_bga(footprint(1024, 0));
    let project = session.project().unwrap();
    let target = project.board_target().unwrap();
    let placed = project.board_view(target).unwrap().footprints().next().unwrap();
    let picks: Vec<_> =
        placed.pads.iter().filter(|pad| pad.net_membership.is_none()).take(64).map(|pad| json!({"footprint":placed.id,"pad":pad.number})).collect();
    assert_eq!(picks.len(), 64);
    let revision = session.revision();
    let params = |count: usize| json!({"board":target.board,"expected_revision":revision,"pads":&picks[..count],"dry_run":true});
    let mut single = session.prepare_copper_edit(crate::ESCAPE_PADS, &params(1)).unwrap();
    let mut baseline = 0;
    while !single.step(1) {
        let progress = single.progress();
        if progress.stage == "Planning signal escapes" {
            baseline = progress.completed;
        }
    }
    assert!(single.take_result().unwrap().is_some());
    let mut job = session.prepare_copper_edit(crate::ESCAPE_PADS, &params(64)).unwrap();
    while job.progress().stage != "Planning signal escapes" || job.progress().completed < baseline + 80 {
        assert!(!job.step(1));
    }
    job.cancellation().store(true, std::sync::atomic::Ordering::Release);
    assert!(job.step(1));
    assert!(job.take_result().unwrap().is_none());
    assert_eq!(session.revision(), revision);
}

/// Pick the inner signal first on a 1 mm pitch array with two routing layers.
#[test]
fn escape_pads_inner_and_outer_bga_rows_share_one_review_and_undo() {
    use crate::ESCAPE_PADS;
    let mut session = escape_bga(footprint(1024, 0));
    let project = session.project().unwrap();
    let target = project.board_target().unwrap();
    let view = project.board_view(target).unwrap();
    let placed = view.footprints().next().unwrap();
    assert_eq!(placed.pads.len(), 1024);
    let fp = placed.id;
    let layers: Vec<_> = view.setup().unwrap().copper_stack().map(|layer| layer.layer).collect();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let pads = json!([{"footprint":fp,"pad":"B16"},{"footprint":fp,"pad":"A20"}]);
    let revision = session.revision();
    let mut params =
        json!({"board":target.board,"expected_revision":revision,"pads":pads,"dry_run":true,"via_diameter_nm":400000,"via_drill_nm":200000});
    let preview = session.execute(ESCAPE_PADS, &params).unwrap();
    assert_eq!(preview["escape"]["refused"], json!([]), "{preview}");
    assert_eq!(session.revision(), revision);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    let rows = &preview["escape"]["escaped"];
    assert_eq!(rows[0]["net"], "INNER", "{preview}");
    assert_eq!(rows[1]["net"], "OUTER", "{preview}");
    assert_eq!(rows[0]["exit_layer"], json!(layers[1]), "{preview}");
    assert_eq!(rows[0]["via"]["at"], rows[0]["tracks"][1]["start"]);
    assert_eq!(rows[1]["exit_layer"], json!(layers[0]));
    assert!(rows[1]["via"].is_null());
    params["dry_run"] = json!(false);
    let applied = session.execute(ESCAPE_PADS, &params).unwrap();
    let board = session.project().unwrap().board_view(target).unwrap();
    assert_eq!((board.tracks().len(), board.vias().len()), (3, 1));
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    let query = session.clearance_query(target, 200_000).unwrap();
    for i in 0..2 {
        let row = &applied["escape"]["escaped"][i];
        assert_eq!(row["pad"], pads[i]);
        assert_eq!(row["net"], rows[i]["net"]);
        assert_eq!(row["tracks"], rows[i]["tracks"]);
        let last = row["track_ids"].as_array().unwrap().last().unwrap();
        let track = board.tracks().iter().find(|track| json!(track.id) == *last).unwrap();
        let pad_name = format!("{fp}:{}", pads[i]["pad"].as_str().unwrap());
        let pad = query.objects().iter().find(|item| item.name == pad_name).unwrap();
        let exit = query.objects().iter().find(|item| item.name == track.id.to_string()).unwrap();
        assert_eq!(exit.island, pad.island);
        assert_eq!(exit.intended_nets, pad.intended_nets);
        assert_eq!(exit.intended_nets.len(), 1);
        assert_eq!(json!(track.end), rows[i]["endpoint"]);
        assert_eq!(json!(track.layer), rows[i]["exit_layer"]);
    }
    assert!(session.execute(ESCAPE_PADS, &params).is_err());
    session.apply("edit.undo", &Json::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
    // Continue both routes from the reported coordinates, without looking up a pad or via.
    session.apply("edit.redo", &Json::Null).unwrap();
    for row in rows.as_array().unwrap() {
        let end = &row["endpoint"];
        let next = json!({"x_nm":end["x_nm"],"y_nm":end["y_nm"].as_i64().unwrap()-500_000});
        apply(&mut session, crate::ADD_TRACKS, json!({"layer":row["exit_layer"],"points":[end,next],"width_nm":250_000}));
    }
    assert_eq!(session.project().unwrap().board_view(target).unwrap().tracks().len(), 5);
}
