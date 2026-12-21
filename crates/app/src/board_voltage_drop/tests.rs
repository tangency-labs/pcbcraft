//! The real ribbon, pad choices, inputs and Width control share one analysis and one selection path.
use super::*;
#[cfg(not(target_arch = "wasm32"))]
use egui_kittest::{Harness, kittest::Queryable};
#[cfg(not(target_arch = "wasm32"))]
use pcbcraft_engine::{
    ADD_TRACKS, ADD_VIA, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_FOOTPRINT, PLACE_SYMBOL, SET_BOARD_SETUP,
    board::{
        setup::{LayerPurpose, Side},
        update::INITIALIZE_BASELINE,
    },
    persistence::encode_documents,
};

/// Construct a single routed source/load connection through board commands and the accepted netlist.
#[cfg(not(target_arch = "wasm32"))]
fn fixture() -> (Harness<'static, PcbApp>, BoardTarget, Uuid, PadAddress, PadAddress) {
    trial_fixture(false)
}

/// A partial track leaves the far pad disconnected from the seed and its pad.
#[cfg(not(target_arch = "wasm32"))]
fn trial_fixture(partial: bool) -> (Harness<'static, PcbApp>, BoardTarget, Uuid, PadAddress, PadAddress) {
    trial_fixture_with_layers(partial, 2)
}

#[cfg(not(target_arch = "wasm32"))]
fn trial_fixture_with_layers(partial: bool, copper_layers: u8) -> (Harness<'static, PcbApp>, BoardTarget, Uuid, PadAddress, PadAddress) {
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
    edit(&mut h, INITIALIZE_BOARD_SETUP, json!({"copper_layers":copper_layers,"resolve_existing_footprints":true}));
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
    let to = if partial { pcbcraft_engine::schematic::Point { x_nm: from.x_nm.midpoint(to.x_nm), y_nm: from.y_nm.midpoint(to.y_nm) } } else { to };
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

/// A signed supply is local to the trial. Pin voltages are displayed in ascending order.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn voltage_drop_card_shows_pin_voltage_and_clears_override() {
    let (mut h, target, track, source, load) = fixture();
    let app = h.state_mut();
    let root = app.session.history_root_revision();
    let card = &mut app.views.active.board.voltage_drop;
    card.bind(Opening { board: target, root }, &mut app.session, track);
    let draft = card.draft.as_mut().unwrap();
    draft.source = Some(source);
    draft.loads.push(Load { pad: load, current: "500 mA".into() });
    for (text, volts) in [("5000 mV", Some(5.)), ("-5 V", Some(-5.)), ("", None)] {
        card.draft.as_mut().unwrap().supply = text.into();
        card.run(&mut app.session);
        let row = &card.report.as_ref().unwrap().loads[0];
        assert_eq!(row.sink, volts.map(|v| Range { low: v - row.drop.high, high: v - row.drop.low }));
    }
    assert_eq!(voltage(4.88), "4.880 V");
    assert_eq!(voltage(-4.88), "-4.880 V");
}

/// A refused trial highlights the disconnected stub and its pin, never a stale board.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn disconnected_island_overlay_follows_trial_lifetime() {
    let (mut h, target, track, load, source) = trial_fixture(true);
    let app = h.state_mut();
    let root = app.session.history_root_revision();
    let revision = app.session.revision();
    let view = &mut app.views.active;
    let card = &mut view.board.voltage_drop;
    card.bind(Opening { board: target, root }, &mut app.session, track);
    let draft = card.draft.as_mut().unwrap();
    draft.source = Some(source);
    draft.loads.push(Load { pad: load, current: "500 mA".into() });
    card.run(&mut app.session);
    let islands = card.current_islands(target, root, revision);
    assert_eq!(islands.len(), 2, "{card:?}");
    assert!(islands[0].source);
    assert!(!islands[1].source);
    assert_eq!(islands[1].objects, [track]);
    let board = app.session.project().unwrap().board_view(target).unwrap();
    let rect = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1550., 1000.));
    let mut output = egui::Context::default().run_ui(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ui| {
        card.paint_islands(ui.painter(), rect, &view.camera, board, &BTreeSet::new(), root, revision);
    });
    output.textures_delta.clear();
    assert!(output.shapes.iter().any(|item| matches!(&item.shape, egui::Shape::LineSegment { stroke, .. } if stroke.color == island_color(1))));
    for index in 0..2 {
        let color = island_color(index);
        assert!(output.shapes.iter().any(|item| matches!(&item.shape, egui::Shape::Circle(circle) if circle.stroke.color == color)));
    }
    assert!(card.current_islands(target, root, revision + 1).is_empty());
    assert!(card.current_islands(target, root + 1, revision).is_empty());
    card.open = false;
    assert!(card.current_islands(target, root, revision).is_empty());
}

/// Island via rings are restricted to vias whose span reaches a visible copper layer.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn island_via_rings_follow_via_span_visibility() {
    let (mut h, target, track, load, source) = trial_fixture_with_layers(true, 4);
    let copper: Vec<Uuid> =
        h.state().session.project().unwrap().board_view(target).unwrap().setup().unwrap().copper_stack().map(|facts| facts.layer).collect();
    assert_eq!(copper.len(), 4);
    let through_at = pcbcraft_engine::schematic::Point { x_nm: 0, y_nm: 4_000_000 };
    let blind_at = pcbcraft_engine::schematic::Point { x_nm: 10_000_000, y_nm: 4_000_000 };
    for (at, span) in [(through_at, None), (blind_at, Some(json!({"start":copper[2],"end":copper[3]})))] {
        let context = h.state_mut().session.execute(CONTEXT, &json!({"board":target.board,"track":track})).unwrap();
        let mut params = json!({
            "board": target.board,
            "target": context["voltage_drop_context"]["net"]["target"],
            "at": at,
            "expected_revision": h.state().session.revision(),
        });
        if let Some(span) = span {
            params["span"] = span;
        }
        h.state_mut().run(ADD_VIA, &params);
        assert!(h.state().message.is_none(), "{ADD_VIA}: {:?}", h.state().message);
    }
    let vias = h.state().session.project().unwrap().board_view(target).unwrap().vias().to_vec();
    assert!(vias.iter().any(|via| via.at == through_at && via.span_layers().is_none()));
    assert!(vias.iter().any(|via| via.at == blind_at && via.span_layers() == Some(vec![copper[2], copper[3]])));
    let app = h.state_mut();
    let root = app.session.history_root_revision();
    let revision = app.session.revision();
    let view = &mut app.views.active;
    let card = &mut view.board.voltage_drop;
    card.bind(Opening { board: target, root }, &mut app.session, track);
    let draft = card.draft.as_mut().unwrap();
    draft.source = Some(source);
    draft.loads.push(Load { pad: load, current: "500 mA".into() });
    card.run(&mut app.session);
    let islands = card.current_islands(target, root, revision);
    assert_eq!(islands.len(), 4, "{card:?}");
    let board = app.session.project().unwrap().board_view(target).unwrap();
    let rect = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1550., 1000.));
    let through_screen = view.camera.screen(through_at, rect);
    let blind_screen = view.camera.screen(blind_at, rect);
    let paint = |hidden: &BTreeSet<String>| {
        let mut output = egui::Context::default().run_ui(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ui| {
            card.paint_islands(ui.painter(), rect, &view.camera, board, hidden, root, revision);
        });
        output.textures_delta.clear();
        output.shapes
    };
    let has_via_ring = |shapes: &[egui::epaint::ClippedShape], center: egui::Pos2| {
        shapes.iter().any(|item| match &item.shape {
            egui::Shape::Circle(circle) => (circle.radius - 6.).abs() < 1e-3 && (circle.center - center).length() < 1e-2,
            _ => false,
        })
    };
    let all_visible = paint(&BTreeSet::new());
    assert!(has_via_ring(&all_visible, through_screen));
    assert!(has_via_ring(&all_visible, blind_screen));
    let hide_span = paint(&[copper[2].to_string(), copper[3].to_string()].into());
    assert!(has_via_ring(&hide_span, through_screen));
    assert!(!has_via_ring(&hide_span, blind_screen));
    assert!(hide_span.iter().any(|item| matches!(&item.shape, egui::Shape::LineSegment { .. })));
    let only_inner2_visible = paint(&[copper[0].to_string(), copper[1].to_string(), copper[3].to_string()].into());
    assert!(has_via_ring(&only_inner2_visible, through_screen));
    assert!(has_via_ring(&only_inner2_visible, blind_screen));
    let all_hidden = paint(&copper.iter().map(Uuid::to_string).collect());
    assert!(!has_via_ring(&all_hidden, through_screen));
    assert!(!has_via_ring(&all_hidden, blind_screen));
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
    let original_drop = report.loads[0].drop.low;
    assert!(report.loads[0].sink.is_none());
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
    assert!((report.loads[0].drop.low - original_drop * 0.5).abs() < 1e-12);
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
        for (row, value) in report.loads.iter().zip(&expected) {
            assert!((row.drop.low * 1000. - value).abs() < 1e-7);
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
    // Summing sorted edge endpoints would invent a 3–12 V interval.
    let rows = object_rows(vec![edge(id, 8., 2.), edge(id, 1., 4.)], false).unwrap();
    assert_eq!(rows[0].total, Some(Range { low: 6., high: 9. }));
    let rows = object_rows(vec![edge(id, 0.01, 0.02)], true).unwrap();
    assert_eq!(rows[0].total, None);
    let range = Range { low: 0.019, high: 0.021 };
    assert_eq!(range.assessment(None, false), "");
    assert_eq!(range.assessment(Some(0.020), false), "Straddles limit");
    assert_eq!(range.assessment(Some(0.021), false), "Within trial limit");
    assert_eq!(range.assessment(Some(0.018), false), "Above limit");
    for limit in [0.018, 0.020, 0.021] {
        assert!(range.assessment(Some(limit), true).contains("no budget verdict"));
    }
    assert_eq!(range.assessment(None, true), "");
    assert_eq!(input(Quantity::Current, "500 mA", "Current", false).unwrap(), json!({"value":"0.5","unit":"A"}));
    assert!(input(Quantity::Current, "-1 mA", "Current", false).is_err());
    assert!(input(Quantity::Temperature, "0 K", "Trial rise", true).is_err());
}

/// Via rows parse cleanly, reject invalid bounds, and toggle ordering between
/// utilization-first and current-first when drill sizes differ.
#[test]
fn via_table_parses_and_sorts_by_utilization_and_current() {
    for sort in [ViaSort::Utilization, ViaSort::Current] {
        assert!(sort.label(1).starts_with("Sort listed vias:"));
        assert!(sort.label(0).starts_with("Sort:"));
    }
    let small_id = Uuid::from_u128(1);
    let large_id = Uuid::from_u128(2);
    let wire = |object, drill_nm, cur: &str, cap_low: &str, cap_high: &str, util_low: f64, util_high: f64, status| ViaWire {
        object,
        drill_nm,
        parallel_vias: 2,
        optimistic_transition: None,
        current_a: CurrentBounds {
            optimistic: Amps { value: cur.into(), unit: "A".into() },
            pessimistic: Amps { value: cur.into(), unit: "A".into() },
        },
        share: Some(FloatBounds { optimistic: 0.5, pessimistic: 0.5 }),
        capacity_a: CapacityBounds {
            pessimistic: Amps { value: cap_low.into(), unit: "A".into() },
            optimistic: Amps { value: cap_high.into(), unit: "A".into() },
        },
        utilization: FloatBounds { optimistic: util_low, pessimistic: util_high },
        status,
    };
    let mut switched = wire(small_id, 300_000, "1.6", "1.452", "2.094", 0.76, 1.10, ViaStatus::Straddles);
    switched.optimistic_transition = Some(PeakTransition { parallel_vias: 4 });
    switched.share = Some(FloatBounds { pessimistic: 0.5, optimistic: 0.25 });
    assert_eq!(ViaRow::parse(switched).unwrap().share_label, " · thin 50% of 2 · thick 25% of 4");
    // Small drill carries less current (1.6 A) but higher utilization (110%) than
    // large drill (2.4 A, 78%).
    let rows = vec![
        ViaRow::parse(wire(large_id, 800_000, "2.4", "3.053", "4.516", 0.53, 0.78, ViaStatus::Within)).unwrap(),
        ViaRow::parse(wire(small_id, 300_000, "1.6", "1.452", "2.094", 0.76, 1.10, ViaStatus::Straddles)).unwrap(),
    ];
    let by_util = sorted_vias(&rows, ViaSort::Utilization);
    assert_eq!(by_util[0].object, small_id);
    assert_eq!(by_util[1].object, large_id);
    let by_current = sorted_vias(&rows, ViaSort::Current);
    assert_eq!(by_current[0].object, large_id);
    assert_eq!(by_current[1].object, small_id);
    // The optimistic run can have higher utilization. Only the display orders the ratios.
    let row = ViaRow::parse(wire(small_id, 300_000, "1.6", "1.452", "2.094", 1.2, 0.8, ViaStatus::Straddles)).unwrap();
    assert_eq!((row.util_low, row.util_high), (0.8, 1.2));
    assert!(ViaRow::parse(wire(small_id, 300_000, "1.6", "1.452", "2.094", 1.2, -0.8, ViaStatus::Straddles)).is_err());
}

/// The Voltage Drop card renders the Via current table for a parallel via array,
/// flags over-limit vias, and toggles sort order between Utilization and Current
/// without editing the board.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn named_layout_voltage_drop_shows_via_current_table_and_sorts() {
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
    for x in [0, 12_000_000] {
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
        } else {
            stratum["thickness_nm"] = json!(1_550_000);
        }
    }
    if setup["stackup"].get("layer_groups").is_none() {
        setup["stackup"]["layer_groups"] = json!([]);
    }
    edit(&mut h, SET_BOARD_SETUP, json!({"board":target.board,"setup":setup}));
    let (front, back, second_fp_id, second_fp_pos, second_fp_rot) = {
        let project = h.state().session.project().unwrap();
        let board = project.board_view(target).unwrap();
        let front = board.layers().iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id;
        let back = board.layers().iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Back)).unwrap().id;
        let fp = board.footprints().nth(1).unwrap();
        (front, back, fp.id, fp.position, fp.rotation)
    };
    edit(
        &mut h,
        pcbcraft_engine::SET_FOOTPRINT_TRANSFORM,
        json!({
            "board": target.board,
            "footprint": second_fp_id,
            "x_nm": second_fp_pos.x_nm,
            "y_nm": second_fp_pos.y_nm,
            "rotation": second_fp_rot,
            "side": "back"
        }),
    );
    let (from, to, first, second) = {
        let project = h.state().session.project().unwrap();
        let board = project.board_view(target).unwrap();
        let wire = board.ratsnest().unwrap().lines[0].clone();
        let address = |pad: Value| serde_json::from_value::<PadAddress>(pad).unwrap();
        (wire.from.position, wire.to.position, address(wire.from.pad.inspect()), address(wire.to.pad.inspect()))
    };
    let hub = pcbcraft_engine::schematic::Point { x_nm: from.x_nm.midpoint(to.x_nm), y_nm: -4_000_000 };
    let v1 = pcbcraft_engine::schematic::Point { x_nm: hub.x_nm - 1_500_000, y_nm: hub.y_nm };
    let v2 = pcbcraft_engine::schematic::Point { x_nm: hub.x_nm + 1_500_000, y_nm: hub.y_nm };
    edit(&mut h, pcbcraft_engine::ADD_VIA, json!({"board":target.board,"at":v1,"via_diameter_nm":700_000,"via_drill_nm":300_000}));
    edit(&mut h, pcbcraft_engine::ADD_VIA, json!({"board":target.board,"at":v2,"via_diameter_nm":1_200_000,"via_drill_nm":800_000}));
    edit(&mut h, ADD_TRACKS, json!({"board":target.board,"layer":front,"width_nm":400_000,"points":[from,hub]}));
    edit(&mut h, ADD_TRACKS, json!({"board":target.board,"layer":back,"width_nm":400_000,"points":[hub,to]}));
    for at in [v1, v2] {
        edit(&mut h, ADD_TRACKS, json!({"board":target.board,"layer":front,"width_nm":400_000,"points":[hub,at]}));
        edit(&mut h, ADD_TRACKS, json!({"board":target.board,"layer":back,"width_nm":400_000,"points":[hub,at]}));
    }
    let track = h
        .state()
        .session
        .project()
        .unwrap()
        .board_view(target)
        .unwrap()
        .tracks()
        .iter()
        .find(|t| (t.start == from && t.end == hub) || (t.start == hub && t.end == from))
        .unwrap()
        .clone();
    h.run();
    crate::tests::click(&mut h, "Choose workspace");
    crate::tests::click(&mut h, "PCB Layout");
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    let midpoint = pcbcraft_engine::schematic::Point { x_nm: from.x_nm.midpoint(hub.x_nm), y_nm: from.y_nm.midpoint(hub.y_nm) };
    let screen = h.state().views.active.camera.screen(midpoint, h.get_by_label("PCB canvas").rect());
    crate::tests::click_canvas_at(&mut h, screen);
    assert_eq!(h.state().views.active.board.tracks.selected, [track.id].into());
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();

    crate::tests::click_tab(&mut h, "Analyze");
    let revision = h.state().session.revision();
    let scope = format!("voltage_drop:{}", h.state().views.active.id().0);
    click(&mut h, "toolbar:Checks:Voltage Drop");
    click(&mut h, &format!("{scope}:source"));
    click(&mut h, &format!("{scope}:pick:source:{}", first.key()));
    click(&mut h, &format!("{scope}:add_load"));
    click(&mut h, &format!("{scope}:pick:load:{}", second.key()));
    click(&mut h, &format!("{scope}:load:{}:current", second.key()));
    interact(&mut h, "ui.text", json!({"window":0,"text":"10 A"}));
    click(&mut h, &format!("{scope}:run"));

    let card = &h.state().views.active.board.voltage_drop;
    let report = card.report.as_ref().unwrap_or_else(|| panic!("{:?}", card.notice));
    assert_eq!(report.status, Status::Calculated);
    assert!(report.uniform_plating_scenarios_only);
    assert_eq!(report.vias.len(), 2);
    assert!(report.vias.iter().all(|v| v.status == ViaStatus::OverBothScenarios));
    assert_eq!(card.via_sort, ViaSort::Utilization);
    let sort_handle = format!("{scope}:vias:sort");
    click(&mut h, &sort_handle);
    assert_eq!(h.state().views.active.board.voltage_drop.via_sort, ViaSort::Current);
    assert_eq!(h.state().session.revision(), revision, "via table inspection and sort must be read-only");
}
