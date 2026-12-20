use super::{Cases, FreshIds, Session, Value, exact, json, project, seed};

pub(super) const PROFILE: &str = "00000000-0000-0000-0000-000000000093";

/// Build and install one authored profile, ready to remove or review for adoption.
pub(super) fn profile_fixture() -> Session {
    let mut s = project(true);
    seed(
        &mut s,
        "pcb.set_assembly_profile",
        json!({"profile":PROFILE,"content":{"revision":1,"name":"Portable","provenance":{"kind":"authored"},"bottom_side":"viewed_from_bottom"}}),
    );
    s
}

/// Match each fresh layer, dielectric and stack identity by its authored role in the setup.
/// Initializing a created board preserves its existing Board Outline layer ID.
fn new_setup(before: &Value, after: &Value) -> Value {
    let outline = &before["project"]["boards"][0]["layers"][0]["id"];
    let setup = &after["project"]["board"]["setup"];
    let mut layers = setup["layers"].as_array().unwrap().iter().collect::<Vec<_>>();
    layers.sort_by_key(|layer| layer["name"].as_str().unwrap());
    let mut ids = FreshIds::new(before);
    for layer in layers {
        if layer["purpose"] == "outline" {
            assert_eq!(&layer["id"], outline, "Board Outline layer ID must be preserved");
        } else {
            ids.bind(&layer["id"]);
        }
    }
    ids.bind(&setup["stackup"]["id"]);
    for stratum in setup["stackup"]["strata"].as_array().unwrap() {
        if stratum["kind"] == "dielectric" {
            ids.bind(&stratum["id"]);
        }
    }
    let mut canonical = ids.canonical(after);
    for path in ["/project/boards/0/layers", "/project/board/setup/layers"] {
        canonical.pointer_mut(path).and_then(Value::as_array_mut).unwrap().sort_by_key(|layer| layer["name"].as_str().unwrap().to_owned());
    }
    canonical
}

/// Exercise zone creation and real changes to a populated copper fixture, then paste a drawing.
fn fabrication_edits(cases: &mut Cases, mut s: Session) {
    let a = seed(&mut s, "schematic.place_resistor", json!({"x_nm":0,"y_nm":0}));
    let b = seed(&mut s, "schematic.place_resistor", json!({"x_nm":25_400_000,"y_nm":0}));
    let state = seed(
        &mut s,
        "schematic.connect_pins",
        json!({"from":{"symbol":a["project"]["schematic"]["symbols"][0]["id"],"terminal":"1"},"to":{"symbol":b["project"]["schematic"]["symbols"][1]["id"],"terminal":"1"}}),
    );
    let registry = &state["project"]["net_registry"];
    let net = json!({"kind":"persistent","project":state["project"]["id"],"scope":registry["scope"],"net":registry["records"][0]["id"]});
    let layers = state["project"]["boards"][0]["layers"].as_array().unwrap();
    let copper = &layers.iter().find(|layer| layer["purpose"] == "copper").unwrap()["id"];
    let silk = &layers.iter().find(|layer| layer["purpose"] == "silkscreen").unwrap()["id"];
    let origin = json!({"x_nm":0,"y_nm":0});
    let right = json!({"x_nm":10_000_000,"y_nm":0});
    let points = json!([origin,right,{"x_nm":10_000_000,"y_nm":10_000_000},{"x_nm":0,"y_nm":10_000_000}]);
    let add = json!({"layer":copper,"target":net,"points":points,"expected_revision":null});
    cases.edit(&s, "pcb.add_zone", add.clone(), |before, after| {
        let mut ids = FreshIds::new(before);
        ids.bind(&after["project"]["boards"][0]["zones"][0]["id"]);
        ids.canonical(after)
    });
    let zoned = seed(&mut s, "pcb.add_zone", add);
    let zone = &zoned["project"]["boards"][0]["zones"][0]["id"];
    let options = pcbcraft_engine::board::zones::Options { priority: 42, ..Default::default() };
    let edited = cases.edit(&s, "pcb.set_zone", json!({"zone":zone,"options":options,"expected_revision":null}), exact);
    assert_eq!(edited["project"]["boards"][0]["zones"][0]["options"]["priority"], 42);
    cases.edit(&s, "pcb.delete_zones", json!({"zones":[zone],"expected_revision":null}), exact);

    let state = seed(&mut s, "pcb.add_drawing", json!({"layer":silk,"closed":false,"points":[origin,right],"stroke_nm":150_000}));
    let drawing = &state["project"]["boards"][0]["drawings"][0]["id"];
    let copied = seed(&mut s, "pcb.copy", json!({"items":{"drawings":[drawing]}}));
    cases.edit(
        &s,
        "pcb.paste",
        json!({"text":copied["clipboard"],"x_nm":-12_000_000,"y_nm":-12_000_000,"expected_revision":null}),
        |before, after| {
            let mut ids = FreshIds::new(before);
            let drawings = after["project"]["boards"][0]["drawings"].as_array().unwrap();
            assert_eq!(drawings.len(), 2);
            ids.bind(&drawings.iter().find(|candidate| candidate["id"] != *drawing).unwrap()["id"]);
            let mut canonical = ids.canonical(after);
            canonical["project"]["boards"][0]["drawings"].as_array_mut().unwrap().sort_by_key(|drawing| drawing["id"].as_str().unwrap().to_owned());
            canonical
        },
    );
}

/// Use ordinary board creation, setup and baseline authoring before the populated cases.
pub(super) fn run(cases: &mut Cases) {
    let mut s = project(false);
    cases.edit(&s, "pcb.create_board", json!({"name":"Control","expected_revision":null}), |before, after| {
        let mut ids = FreshIds::new(before);
        let board = &after["project"]["boards"][0];
        ids.bind(&board["id"]);
        // Each session names the new board's folder after its own fresh board UUID.
        let folder = board["id"].as_str().unwrap().replace('-', "");
        assert_eq!(board["file"], format!("boards/control-{}/board.json", &folder[..12]));
        let outline = &board["layers"][0];
        assert_eq!(outline["purpose"], "outline");
        assert_eq!(outline["name"], "Board Outline");
        ids.bind(&outline["id"]);
        ids.canonical(after)
    });
    seed(&mut s, "pcb.create_board", json!({"name":"Control"}));
    cases.edit(&s, "pcb.initialize_board_setup", json!({"copper_layers":2,"expected_revision":null}), new_setup);
    seed(&mut s, "pcb.initialize_board_setup", json!({"copper_layers":2}));
    cases.edit(&s, "pcb.initialize_update_baseline", json!({"expected_revision":null}), |before, after| {
        let mut ids = FreshIds::new(before);
        ids.bind(&after["project"]["board"]["accepted_baseline"]["source"]["capture_id"]);
        ids.canonical(after)
    });
    fabrication_edits(cases, s);
    let profile =
        cases.edit(&profile_fixture(), "pcb.set_assembly_profile", json!({"profile":PROFILE,"content":null,"expected_revision":null}), exact);
    assert_eq!(profile["project"]["assembly_profiles"]["heads"][0]["removed"], true);
}
