use super::{Cases, FreshIds, Pair, Session, Value, exact, json, project, seed};

/// Existing synthetic native documents exercise the same validation and resolution as a client.
fn source() -> Value {
    json!({"source":"native-parts","documents":{
        "library.json":include_str!("../../../../../examples/native-parts/library.json"),
        "symbols/resistor.json":include_str!("../../../../../examples/native-parts/symbols/resistor.json"),
        "symbols/dual.json":include_str!("../../../../../examples/native-parts/symbols/dual-amplifier.json"),
        "footprints/resistor.json":include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json"),
        "categories/resistor.json":include_str!("../../../../../examples/native-parts/categories/resistor.json"),
        "parts/resistor.json":include_str!("../../../../../examples/native-parts/parts/resistor.json"),
        "manufacturer-parts/test.json":include_str!("../../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")
    }})
}

/// Require the exact library response and keep all project/history state unchanged.
fn library_call(cases: &mut Cases, pair: &mut Pair, command: &'static str, params: Value) -> Value {
    let before = pair.inspect();
    let reply = pair.same_reply("engine.execute", json!({"command":command,"params":params}));
    assert_eq!(pair.inspect(), before, "{command} authored a project edit");
    cases.record(command);
    reply
}

/// Prepared publication returns real native documents, never a durable-save claim.
fn publication(cases: &mut Cases, pair: &mut Pair) {
    use pcbcraft_engine::{
        authoring::{Item, Kind, publishing::new_library},
        library::parts::Reference,
        part_authoring::Record,
    };
    let item = Item::new(Kind::Symbol).unwrap();
    let manifest = new_library("workshop", "Workshop", &item.license).unwrap();
    let draft = Record::new_part(Reference { library: "basic-components".into(), id: "connector".into(), revision: 4 }).unwrap();
    for (id, params, prefix) in [
        ("library.prepare_publication", json!({"item":item,"documents":{"library.json":manifest}}), "symbols/"),
        ("library.prepare_part_publication", json!({"record":draft,"documents":{"library.json":manifest}}), "parts/"),
    ] {
        let prepared = library_call(cases, pair, id, params);
        assert_eq!(prepared["saved"], false);
        let record = if id == "library.prepare_publication" { "address" } else { "record" };
        assert_eq!(prepared[record]["library"], "workshop");
        let documents = prepared["documents"].as_object().unwrap();
        assert_eq!(documents.len(), 1);
        assert!(documents.keys().all(|path| path.starts_with(prefix)));
    }
}

/// Open both clients on the same document; library state is separate from the snapshot and
/// must be installed in both sessions by the real source command.
fn sources(cases: &mut Cases, s: &Session, documents: &Value, resolve: &Value) -> Value {
    let mut pair = Pair::open(s);
    let list = json!({"command":"library.list_sources","params":{}});
    let initial = pair.same_reply("engine.execute", list.clone());
    let loaded = library_call(cases, &mut pair, "library.load_source", documents.clone());
    assert_ne!(loaded, initial);
    assert_eq!(pair.same_reply("engine.execute", list.clone()), loaded);
    let part = library_call(cases, &mut pair, "library.resolve_part", resolve.clone());
    assert_eq!(part["digest"].as_str().unwrap().len(), 64);
    publication(cases, &mut pair);
    let removed = library_call(cases, &mut pair, "library.remove_source", json!({"source":"native-parts"}));
    assert_eq!(removed, initial);
    assert_eq!(pair.same_reply("engine.execute", list), initial);
    part
}

/// Cover authored placement, changed part requirements and a second unit of one part.
pub(super) fn run(cases: &mut Cases) {
    let mut s = project(false);
    let documents = source();
    let resolve = json!({"library":"parts-demo","definition":"resistor","definition_revision":1});
    let part = sources(cases, &s, &documents, &resolve);
    s.execute("library.load_source", &documents).unwrap();
    let manufacturer = s.execute("library.search", &json!({"kind":"manufacturer_part","query":"TEST-R100M"})).unwrap();
    let placement = json!({"library":"parts-demo","definition":"resistor","definition_revision":1,"definition_digest":part["digest"],
        "manufacturer":{"library":"parts-demo","id":"test-resistor-100m","revision":1},"manufacturer_digest":manufacturer[0]["digest"],"x_nm":0,"y_nm":0});
    // Placement needs the external definition in both independent session registries.
    let mut pair = Pair::open(&s);
    pair.same_reply("engine.execute", json!({"command":"library.load_source","params":documents}));
    let before = pair.inspect();
    let mut request = placement.clone();
    request["expected_revision"] = before["revision"].clone();
    let reply = super::execute(&mut pair, "schematic.place_part", [&request, &request]);
    let placed = super::check_edit(&mut pair, &before, "schematic.place_part", reply, |before, after| {
        // Placement allocates a fresh field ID for the library's custom Technology field.
        let fields = after["project"]["components"][0]["metadata"]["fields"].as_object().unwrap();
        let (id, field) = fields.iter().find(|(_, field)| field["name"] == "Technology").unwrap();
        assert_eq!(field["value"], "thick-film");
        let mut ids = FreshIds::new(before);
        ids.bind(&json!(id));
        ids.canonical(after)
    });
    assert_eq!(placed["project"]["components"][0]["part"]["manufacturer"]["mpn"], "TEST-R100M-0603");
    cases.record("schematic.place_part");

    let placed = seed(&mut s, "schematic.place_part", placement);
    let result = cases.edit(
        &s,
        "part.set_selection",
        json!({"component":placed["project"]["components"][0]["id"],"requirements":{
        "pcbcraft:tolerance":{"operator":"at_most","value":{"type":"quantity","value":"0.005","unit":"1"}}
    },"expected_revision":null}),
        exact,
    );
    assert_eq!(result["project"]["components"][0]["part"]["compatibility"]["status"], "does_not_meet_requirements");

    let found = s.execute("library.search", &json!({"query":"dual-amplifier","kind":"symbol"})).unwrap();
    let first = seed(
        &mut s,
        "schematic.place_symbol",
        json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,
        "definition_digest":found[0]["digest"],"unit":"b","x_nm":25_400_000,"y_nm":0}),
    );
    let component = &first["project"]["schematic"]["symbols"][1]["component_id"];
    let second =
        cases.edit(&s, "schematic.place_unit", json!({"component":component,"unit":"a","x_nm":50_800_000,"y_nm":0,"expected_revision":null}), exact);
    assert_eq!(second["project"]["components"].as_array().unwrap().len(), 2);
    assert_eq!(second["project"]["schematic"]["symbols"][2]["component_id"], *component);
}
