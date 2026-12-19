//! The real ribbon, pad choices, inputs and Width control share one analysis and one selection path.
use super::*;
#[cfg(not(target_arch = "wasm32"))]
use egui_kittest::{Harness, kittest::Queryable};
#[cfg(not(target_arch = "wasm32"))]
use pcbcraft_engine::{
    ADD_TRACKS, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_FOOTPRINT, PLACE_SYMBOL, SET_BOARD_SETUP,
    board::{
        setup::{LayerPurpose, Side},
        update::INITIALIZE_BASELINE,
    },
    persistence::encode_documents,
};

/// Construct a single routed source/load connection through board commands and the accepted netlist.
#[cfg(not(target_arch = "wasm32"))]
fn fixture() -> (Harness<'static, PcbApp>, BoardTarget, Uuid, PadAddress, PadAddress) {
    let mut h = crate::tests::harness();
    h.set_size(egui::vec2(1550., 1000.));
    h.state_mut().browser.open = false;
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let edit = |h: &mut Harness<'_, PcbApp>, id: &str, mut params: Value| {
        params["expected_revision"] = json!(h.state().session.revision());
        h.state_mut().run(id, &params);
        assert!(h.state().message.is_none(), "{id}: {:?}", h.state().message);
    };
    let mut symbols = Vec::new();
    for x in [0, 10_000_000] {
        edit(&mut h, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x,"y_nm":0}));
        let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
        edit(&mut h, PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"2","2":"1"},"x_nm":x,"y_nm":0}));
        symbols.push(symbol);
    }
    edit(&mut h, CONNECT_PINS, json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"}}));
    edit(&mut h, INITIALIZE_BASELINE, json!({}));
    edit(&mut h, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let (target, mut setup) = {
        let project = h.state().session.project().unwrap();
        (project.board_target().unwrap(), serde_json::to_value(project.board_setup().unwrap()).unwrap())
    };
    for stratum in setup["stackup"]["strata"].as_array_mut().unwrap() {
        if stratum["kind"] == "copper" {
            stratum["thickness_nm"] = json!(35000);
            stratum["thickness_basis"] = json!("nominal");
        }
    }
    if setup["stackup"].get("layer_groups").is_none() {
        setup["stackup"]["layer_groups"] = json!([]);
    }
    edit(&mut h, SET_BOARD_SETUP, json!({"board":target.board,"setup":setup}));
    let (layer, from, to, first, second) = {
        let project = h.state().session.project().unwrap();
        let board = project.board_view(target).unwrap();
        let layer = board.layers().iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Front)).unwrap().id;
        let wire = board.ratsnest().unwrap().lines[0].clone();
        let address = |pad: Value| serde_json::from_value(pad).unwrap();
        (layer, wire.from.position, wire.to.position, address(wire.from.pad.inspect()), address(wire.to.pad.inspect()))
    };
    edit(&mut h, ADD_TRACKS, json!({"board":target.board,"layer":layer,"width_nm":250000,"points":[from,to]}));
    let track = h.state().session.project().unwrap().board_view(target).unwrap().tracks()[0].clone();
    h.run();
    crate::tests::click(&mut h, "Choose workspace");
    crate::tests::click(&mut h, "PCB Layout");
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    let midpoint = pcbcraft_engine::schematic::Point { x_nm: from.x_nm.midpoint(to.x_nm), y_nm: from.y_nm.midpoint(to.y_nm) };
    let screen = h.state().views.active.camera.screen(midpoint, h.get_by_label("PCB canvas").rect());
    crate::tests::click_canvas_at(&mut h, screen);
    assert_eq!(h.state().views.active.board.tracks.selected, [track.id].into());
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    (h, target, track.id, first, second)
}

/// Exercise the production editor dispatcher and issue the same authority as the real endpoint.
#[cfg(not(target_arch = "wasm32"))]
fn command(h: &mut Harness<'_, PcbApp>, id: &str, params: Value) -> Result<Value, String> {
    let ctx = h.ctx.clone();
    let answer = pcbcraft_mcp::live::call_editor(
        &mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx },
        &json!({"method":"engine.execute","params":{"command":id,"params":params}}),
    );
    let live = h.state().live_control.as_ref().unwrap();
    let owner = live.automation_owner(false, live.current());
    h.state_mut().automation.authorize(owner);
    answer.map_err(|error| error.to_string())
}

/// Drive the native raw-input hook until the reported input ticket has retired.
#[cfg(not(target_arch = "wasm32"))]
fn interact(h: &mut Harness<'_, PcbApp>, id: &str, params: Value) {
    command(h, id, params.clone()).unwrap_or_else(|error| panic!("{id} {params}: {error}"));
    let ctx = h.ctx.clone();
    for _ in 0..32 {
        let mut raw = std::mem::take(h.input_mut());
        h.state_mut().automation_input(&ctx, &mut raw);
        *h.input_mut() = raw;
        h.step();
        let status = command(h, "ui.inspect", Value::Null).unwrap();
        if status["operation"]["state"] != "pending" {
            assert_eq!(status["operation"]["state"], "completed", "{params}: {status}");
            h.run();
            return;
        }
    }
    panic!("Input did not retire: {params}");
}

/// Dispatch named input and wait for the resulting control updates before the next action.
#[cfg(not(target_arch = "wasm32"))]
fn click(h: &mut Harness<'_, PcbApp>, handle: &str) {
    interact(h, "ui.click", json!({"window":0,"target":{"handle":handle}}));
}

/// The layout path uses actual named controls, a hand-entered current, then the original Width
/// editor and a retained trial. No step except Width authors a board edit.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn named_layout_voltage_drop_locate_width_and_rerun() {
    let (mut h, target, track, source, load) = fixture();
    crate::tests::click_tab(&mut h, "Analyze");
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let scope = format!("voltage_drop:{}", h.state().views.active.id().0);
    let toolbar = "toolbar:Checks:Voltage Drop";
    let tools = command(&mut h, "ui.handles", json!({"window":0,"prefix":"toolbar:Checks:"})).unwrap();
    assert!(tools["handles"].as_array().unwrap().iter().any(|item| item["name"] == toolbar && item["enabled"] == true), "{tools}");
    click(&mut h, toolbar);
    let add_load = format!("{scope}:add_load");
    click(&mut h, &add_load);
    click(&mut h, &format!("{scope}:pick:load:{}", load.key()));
    // Two accepted pads: choosing a load first must not allow consuming the remaining source.
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":add_load})).unwrap_err().contains("disabled"));
    click(&mut h, &format!("{scope}:source"));
    click(&mut h, &format!("{scope}:pick:source:{}", source.key()));
    click(&mut h, &format!("{scope}:load:{}:current", load.key()));
    interact(&mut h, "ui.text", json!({"window":0,"text":"500 mA"}));
    click(&mut h, &format!("{scope}:run"));
    let card = &h.state().views.active.board.voltage_drop;
    let report = card.report.as_ref().unwrap_or_else(|| panic!("{:?}", card.notice));
    let original_drop = report.loads[0].1.low;
    assert!(original_drop > 0.);
    assert!(report.budget.is_none());
    assert!(!card.conditions, "successful run highlights results rather than an expanded form");
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), encode_documents(before.clone()).unwrap());
    let row = format!("{scope}:objects:locate:{revision}:{track}");
    click(&mut h, &format!("{scope}:rebind"));
    assert_eq!(h.state().views.active.board.voltage_drop.report.as_ref().unwrap().revision, revision);
    h.state_mut().views.active.board.tracks.selected.clear();
    h.run();
    let layer = before.board_view(target).unwrap().tracks()[0].layer;
    let view = h.state().views.active.id().0;
    let visibility = format!("board_layer:{view}:{layer}:visibility");
    click(&mut h, &visibility);
    assert_eq!(h.state().session.revision(), revision, "hiding a layer is view-only");
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":row})).unwrap_err().contains("disabled"));
    let opening = h.state().session.history_root_revision();
    let error = command(
        &mut h,
        "view.locate_track",
        json!({
            "view":view,"board":target.board,"track":track,"expected_revision":revision,"history_root_revision":opening,
        }),
    )
    .unwrap_err();
    assert!(error.contains("Show its copper layer"), "{error}");
    assert!(h.state().views.active.board.tracks.selected.is_empty());
    click(&mut h, &visibility);
    assert_eq!(h.state().session.revision(), revision);
    click(&mut h, &row);
    assert_eq!(h.state().views.active.board.tracks.selected, [track].into());
    assert_eq!(h.state().session.revision(), revision);
    let view = h.state().views.active.id().0;
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":format!("copper_properties:{view}:")})).unwrap();
    let width = handles["handles"].as_array().unwrap().iter().filter_map(|item| item["name"].as_str()).find(|name| name.ends_with(":width")).unwrap();
    click(&mut h, width);
    interact(&mut h, "ui.text", json!({"window":0,"text":"0.50 mm"}));
    interact(&mut h, "ui.key", json!({"window":0,"key":"Enter"}));
    let widened = h.state().session.project().unwrap().board_view(target).unwrap().tracks()[0].width_nm;
    assert_eq!(widened, 500000);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert!(command(&mut h, "ui.at", json!({"window":0,"handle":row})).unwrap_err().contains("disabled"));
    click(&mut h, &format!("{scope}:rebind"));
    let card = &h.state().views.active.board.voltage_drop;
    assert!(card.report.is_none(), "a changed revision cannot retain its previous result");
    assert_eq!(card.draft.as_ref().unwrap().source.as_ref(), Some(&source));
    assert_eq!(card.draft.as_ref().unwrap().loads[0].current, "500 mA");
    click(&mut h, &format!("{scope}:run"));
    let card = &h.state().views.active.board.voltage_drop;
    let report = card.report.as_ref().unwrap_or_else(|| panic!("{:?}", card.notice));
    assert!((report.loads[0].1.low - original_drop * 0.5).abs() < 1e-12);
    assert_eq!(card.draft.as_ref().unwrap().loads[0].current, "500 mA");
    assert_eq!(h.state().session.revision(), revision + 1);
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), encode_documents(before).unwrap());
}

/// Exercise the editor-thread Open and post-edit rerun on a saved command-generated board.
/// This opt-in diagnostic excludes archive I/O, event delivery and presentation.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "local timing; provide a saved board and analyzer arguments"]
fn voltage_drop_card_service_time() {
    let path = std::env::var_os("PCBCRAFT_DROP_FIXTURE").expect("PCBCRAFT_DROP_FIXTURE");
    let request: Value =
        serde_json::from_slice(&std::fs::read(std::env::var_os("PCBCRAFT_DROP_REQUEST").expect("PCBCRAFT_DROP_REQUEST")).unwrap()).unwrap();
    let track: Uuid = std::env::var("PCBCRAFT_DROP_TRACK").unwrap().parse().unwrap();
    let expected: Vec<f64> = serde_json::from_str(&std::env::var("PCBCRAFT_DROP_EXPECTED_MV").unwrap()).unwrap();
    let snapshot = pcbcraft_storage::preview(std::path::Path::new(&path)).unwrap();
    let mut session = Session::default();
    session.open_snapshot(snapshot);
    let opening = Opening { board: session.project().unwrap().board_target().unwrap(), root: session.history_root_revision() };
    let args = &request["arguments"]["params"];
    let quantity = |value: &Value| format!("{} {}", value["value"].as_str().unwrap(), value["unit"].as_str().unwrap());
    let exact_width = session.project().unwrap().board_view(opening.board).unwrap().tracks().iter().find(|item| item.id == track).unwrap().width_nm;
    let mut card = Card::default();
    for index in 0..6 {
        let start = std::time::Instant::now();
        card.bind(opening, &mut session, track);
        let opened = start.elapsed().as_secs_f64() * 1000.;
        let draft = card.draft.as_mut().expect("valid routed context");
        draft.source = Some(serde_json::from_value(args["source"].clone()).unwrap());
        if let Some(rise) = args.get("temperature_rise") {
            draft.rise = quantity(rise);
        }
        if let Some(budget) = args.get("max_drop") {
            draft.budget = quantity(budget);
        }
        draft.loads = args["loads"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| Load { pad: serde_json::from_value(row["target"].clone()).unwrap(), current: quantity(&row["current"]) })
            .collect();
        // Make the exact same circuit current again at a new revision, without timing the edits.
        session
            .execute(
                pcbcraft_engine::SET_TRACK_WIDTH,
                &json!({"board":opening.board.board,"tracks":[track],
            "width_nm":exact_width+1,"expected_revision":session.revision()}),
            )
            .unwrap();
        session.execute("edit.undo", &json!({})).unwrap();
        assert_ne!(card.draft.as_ref().unwrap().prepared.revision, session.revision());
        let start = std::time::Instant::now();
        card.run(&mut session);
        let rerun = start.elapsed().as_secs_f64() * 1000.;
        let report = card.report.as_ref().unwrap_or_else(|| panic!("{:?}", card.notice));
        assert_eq!(report.status, Status::Calculated);
        let expected_budget = args.get("max_drop").map(|value| Quantity::Voltage.parse(&quantity(value)).unwrap().value().parse::<f64>().unwrap());
        assert_eq!(report.budget, expected_budget);
        assert_eq!(report.loads.len(), expected.len());
        for ((_, range), value) in report.loads.iter().zip(&expected) {
            assert!((range.low * 1000. - value).abs() < 1e-7);
        }
        println!("sample={index} open_ms={opened:.6} rerun_ms={rerun:.6}");
    }
}

/// A split object receives no pretend total when only one edge made the listing; a crossing
/// interval remains inconclusive even when neither load would produce a guaranteed finding.
#[test]
fn object_contributions_and_optional_budget_are_not_pass_claims() {
    let edge = |id, low: f64, high: f64| EdgeWire {
        kind: Kind::Track,
        object: id,
        drop_v: DropBounds {
            optimistic: Volts { value: low.to_string(), unit: "V".into() },
            pessimistic: Volts { value: high.to_string(), unit: "V".into() },
        },
    };
    let id = Uuid::from_u128(42);
    let rows = object_rows(vec![edge(id, 0.01, 0.02), edge(id, 0.02, 0.04)], false).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].total, Some(Range { low: 0.03, high: 0.06 }));
    let rows = object_rows(vec![edge(id, 0.01, 0.02)], true).unwrap();
    assert_eq!(rows[0].total, None);
    let range = Range { low: 0.019, high: 0.021 };
    assert_eq!(range.assessment(None), "");
    assert_eq!(range.assessment(Some(0.020)), "Straddles limit");
    assert_eq!(range.assessment(Some(0.021)), "Within trial limit");
    assert_eq!(range.assessment(Some(0.018)), "Above limit");
    assert_eq!(input(Quantity::Current, "500 mA", "Current", false).unwrap(), json!({"value":"0.5","unit":"A"}));
    assert!(input(Quantity::Current, "-1 mA", "Current", false).is_err());
    assert!(input(Quantity::Temperature, "0 K", "Trial rise", true).is_err());
}
