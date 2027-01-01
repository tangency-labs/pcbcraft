//! Real app input and publication over command-built physical zone intent.
use super::*;
use pcbcraft_engine::{
    board::{
        setup::LayerPurpose,
        zones::{ADD_ZONE, Connection, Options},
    },
    persistence::encode_documents,
    schematic::Point,
};

/// Extend the accepted ratsnest fixture through shared setup/drawing/zone commands.
pub(crate) fn board() -> Harness<'static, PcbApp> {
    let mut h = super::board_ratsnest::board(true);
    let edit = |h: &mut Harness<'_, PcbApp>, id: &str, mut value: Value| {
        value["expected_revision"] = json!(h.state().session.revision());
        h.state_mut().run(id, &value);
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
    };
    edit(&mut h, pcbcraft_engine::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let (front, outline, target) = {
        let p = h.state().session.project().unwrap();
        let v = p.board_view(p.board_target().unwrap()).unwrap();
        let line = v.ratsnest().unwrap().lines[0].clone();
        (
            v.layers().iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(pcbcraft_engine::board::setup::Side::Front)).unwrap().id,
            v.layers().iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id,
            v.net_class_target_for_copper(&format!("{}:{}", line.from.footprint, line.from.pad.inspect()["pad"].as_str().unwrap())).unwrap().unwrap(),
        )
    };
    let points = [[-4_000_000, -4_000_000], [14_000_000, -4_000_000], [14_000_000, 6_000_000], [-4_000_000, 6_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    edit(&mut h, pcbcraft_engine::ADD_DRAWING, json!({"layer":outline,"points":points,"closed":true}));
    edit(
        &mut h,
        ADD_ZONE,
        json!({"target":target,"layer":front,"points":points,"options":Options{connection:Connection::Solid,..Options::default()}}),
    );
    h.run();
    h
}

/// The read command and live selection agree even with an asynchronous pour, and the
/// highlight alone leaves selection untouched. Neither path changes authored bytes.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn connectivity_selection_includes_pad_two_tracks_via_and_pour() {
    let mut h = board();
    let ctx = h.ctx.clone();
    let project = h.state().session.snapshot().unwrap();
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let zone = &view.zones()[0];
    let footprint = view.footprints().next().unwrap();
    let start = footprint.pads.iter().find(|pad| pad.number == "2").unwrap().center;
    let via = Point { y_nm: start.y_nm + 2_000_000, ..start };
    let end = Point { x_nm: via.x_nm + 2_000_000, ..via };
    let revision = h.state().session.revision();
    h.state_mut()
        .run(pcbcraft_engine::ADD_TRACKS, &json!({"layer":zone.layers[0],"points":[start,via,end],"width_nm":250_000,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::ADD_VIA, &json!({"at":via,"expected_revision":revision}));
    assert_eq!(h.state().message, None);
    h.run();
    let app = h.state_mut();
    let before = encode_documents(app.session.snapshot().unwrap()).unwrap();
    let revision = app.session.revision();
    let opening = app.session.history_root_revision();
    let id = app.views.active.id();
    let pad = json!({"kind":"pad","footprint":footprint.id,"pad":"2"});
    let resolve = |target: Value| json!({"board":view.target.board,"expected_revision":revision,"target":target});
    let command = |target: Value| json!({"view":id.0,"expected_revision":revision,"history_root_revision":opening,"target":target});
    let read = pcbcraft_engine::board::connectivity_selection::RESOLVE;
    let result = app.session.execute(read, &resolve(pad.clone())).unwrap();
    assert_eq!(result["pads"].as_array().unwrap().len(), 2);
    assert_eq!(result["tracks"].as_array().unwrap().len(), 2);
    assert_eq!(result["vias"].as_array().unwrap().len(), 1);
    assert_eq!(result["zones"], json!([zone.id]));
    let net = json!({"kind":"net","index":result["membership"]});
    for target in [
        net,
        json!({"kind":"copper","id":zone.id}),
        json!({"kind":"copper","id":result["vias"][0]}),
        json!({"kind":"copper","id":result["tracks"][0]}),
    ] {
        assert_eq!(app.session.execute(read, &resolve(target)).unwrap(), result);
    }
    let previous = crate::board_clipboard::selection(&app.views.active.board, app.session.project().unwrap());
    for copper in [json!(zone.id), result["tracks"][0].clone()] {
        app.run_window_command(&ctx, "view.highlight_net", &command(json!({"kind":"copper","id":copper}))).unwrap();
        assert_eq!(json!(app.views.net_probe_for(id, &app.session).unwrap().board_membership), result["membership"]);
    }
    assert_eq!(crate::board_clipboard::selection(&app.views.active.board, app.session.project().unwrap()), previous);
    let layer = view.layers().into_iter().find(|layer| layer.id == zone.layers[0]).unwrap();
    let other = view.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper && l.id != layer.id).unwrap();
    let base = app.board_appearance.color(view, &layer);
    let bright = pcbcraft_chrome::board::copper_emphasis(base, Some(true));
    let faded = pcbcraft_chrome::board::copper_emphasis(base, Some(false));
    let dim_focus = pcbcraft_chrome::board::copper_emphasis(faded, Some(true));
    let key = crate::board_panels::pour_inspector::PourKey { zone: zone.id, layer: layer.id };
    for (active, dim, inspect, ink) in [
        (other.id, false, false, bright.gamma_multiply(0.32)),
        (other.id, true, false, dim_focus.gamma_multiply(0.32)),
        (other.id, true, true, bright.gamma_multiply(0.58)),
        (layer.id, true, false, bright.gamma_multiply(0.32)),
    ] {
        let board = &mut h.state_mut().views.active.board;
        board.active_layer = Some(active.to_string());
        board.set_dim_inactive_layers(dim);
        board.pour_inspector.set_open(inspect);
        board.pour_inspector.highlighted = inspect.then_some(key);
        h.run();
        assert!(h.output().shapes.iter().any(
            |shape| matches!(&shape.shape, egui::Shape::Mesh(mesh) if !mesh.vertices.is_empty() && mesh.vertices.iter().all(|v| v.color == ink))
        ));
    }
    h.state_mut().views.active.board.set_dim_inactive_layers(false);
    h.state_mut().views.active.filters.pads = true;
    h.state_mut().run_window_command(&ctx, "view.select_connectivity", &command(pad.clone())).unwrap();
    h.run();
    let app = h.state_mut();
    let items = crate::board_clipboard::selection(&app.views.active.board, app.session.project().unwrap());
    assert_eq!(json!(items.tracks), result["tracks"]);
    assert_eq!(json!(items.vias), result["vias"]);
    assert_eq!(json!(items.zones), result["zones"]);
    assert!(items.footprints.is_empty());
    assert_eq!(app.views.active.inspection.len(), 2);
    let mut stale = command(pad);
    stale["expected_revision"] = json!(revision - 1);
    assert!(app.run_window_command(&ctx, "view.select_connectivity", &stale).is_err());
    assert_eq!(items, crate::board_clipboard::selection(&app.views.active.board, app.session.project().unwrap()));
    let isolated = json!({"kind":"pad","footprint":footprint.id,"pad":"1"});
    let inspected = app.views.active.inspection.clone();
    let front = zone.layers[0].to_string();
    for filtered in [true, false] {
        app.views.active.filters.pads = !filtered;
        if !filtered {
            app.views.active.board.hidden_layers.insert(front.clone());
        }
        let error = app.run_window_command(&ctx, "view.select_connectivity", &command(isolated.clone())).unwrap_err();
        assert!(error.contains("Pads"), "{error}");
        app.views.active.board.hidden_layers.remove(&front);
        assert_eq!(app.views.active.inspection, inspected);
        assert_eq!(items, crate::board_clipboard::selection(&app.views.active.board, app.session.project().unwrap()));
    }
    app.run_window_command(&ctx, "view.select_connectivity", &command(isolated)).unwrap();
    assert_eq!(app.views.active.inspection.len(), 1);
    assert!(crate::board_clipboard::selection(&app.views.active.board, app.session.project().unwrap()).is_empty());
    assert_eq!(app.session.revision(), revision);
    assert_eq!(encode_documents(app.session.snapshot().unwrap()).unwrap(), before);
}

/// A semicircle's chord crosses the empty center, while its apex is visible without either
/// endpoint. Follow pans only when needed and chooses the nearby sweep over a distant end.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn connectivity_follow_reveals_the_arc_not_its_chord() {
    let mut h = super::board_ratsnest::board(true);
    let revision = h.state().session.revision();
    h.state_mut()
        .run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}));
    let project = h.state().session.snapshot().unwrap();
    let board = project.boards().next().unwrap();
    let layer =
        board.layers().into_iter().find(|l| l.side == Some(pcbcraft_engine::board::setup::Side::Front) && l.purpose == LayerPurpose::Copper).unwrap();
    let footprint = board.footprints().next().unwrap();
    let pad = footprint.pads.iter().find(|pad| pad.number == "2").unwrap();
    let start = pad.center;
    let center = Point { y_nm: start.y_nm - 10_000_000, ..start };
    let end = Point { y_nm: center.y_nm - 10_000_000, ..center };
    let apex = Point { x_nm: center.x_nm + 10_000_000, ..center };
    let arc = json!({"id":uuid::Uuid::from_u128(73),"layer":layer.id,"width_nm":200_000,
        "start":start,"center":center,"end":end,"direction":"counterclockwise"});
    let params = json!({"board":board.target.board,"arcs":[arc],"expected_revision":h.state().session.revision()});
    h.state_mut().run(pcbcraft_engine::board::arc::SET_ARCS, &params);
    assert_eq!(h.state().message, None);
    h.run();
    let app = h.state_mut();
    let board = app.session.project().unwrap().board_view(board.target).unwrap();
    let view = &mut app.views.active;
    let source = view.input(&app.session).unwrap();
    view.camera.set_zoom(64.0);
    for (at, should_pan) in [(center, true), (apex, false)] {
        view.camera.center_on(at);
        let before = view.camera.center();
        crate::net_highlight::reveal_board(view, board, pad.net_membership.unwrap(), source, &app.board_appearance);
        assert_eq!(view.camera.center() != before, should_pan);
        assert_eq!(view.camera.zoom(), 64.0);
    }
    view.camera.center_on(Point { x_nm: center.x_nm + 5_000_000, ..center });
    crate::net_highlight::reveal_board(view, board, pad.net_membership.unwrap(), source, &app.board_appearance);
    let [min, max] = view.camera.visible_bounds_nm().unwrap();
    assert!((min.x_nm..=max.x_nm).contains(&apex.x_nm) && (min.y_nm..=max.y_nm).contains(&apex.y_nm));
}

/// A new named zone after baseline acceptance supplies a synthetic membership even though
/// the board has no via assignments or local nets to trigger the intent-only lookup.
#[test]
fn connectivity_names_include_a_zone_only_membership() {
    let mut h = board();
    let layer = super::board_via_nets::copper_layers(&h)[0].0.clone();
    let target = super::board_via_nets::named_net(&mut h, "ZONE_ONLY", 0);
    super::board_via_nets::zone_at_placement(&mut h, &target, &layer);
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    assert!(board.net_intent_names().is_empty());
    let copper = board.copper_presentation_with_fill(true, None).unwrap();
    let names = board.net_membership_names();
    for zone in board.zones() {
        let member = copper.zone_membership(zone.net).unwrap();
        assert!(names.contains(&board.net_membership_name(member).unwrap()));
    }
    assert!(names.iter().any(|name| name == "ZONE_ONLY"));
    assert!(names.windows(2).all(|pair| pair[0] < pair[1]));
}

/// A zone and an arc can legally share an ID. Neither may win a bare UUID lookup,
/// even when the other object contributes no membership to the copper query.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn connectivity_rejects_ambiguous_copper_without_replacing_selection_or_probe() {
    use pcbcraft_engine::{CommandError, board::arc::SET_ARCS, board::connectivity_selection::RESOLVE};

    let mut h = board();
    let ctx = h.ctx.clone();
    let project = h.state().session.snapshot().unwrap();
    let board = project.boards().next().unwrap();
    let original = &board.zones()[0];
    let layer = original.layers[0];
    let footprint = board.footprints().next().unwrap();
    let pad = footprint.pads.iter().find(|pad| pad.number == "2").unwrap();
    let other = super::board_via_nets::named_net(&mut h, "OTHER", 0);
    super::board_via_nets::zone_at_placement(&mut h, &other, &layer.to_string());
    let project = h.state().session.snapshot().unwrap();
    let label = project.net_labels()[0].object_id();
    let zone = project.boards().next().unwrap().zones().iter().find(|zone| zone.id != original.id).unwrap();
    let target = json!({"kind":"copper","id":zone.id});
    for (joined, active) in [(false, true), (true, true), (true, false)] {
        let revision = h.state().session.revision();
        if active {
            let start = if joined { pad.center } else { Point { x_nm: 30_000_000, y_nm: 0 } };
            let center = Point { y_nm: start.y_nm + 1_000_000, ..start };
            let end = Point { x_nm: center.x_nm + 1_000_000, ..center };
            let arc = json!({"id":zone.id,"layer":layer,"width_nm":200_000,"start":start,"center":center,"end":end,"direction":"clockwise"});
            h.state_mut().run(SET_ARCS, &json!({"board":board.target.board,"arcs":[arc],"expected_revision":revision}));
        } else {
            h.state_mut().run(pcbcraft_engine::net_labels::DELETE, &json!({"id":label,"expected_revision":revision}));
        }
        assert_eq!(h.state().message, None);
        h.run();
        let app = h.state_mut();
        let view = app.session.project().unwrap().board_view(board.target).unwrap();
        let copper = view.copper_presentation_with_fill(true, None).unwrap();
        assert_eq!(copper.zone_membership(zone.net).is_some(), active);
        assert_ne!(copper.zone_membership(zone.net), pad.net_membership);
        assert_eq!(copper.routed_members.get(&zone.id).copied(), joined.then_some(pad.net_membership.unwrap()));
        let revision = app.session.revision();
        let opening = app.session.history_root_revision();
        let id = app.views.active.id();
        let command = |target: &Value| json!({"view":id.0,"expected_revision":revision,"history_root_revision":opening,"target":target});
        let prior = command(&json!({"kind":"pad","footprint":footprint.id,"pad":"2"}));
        app.views.active.filters.pads = true;
        app.run_window_command(&ctx, "view.select_connectivity", &prior).unwrap();
        app.run_window_command(&ctx, "view.highlight_net", &prior).unwrap();
        let items = crate::board_clipboard::selection(&app.views.active.board, app.session.project().unwrap());
        assert!(items.zones.contains(&original.id));
        assert!(!items.zones.contains(&zone.id));
        assert_eq!(items.arcs.contains(&zone.id), joined);
        let inspection = app.views.active.inspection.clone();
        let params = json!({"board":board.target.board,"target":target,"expected_revision":revision});
        let error = app.session.execute(RESOLVE, &params).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(msg) if msg.contains("Ambiguous copper UUID")));
        for action in ["view.select_connectivity", "view.highlight_net"] {
            let error = app.run_window_command(&ctx, action, &command(&target)).unwrap_err();
            assert!(error.contains("Ambiguous copper UUID"), "{action}: {error}");
            assert_eq!(crate::board_clipboard::selection(&app.views.active.board, app.session.project().unwrap()), items);
            assert_eq!(app.views.active.inspection, inspection);
            assert_eq!(app.views.net_probe_for(id, &app.session).unwrap().board_membership, pad.net_membership);
            assert_eq!(app.session.revision(), revision);
        }
    }
}

/// Two rails on the same resistor bank straddle the live inspection limit.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn connectivity_selection_refuses_oversized_net_without_disabling_toggle() {
    use pcbcraft_engine::{CONNECT_PINS, PLACE_FOOTPRINT, PLACE_SYMBOL, board::update::INITIALIZE_BASELINE};
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    let app = h.state_mut();
    app.run("project.new", &json!({"create_board":true}));
    let mut edit = |id: &str, mut params: Value| {
        params["expected_revision"] = json!(app.session.revision());
        app.session.execute_with_inspector(id, &params, |_| json!({})).unwrap();
        app.session.project().unwrap().symbols().last().unwrap().id()
    };
    let mut previous = None;
    for i in 0..257 {
        let y = i * 3_000_000;
        let symbol = edit(PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":y}));
        edit(PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":y}));
        if let Some(from) = previous {
            for terminal in ["1", "2"] {
                if i < 256 || terminal == "2" {
                    edit(CONNECT_PINS, json!({"from":{"symbol":from,"terminal":terminal},"to":{"symbol":symbol,"terminal":terminal}}));
                }
            }
        }
        previous = Some(symbol);
    }
    edit(INITIALIZE_BASELINE, json!({}));
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.run();
    let app = h.state_mut();
    app.views.active.filters.pads = true;
    let id = app.views.active.id();
    let board = app.views.active.board.target.unwrap();
    let view = app.session.project().unwrap().board_view(board).unwrap();
    let footprint = view.footprints().find(|fp| fp.pads.iter().all(|pad| pad.net_membership.is_some())).unwrap();
    let net_of = |pad: &str| footprint.pads.iter().find(|p| p.number == pad).unwrap().net_membership.unwrap();
    let (net_256, net_257) = (net_of("1"), net_of("2"));
    let net_target = |index: usize| json!({"kind":"net","index":index});
    let parse = |value: &Value| pcbcraft_engine::board::connectivity_selection::Target::parse(value).unwrap();
    let pad_target = json!({"kind":"pad","footprint":footprint.id,"pad":"2"});
    let single_params = json!({"board":board.board,"target":pad_target,"expected_revision":app.session.revision()});
    let single = app.session.execute(pcbcraft_engine::board::connectivity_selection::RESOLVE, &single_params).unwrap();
    assert_eq!(single["pads"].as_array().unwrap().len(), 1, "unrouted pad target stays on its isolated pad");
    app.select_connectivity(id, parse(&net_target(net_256))).unwrap();
    let before = app.views.active.inspection.clone();
    assert_eq!(before.len(), 256);
    let params = json!({"board":board.board,"target":net_target(net_257),"expected_revision":app.session.revision()});
    let result = app.session.execute(pcbcraft_engine::board::connectivity_selection::RESOLVE, &params).unwrap();
    assert_eq!(result["pads"].as_array().unwrap().len(), 257);
    assert!(app.select_connectivity(id, parse(&net_target(net_257))).unwrap_err().contains("pcb.resolve_connectivity"));
    assert_eq!(app.views.active.inspection, before);
    app.select_inspection(id, vec![before[0]], "toggle").unwrap();
    assert_eq!(app.views.active.inspection, before[1..]);
}

/// Right-clicking a filtered or locked visible track on net B while net A is highlighted must
/// target net B and refuse rather than falling through to net A.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn connectivity_context_menu_targets_filtered_or_locked_track_without_falling_through() {
    use pcbcraft_engine::{CONNECT_PINS, PLACE_FOOTPRINT, PLACE_SYMBOL, board::update::INITIALIZE_BASELINE};

    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    let edit = |h: &mut Harness<'_, PcbApp>, id: &str, mut value: Value| {
        value["expected_revision"] = json!(h.state().session.revision());
        h.state_mut().run(id, &value);
        assert_eq!(h.state().message, None, "{id}");
    };
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let mut symbols = Vec::new();
    for i in 0..2 {
        let y = i * 6_000_000;
        edit(&mut h, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":y}));
        let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
        edit(&mut h, PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":y}));
        symbols.push(symbol);
    }
    for terminal in ["1", "2"] {
        edit(&mut h, CONNECT_PINS, json!({"from":{"symbol":symbols[0],"terminal":terminal},"to":{"symbol":symbols[1],"terminal":terminal}}));
    }
    edit(&mut h, INITIALIZE_BASELINE, json!({}));
    edit(&mut h, pcbcraft_engine::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.run();

    let (board_id, front, net_a_pad, net_b_start, net_b_end) = {
        let project = h.state().session.project().unwrap();
        let board = project.board_target().unwrap();
        let view = project.board_view(board).unwrap();
        let front = view
            .layers()
            .iter()
            .find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(pcbcraft_engine::board::setup::Side::Front))
            .unwrap()
            .id;
        let fps: Vec<_> = view.footprints().collect();
        let a_pad = json!({"kind":"pad","footprint":fps[0].id,"pad":"1"});
        let b0 = fps[0].pads.iter().find(|p| p.number == "2").unwrap().center;
        let b1 = fps[1].pads.iter().find(|p| p.number == "2").unwrap().center;
        (board.board, front, a_pad, b0, b1)
    };
    let net_b_mid = Point { x_nm: net_b_start.x_nm, y_nm: (net_b_start.y_nm + net_b_end.y_nm) / 2 };
    edit(&mut h, pcbcraft_engine::ADD_TRACKS, json!({"layer":front,"width_nm":250_000,"points":[net_b_start,net_b_end]}));
    let net_b_track = {
        let project = h.state().session.project().unwrap();
        project.board_view(project.board_target().unwrap()).unwrap().tracks()[0].id
    };
    edit(&mut h, pcbcraft_engine::SET_COPPER_LOCKED, json!({"board":board_id,"tracks":[net_b_track],"locked":true}));
    h.run();

    let ctx = h.ctx.clone();
    let revision = h.state().session.revision();
    let opening = h.state().session.history_root_revision();
    let view_id = h.state().views.active.id();
    h.state_mut()
        .run_window_command(
            &ctx,
            "view.highlight_net",
            &json!({"view":view_id.0,"expected_revision":revision,"history_root_revision":opening,"target":net_a_pad}),
        )
        .unwrap();
    h.run();

    let right_click = |h: &mut Harness<'_, PcbApp>, at: Point| {
        let pos = h.state().views.active.camera.screen(at, h.get_by_label("PCB canvas").rect());
        h.hover_at(pos);
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
            h.run();
        }
    };

    for (tracks_enabled, include_locked) in [(false, true), (true, false)] {
        h.state_mut().message = None;
        h.state_mut().views.active.filters.tracks = tracks_enabled;
        h.state_mut().views.active.filters.include_locked = include_locked;
        h.state_mut().views.active.filters.pads = true;
        h.run();
        right_click(&mut h, net_b_mid);
        click(&mut h, "Select Connected Copper");
        h.run();
        let msg = h.state().message.as_deref().unwrap_or("");
        assert!(msg.contains("edit selection filters"), "tracks={tracks_enabled} locked={include_locked}: {msg:?}");
        assert!(crate::board_clipboard::selection(&h.state().views.active.board, h.state().session.project().unwrap()).is_empty());
        assert!(h.state().views.active.inspection.is_empty());
    }

    h.state_mut().message = None;
    h.state_mut().views.active.filters.tracks = true;
    h.state_mut().views.active.filters.include_locked = true;
    h.state_mut().views.active.filters.pads = true;
    h.run();
    right_click(&mut h, net_b_mid);
    click(&mut h, "Select Connected Copper");
    h.run();
    assert_eq!(h.state().message, None);
    let selected = crate::board_clipboard::selection(&h.state().views.active.board, h.state().session.project().unwrap());
    assert!(selected.tracks.contains(&net_b_track));
}

/// Two disconnected runs on the same net must stay separate under pad/copper picks, right-click
/// Select Connected Copper and U until a ready pour joins them, while whole-net highlight and
/// explicit net-target selection keep covering the whole net.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn connectivity_selection_stays_on_connected_island_until_pour_joins_runs() {
    let mut h = super::board_ratsnest::board(true);
    let ctx = h.ctx.clone();
    let edit = |h: &mut Harness<'_, PcbApp>, id: &str, mut value: Value| {
        value["expected_revision"] = json!(h.state().session.revision());
        h.state_mut().run(id, &value);
        assert_eq!(h.state().message, None, "{id}");
    };
    edit(&mut h, pcbcraft_engine::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let (board_id, front, outline, zone_target, fp_a, fp_b, pad_a, pad_b, membership) = {
        let p = h.state().session.project().unwrap();
        let v = p.board_view(p.board_target().unwrap()).unwrap();
        let front =
            v.layers().iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(pcbcraft_engine::board::setup::Side::Front)).unwrap().id;
        let outline = v.layers().iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
        let fps: Vec<_> = v.footprints().collect();
        let p_a = fps[0].pads.iter().find(|p| p.number == "2").unwrap();
        let p_b = fps[1].pads.iter().find(|p| p.number == "2").unwrap();
        let target = v.net_class_target_for_copper(&format!("{}:2", fps[0].id)).unwrap().unwrap();
        (v.target.board, front, outline, target, fps[0].id.clone(), fps[1].id.clone(), p_a.center, p_b.center, p_a.net_membership.unwrap())
    };
    let box_points = [[-4_000_000, -4_000_000], [14_000_000, -4_000_000], [14_000_000, 6_000_000], [-4_000_000, 6_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    edit(&mut h, pcbcraft_engine::ADD_DRAWING, json!({"layer":outline,"points":box_points,"closed":true}));
    let end_a = Point { x_nm: pad_a.x_nm, y_nm: pad_a.y_nm + 3_000_000 };
    let end_b = Point { x_nm: pad_b.x_nm, y_nm: pad_b.y_nm + 3_000_000 };
    edit(&mut h, pcbcraft_engine::ADD_TRACKS, json!({"layer":front,"width_nm":250_000,"points":[pad_a,end_a]}));
    edit(&mut h, pcbcraft_engine::ADD_TRACKS, json!({"layer":front,"width_nm":250_000,"points":[pad_b,end_b]}));
    h.run();

    let (track_a, track_b) = {
        let p = h.state().session.project().unwrap();
        let v = p.board_view(p.board_target().unwrap()).unwrap();
        let a = v.tracks().iter().find(|t| t.start == pad_a || t.end == pad_a).unwrap().id;
        let b = v.tracks().iter().find(|t| t.start == pad_b || t.end == pad_b).unwrap().id;
        assert_ne!(a, b);
        (a, b)
    };
    let mid_a = Point { x_nm: pad_a.x_nm, y_nm: (pad_a.y_nm + end_a.y_nm) / 2 };
    let empty_canvas = Point { x_nm: 5_000_000, y_nm: -2_000_000 };
    let pad_a_target = json!({"kind":"pad","footprint":fp_a,"pad":"2"});
    let pad_b_target = json!({"kind":"pad","footprint":fp_b,"pad":"2"});
    let track_a_target = json!({"kind":"copper","id":track_a});
    let track_b_target = json!({"kind":"copper","id":track_b});
    let net_target = json!({"kind":"net","index":membership});
    let read = pcbcraft_engine::board::connectivity_selection::RESOLVE;

    let screen = |h: &Harness<'_, PcbApp>, at: Point| h.state().views.active.camera.screen(at, h.get_by_label("PCB canvas").rect());
    let right_click = |h: &mut Harness<'_, PcbApp>, at: Point| {
        let pos = screen(h, at);
        h.hover_at(pos);
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
            h.run();
        }
    };

    // Before the pour: Run A and Run B share one net, so pad/copper picks stay on their own island.
    let resolve = |h: &mut Harness<'_, PcbApp>, target: &Value| {
        let rev = h.state().session.revision();
        h.state_mut().session.execute(read, &json!({"board":board_id,"expected_revision":rev,"target":target})).unwrap()
    };
    let run_a = resolve(&mut h, &pad_a_target);
    assert_eq!(run_a["membership"], json!(membership));
    assert_eq!(run_a["pads"].as_array().unwrap().len(), 1);
    assert_eq!(run_a["tracks"], json!([track_a]));
    assert_eq!(run_a["zones"], json!([]));
    assert_eq!(resolve(&mut h, &track_a_target), run_a);
    let run_b = resolve(&mut h, &pad_b_target);
    assert_eq!(run_b["pads"].as_array().unwrap().len(), 1);
    assert_eq!(run_b["tracks"], json!([track_b]));
    assert_eq!(resolve(&mut h, &track_b_target), run_b);

    // Explicit net target resolves both disconnected runs at once.
    let whole_before = resolve(&mut h, &net_target);
    assert_eq!(whole_before["pads"].as_array().unwrap().len(), 2);
    assert_eq!(whole_before["tracks"].as_array().unwrap().len(), 2);
    assert_eq!(whole_before["zones"], json!([]));

    // Whole-net highlight still illuminates the whole net without changing edit selection.
    let view_id = h.state().views.active.id();
    let revision = h.state().session.revision();
    let opening = h.state().session.history_root_revision();
    h.state_mut()
        .run_window_command(
            &ctx,
            "view.highlight_net",
            &json!({"view":view_id.0,"expected_revision":revision,"history_root_revision":opening,"target":pad_a_target}),
        )
        .unwrap();
    h.run();
    assert_eq!(h.state().views.net_probe_for(view_id, &h.state().session).unwrap().board_membership, Some(membership));

    // U and right-click Select Connected Copper agree: only Run A enters edit selection.
    h.state_mut().views.active.filters.pads = true;
    h.hover_at(screen(&h, mid_a));
    h.run();
    h.key_press(Key::U);
    h.run();
    assert_eq!(h.state().views.active.board.tracks.selected, std::collections::BTreeSet::from([track_a]));

    right_click(&mut h, mid_a);
    click(&mut h, "Select Connected Copper");
    h.run();
    assert_eq!(h.state().message, None);
    let selected = crate::board_clipboard::selection(&h.state().views.active.board, h.state().session.project().unwrap());
    assert_eq!(selected.tracks, std::collections::BTreeSet::from([track_a]));
    assert!(selected.zones.is_empty());
    assert_eq!(h.state().views.active.inspection.len(), 1);

    // Right-clicking empty canvas with the net highlighted explicitly selects the whole net.
    right_click(&mut h, empty_canvas);
    click(&mut h, "Select Whole Net");
    h.run();
    assert_eq!(h.state().message, None);
    let selected = crate::board_clipboard::selection(&h.state().views.active.board, h.state().session.project().unwrap());
    assert_eq!(selected.tracks, std::collections::BTreeSet::from([track_a, track_b]));
    assert_eq!(h.state().views.active.inspection.len(), 2);

    // Add a pour covering both runs. While unfilled, Run B stays out of Run A's connected selection.
    edit(
        &mut h,
        ADD_ZONE,
        json!({"target":zone_target,"layer":front,"points":box_points,"options":Options{connection:Connection::Solid,..Options::default()}}),
    );
    h.state_mut().session.execute(pcbcraft_engine::board::fill::UNFILL_ZONES, &json!({"board":board_id})).unwrap();
    let zone_id = {
        let p = h.state().session.project().unwrap();
        p.board_view(p.board_target().unwrap()).unwrap().zones()[0].id
    };
    let unfilled_a = resolve(&mut h, &pad_a_target);
    assert_eq!(unfilled_a["tracks"], json!([track_a]));
    assert_eq!(unfilled_a["zones"], json!([]));
    let unfilled_rev = h.state().session.revision();
    let unfilled_opening = h.state().session.history_root_revision();
    h.state_mut()
        .run_window_command(
            &ctx,
            "view.select_connectivity",
            &json!({"view":view_id.0,"expected_revision":unfilled_rev,"history_root_revision":unfilled_opening,"target":pad_a_target}),
        )
        .unwrap();
    let selected = crate::board_clipboard::selection(&h.state().views.active.board, h.state().session.project().unwrap());
    assert_eq!(selected.tracks, std::collections::BTreeSet::from([track_a]));
    assert!(selected.zones.is_empty());
    let unfilled_whole = resolve(&mut h, &net_target);
    assert_eq!(unfilled_whole["tracks"].as_array().unwrap().len(), 2);
    assert_eq!(unfilled_whole["zones"], json!([zone_id]));

    // Refill the pour so it physically bridges Run A and Run B; now both runs and the zone enter selection.
    h.state_mut().session.execute(pcbcraft_engine::board::fill::REFILL_ZONES, &json!({"board":board_id})).unwrap();
    h.run();
    {
        let p = h.state().session.project().unwrap();
        let v = p.board_view(p.board_target().unwrap()).unwrap();
        assert!(v.filled_zones().unwrap().is_ok());
        assert!(v.ratsnest().unwrap().lines.is_empty(), "the pour physically joins both runs");
    }
    let before_bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let joined_rev = h.state().session.revision();
    let joined = resolve(&mut h, &pad_a_target);
    assert_eq!(joined["pads"].as_array().unwrap().len(), 2);
    assert_eq!(joined["tracks"].as_array().unwrap().len(), 2);
    assert_eq!(joined["zones"], json!([zone_id]));
    for target in [&track_a_target, &track_b_target, &json!({"kind":"copper","id":zone_id}), &net_target] {
        assert_eq!(resolve(&mut h, target), joined);
    }

    h.hover_at(screen(&h, mid_a));
    h.run();
    h.key_press(Key::U);
    h.run();
    assert_eq!(h.state().views.active.board.tracks.selected, std::collections::BTreeSet::from([track_a, track_b]));

    right_click(&mut h, mid_a);
    click(&mut h, "Select Connected Copper");
    h.run();
    assert_eq!(h.state().message, None);
    let selected = crate::board_clipboard::selection(&h.state().views.active.board, h.state().session.project().unwrap());
    assert_eq!(selected.tracks, std::collections::BTreeSet::from([track_a, track_b]));
    assert_eq!(selected.zones, std::collections::BTreeSet::from([zone_id]));
    assert_eq!(h.state().views.active.inspection.len(), 2);
    assert_eq!(h.state().session.revision(), joined_rev);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before_bytes);
}

/// A zone split into disconnected fill islands must be refused by UUID on both read and live
/// selection paths without altering prior selection, while pad/route picks stay on their own
/// island and explicit net selection/highlighting still work; bridging the split allows the zone
/// UUID to select the joined island.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn connectivity_selection_refuses_split_zone_until_bridged() {
    use pcbcraft_engine::CommandError;

    let mut h = super::board_ratsnest::board(true);
    let ctx = h.ctx.clone();
    let edit = |h: &mut Harness<'_, PcbApp>, id: &str, mut value: Value| {
        value["expected_revision"] = json!(h.state().session.revision());
        h.state_mut().run(id, &value);
        assert_eq!(h.state().message, None, "{id}");
    };
    edit(&mut h, pcbcraft_engine::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let (board_id, front, outline, zone_target, fp_a, fp_b, pad_a, pad_b, membership) = {
        let p = h.state().session.project().unwrap();
        let v = p.board_view(p.board_target().unwrap()).unwrap();
        let front =
            v.layers().iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(pcbcraft_engine::board::setup::Side::Front)).unwrap().id;
        let outline = v.layers().iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
        let fps: Vec<_> = v.footprints().collect();
        let p_a = fps[0].pads.iter().find(|p| p.number == "2").unwrap();
        let p_b = fps[1].pads.iter().find(|p| p.number == "2").unwrap();
        let target = v.net_class_target_for_copper(&format!("{}:2", fps[0].id)).unwrap().unwrap();
        (v.target.board, front, outline, target, fps[0].id.clone(), fps[1].id.clone(), p_a.center, p_b.center, p_a.net_membership.unwrap())
    };
    let rect = |left, right, top, bottom| {
        [[left, top], [right, top], [right, bottom], [left, bottom]].map(|[x, y]: [i64; 2]| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 })
    };
    edit(&mut h, pcbcraft_engine::ADD_DRAWING, json!({"layer":outline,"points":rect(-4, 14, -4, 6),"closed":true}));
    let end_a = Point { x_nm: pad_a.x_nm, y_nm: pad_a.y_nm + 3_000_000 };
    let end_b = Point { x_nm: pad_b.x_nm, y_nm: pad_b.y_nm + 3_000_000 };
    edit(&mut h, pcbcraft_engine::ADD_TRACKS, json!({"layer":front,"width_nm":250_000,"points":[pad_a,end_a]}));
    edit(&mut h, pcbcraft_engine::ADD_TRACKS, json!({"layer":front,"width_nm":250_000,"points":[pad_b,end_b]}));
    // A single zone exterior with a vertical cutout extending past both board edges splits its fill
    // into two disconnected islands, one touching Run A and the other touching Run B.
    edit(
        &mut h,
        ADD_ZONE,
        json!({
            "target": zone_target,
            "layer": front,
            "points": rect(-6, 16, -6, 8),
            "holes": [rect(4, 6, -5, 7)],
            "options": Options { connection: Connection::Solid, ..Options::default() }
        }),
    );
    h.state_mut().session.execute(pcbcraft_engine::board::fill::REFILL_ZONES, &json!({"board":board_id})).unwrap();
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();

    let (track_a, track_b, zone_id) = {
        let p = h.state().session.project().unwrap();
        let v = p.board_view(p.board_target().unwrap()).unwrap();
        let fill = v.filled_zones().unwrap().unwrap();
        assert_eq!(fill.zones.len(), 1);
        assert_eq!(fill.zones[0].islands.len(), 2, "cutout must split the zone into two islands");
        assert_eq!(v.ratsnest().unwrap().lines.len(), 1, "split islands must leave Run A and Run B disconnected");
        let a = v.tracks().iter().find(|t| t.start == pad_a || t.end == pad_a).unwrap().id;
        let b = v.tracks().iter().find(|t| t.start == pad_b || t.end == pad_b).unwrap().id;
        (a, b, v.zones()[0].id)
    };
    let read = pcbcraft_engine::board::connectivity_selection::RESOLVE;
    let pad_a_target = json!({"kind":"pad","footprint":fp_a,"pad":"2"});
    let pad_b_target = json!({"kind":"pad","footprint":fp_b,"pad":"2"});
    let track_a_target = json!({"kind":"copper","id":track_a});
    let track_b_target = json!({"kind":"copper","id":track_b});
    let zone_copper_target = json!({"kind":"copper","id":zone_id});
    let net_target = json!({"kind":"net","index":membership});
    let zone_edge = Point { x_nm: 0, y_nm: -6_000_000 };

    let resolve = |h: &mut Harness<'_, PcbApp>, target: &Value| {
        let rev = h.state().session.revision();
        h.state_mut().session.execute(read, &json!({"board":board_id,"expected_revision":rev,"target":target}))
    };
    let right_click = |h: &mut Harness<'_, PcbApp>, at: Point| {
        let pos = h.state().views.active.camera.screen(at, h.get_by_label("PCB canvas").rect());
        h.hover_at(pos);
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
            h.run();
        }
    };

    // Pad and track picks stay on their own physical island (plus the zone whose island touches it).
    let run_a = resolve(&mut h, &pad_a_target).unwrap();
    assert_eq!(run_a["pads"].as_array().unwrap().len(), 1);
    assert_eq!(run_a["tracks"], json!([track_a]));
    assert_eq!(run_a["zones"], json!([zone_id]));
    assert_eq!(resolve(&mut h, &track_a_target).unwrap(), run_a);
    let run_b = resolve(&mut h, &pad_b_target).unwrap();
    assert_eq!(run_b["pads"].as_array().unwrap().len(), 1);
    assert_eq!(run_b["tracks"], json!([track_b]));
    assert_eq!(run_b["zones"], json!([zone_id]));
    assert_eq!(resolve(&mut h, &track_b_target).unwrap(), run_b);

    // Establish a prior live selection on Run A before testing split-zone refusals.
    let view_id = h.state().views.active.id();
    let split_rev = h.state().session.revision();
    let split_opening = h.state().session.history_root_revision();
    let before_bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.state_mut().views.active.filters.pads = true;
    h.state_mut()
        .run_window_command(
            &ctx,
            "view.select_connectivity",
            &json!({"view":view_id.0,"expected_revision":split_rev,"history_root_revision":split_opening,"target":pad_a_target}),
        )
        .unwrap();
    h.run();
    let prior_selection = crate::board_clipboard::selection(&h.state().views.active.board, h.state().session.project().unwrap());
    assert_eq!(prior_selection.tracks, std::collections::BTreeSet::from([track_a]));
    assert_eq!(prior_selection.zones, std::collections::BTreeSet::from([zone_id]));
    let prior_inspection = h.state().views.active.inspection.clone();
    assert_eq!(prior_inspection.len(), 1);

    // Split zone UUID is refused on the read path, live command, and zone-edge context menu
    // without disturbing prior selection, inspection, revision, or board bytes.
    let err = resolve(&mut h, &zone_copper_target).unwrap_err();
    assert!(matches!(err, CommandError::InvalidParams(ref msg) if msg.contains("disconnected")), "{err:?}");

    let err = h
        .state_mut()
        .run_window_command(
            &ctx,
            "view.select_connectivity",
            &json!({"view":view_id.0,"expected_revision":split_rev,"history_root_revision":split_opening,"target":zone_copper_target}),
        )
        .unwrap_err();
    assert!(err.contains("disconnected"), "{err}");
    assert_eq!(crate::board_clipboard::selection(&h.state().views.active.board, h.state().session.project().unwrap()), prior_selection);
    assert_eq!(h.state().views.active.inspection, prior_inspection);

    right_click(&mut h, zone_edge);
    click(&mut h, "Select Connected Copper");
    h.run();
    assert!(h.state().message.as_deref().is_some_and(|msg| msg.contains("disconnected")), "{:?}", h.state().message);
    assert_eq!(crate::board_clipboard::selection(&h.state().views.active.board, h.state().session.project().unwrap()), prior_selection);
    assert_eq!(h.state().views.active.inspection, prior_inspection);
    assert_eq!(h.state().session.revision(), split_rev);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before_bytes);

    // Explicit whole-net resolution, whole-net highlight, and whole-net selection still succeed.
    let whole_split = resolve(&mut h, &net_target).unwrap();
    assert_eq!(whole_split["pads"].as_array().unwrap().len(), 2);
    assert_eq!(whole_split["tracks"].as_array().unwrap().len(), 2);
    assert_eq!(whole_split["zones"], json!([zone_id]));
    h.state_mut()
        .run_window_command(
            &ctx,
            "view.highlight_net",
            &json!({"view":view_id.0,"expected_revision":split_rev,"history_root_revision":split_opening,"target":zone_copper_target}),
        )
        .unwrap();
    assert_eq!(h.state().views.net_probe_for(view_id, &h.state().session).unwrap().board_membership, Some(membership));
    h.state_mut()
        .run_window_command(
            &ctx,
            "view.select_connectivity",
            &json!({"view":view_id.0,"expected_revision":split_rev,"history_root_revision":split_opening,"target":net_target}),
        )
        .unwrap();
    let selected = crate::board_clipboard::selection(&h.state().views.active.board, h.state().session.project().unwrap());
    assert_eq!(selected.tracks, std::collections::BTreeSet::from([track_a, track_b]));
    assert_eq!(selected.zones, std::collections::BTreeSet::from([zone_id]));
    assert_eq!(h.state().views.active.inspection.len(), 2);

    // Bridge the two islands with an overlapping same-net pour and refill; now both islands share
    // one connected component and picking the zone UUID succeeds on read and live paths.
    h.state_mut().message = None;
    edit(
        &mut h,
        ADD_ZONE,
        json!({
            "target": zone_target,
            "layer": front,
            "points": rect(2, 8, 1, 4),
            "options": Options { connection: Connection::Solid, ..Options::default() }
        }),
    );
    h.state_mut().session.execute(pcbcraft_engine::board::fill::REFILL_ZONES, &json!({"board":board_id})).unwrap();
    h.run();
    let bridge_id = {
        let p = h.state().session.project().unwrap();
        let v = p.board_view(p.board_target().unwrap()).unwrap();
        assert!(v.ratsnest().unwrap().lines.is_empty(), "bridging pour must join both split islands");
        v.zones().iter().find(|z| z.id != zone_id).unwrap().id
    };
    let joined_rev = h.state().session.revision();
    let joined_opening = h.state().session.history_root_revision();
    let joined_bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();

    let joined = resolve(&mut h, &zone_copper_target).unwrap();
    assert_eq!(joined["pads"].as_array().unwrap().len(), 2);
    assert_eq!(joined["tracks"].as_array().unwrap().len(), 2);
    assert_eq!(
        joined["zones"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect::<std::collections::BTreeSet<_>>(),
        [zone_id.to_string(), bridge_id.to_string()].iter().map(String::as_str).collect()
    );
    assert_eq!(resolve(&mut h, &pad_a_target).unwrap(), joined);
    assert_eq!(resolve(&mut h, &json!({"kind":"copper","id":bridge_id})).unwrap(), joined);

    // Reset selection to an isolated pad first so live zone-UUID selection visibly replaces it.
    let isolated_pad = json!({"kind":"pad","footprint":fp_a,"pad":"1"});
    h.state_mut()
        .run_window_command(
            &ctx,
            "view.select_connectivity",
            &json!({"view":view_id.0,"expected_revision":joined_rev,"history_root_revision":joined_opening,"target":isolated_pad}),
        )
        .unwrap();
    assert!(crate::board_clipboard::selection(&h.state().views.active.board, h.state().session.project().unwrap()).is_empty());

    h.state_mut()
        .run_window_command(
            &ctx,
            "view.select_connectivity",
            &json!({"view":view_id.0,"expected_revision":joined_rev,"history_root_revision":joined_opening,"target":zone_copper_target}),
        )
        .unwrap();
    let selected = crate::board_clipboard::selection(&h.state().views.active.board, h.state().session.project().unwrap());
    assert_eq!(selected.tracks, std::collections::BTreeSet::from([track_a, track_b]));
    assert_eq!(selected.zones, std::collections::BTreeSet::from([zone_id, bridge_id]));
    assert_eq!(h.state().views.active.inspection.len(), 2);

    // Zone-edge right-click Select Connected Copper now succeeds too.
    h.state_mut()
        .run_window_command(
            &ctx,
            "view.select_connectivity",
            &json!({"view":view_id.0,"expected_revision":joined_rev,"history_root_revision":joined_opening,"target":isolated_pad}),
        )
        .unwrap();
    h.run();
    right_click(&mut h, zone_edge);
    click(&mut h, "Select Connected Copper");
    h.run();
    assert_eq!(h.state().message, None);
    let selected = crate::board_clipboard::selection(&h.state().views.active.board, h.state().session.project().unwrap());
    assert_eq!(selected.tracks, std::collections::BTreeSet::from([track_a, track_b]));
    assert_eq!(selected.zones, std::collections::BTreeSet::from([zone_id, bridge_id]));
    assert_eq!(h.state().views.active.inspection.len(), 2);
    assert_eq!(h.state().session.revision(), joined_rev);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), joined_bytes);
}

#[test]
fn automatic_fill_updates_real_canvas_and_ratsnest_without_an_authored_edit() {
    let mut h = board();
    let revision = h.state().session.revision();
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.run();
    let p = h.state().session.project().unwrap();
    let v = p.board_view(p.board_target().unwrap()).unwrap();
    let fill = v.filled_zones().unwrap().unwrap();
    assert!(fill.zones.iter().any(|z| z.islands.iter().any(|i| !i.mesh.triangles.is_empty())));
    assert!(v.ratsnest().unwrap().lines.is_empty());
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
    let cached = h.state().views.active.board.ratsnest_cache.as_ref().unwrap();
    assert!(cached.2.is_some());
}

/// Refilling through Layout replaces the derived fill without changing the saved design.
#[test]
fn board_ribbon_refills_without_dirtying_or_adding_undo() {
    let mut h = board();
    h.set_size(egui::vec2(1400., 780.));
    h.run();
    let revision = h.state().session.revision();
    let dirty = h.state().files.dirty(&h.state().session);
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let p = h.state().session.project().unwrap();
    let target = p.board_target().unwrap();
    let before = p.board_view(target).unwrap().filled_zones().unwrap().unwrap();
    click(&mut h, "Layout");
    let pour = "Fill zone outlines with copper";
    assert!(!h.get_by_label(pour).accesskit_node().is_disabled());
    // The click helper scrolls the Layout commands into view if they exceed the ribbon viewport.
    click(&mut h, pour);
    h.run();
    let after = h.state().session.project().unwrap().board_view(target).unwrap().filled_zones().unwrap().unwrap();
    assert!(!std::sync::Arc::ptr_eq(&before, &after));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().files.dirty(&h.state().session), dirty);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
}

#[test]
fn cancel_pour_dialog_retires_pending_material_and_allows_retry() {
    let mut h = board();
    h.run();
    let revision = h.state().session.revision();
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let target = h.state().session.project().unwrap().board_target().unwrap();
    for escape in [false, true] {
        h.state_mut().views.active.board.fills.pause_queue = true;
        h.key_press(Key::B);
        h.run_steps(2);
        assert!(matches!(h.state().dialog, crate::Dialog::CopperPour(_)));
        let _ = h.get_by_label("0 of 1 zones · 0:00 elapsed");
        h.input_mut().time = Some(h.ctx.input(|input| input.time) + 3.1);
        h.run();
        let _ = h.get_by_label("0 of 1 zones · 0:03 elapsed");
        if escape {
            h.key_press(Key::Escape);
            h.run();
        } else {
            click(&mut h, "Cancel");
        }
        assert!(matches!(h.state().dialog, crate::Dialog::None));
        h.state_mut().views.active.board.fills.pause_queue = false;
        h.run();
        let status = h.state().session.zone_fill_status(target).unwrap();
        assert_eq!(status["zone_fill"]["result"]["state"], "unfilled");
        assert_eq!(poured_triangles(&h), 0);
        assert_eq!(h.state().session.revision(), revision);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
        h.key_press(Key::B);
        h.run();
        assert!(poured_triangles(&h) > 0);
    }
}

/// The canvas is shared: drive it first from a native fill and then from the isolated worker's
/// actual encoded result, comparing its warning triangles, texture coordinates and legend.
#[test]
fn retained_connectivity_canvas_matches_on_native_and_worker_refill() {
    use pcbcraft_engine::board::fill::{IslandStatus, worker};
    let mut h = board();
    let project = h.state().session.project().unwrap();
    let target = project.board_target().unwrap();
    let zone = project.board_view(target).unwrap().zones()[0].clone();
    let front = zone.layers[0].to_string();
    let rect = |left, right, top, bottom| {
        [[left, top], [right, top], [right, bottom], [left, bottom]].map(|[x, y]: [i64; 2]| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 })
    };
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            pcbcraft_engine::board::zones::SET_ZONE,
            &json!({"zone":zone.id,"points":rect(-6,16,-7,9),"holes":[rect(2,3,-6,8),rect(6,7,-6,8)],"expected_revision":revision}),
        )
        .unwrap();
    let session = &h.state().session;
    let v = session.project().unwrap().board_view(target).unwrap();
    let native = v.fill_for_check().unwrap();
    let statuses = (0..3).map(|i| native.island_connectivity(0, i).unwrap()).collect::<Vec<_>>();
    for status in [IslandStatus::Connected, IslandStatus::Floating, IslandStatus::Split] {
        assert!(statuses.iter().any(|info| info.status == status && info.direct_pad == (status != IslandStatus::Floating)), "{statuses:?}");
    }
    let shown = |h: &Harness<'_, PcbApp>| {
        let canvas = h.get_by_label("PCB canvas").rect();
        let mut labels = Vec::new();
        let mut meshes = Vec::new();
        for shape in h.output().shapes.iter().filter(|shape| shape.clip_rect == canvas) {
            match &shape.shape {
                egui::Shape::Text(text) if matches!(text.galley.text(), "Floating copper" | "Split / unanchored") => {
                    labels.push(text.galley.text().to_owned())
                }
                egui::Shape::Mesh(mesh)
                    if mesh.texture_id != egui::TextureId::default() && mesh.vertices.iter().any(|v| v.uv.x.abs() > 2. || v.uv.y.abs() > 2.) =>
                {
                    meshes.push(mesh.clone())
                }
                _ => {}
            }
        }
        (labels, meshes)
    };
    h.run();
    let native_canvas = shown(&h);
    assert_eq!(native_canvas.0, ["Floating copper", "Split / unanchored"]);
    assert_eq!(native_canvas.1.len(), 2);
    assert_ne!(native_canvas.1[0].texture_id, native_canvas.1[1].texture_id);
    // No rectangular warning masks: the warning mesh must use exactly the original
    // retained triangles, including the holes around foreign pads.
    let warned = native.zones[0].islands.iter().zip(&statuses).filter(|(_, info)| info.status != IslandStatus::Connected);
    for ((island, _), painted) in warned.zip(&native_canvas.1) {
        assert_eq!(painted.vertices.len(), island.mesh.vertices_nm.len());
        assert!(painted.indices.iter().eq(island.mesh.triangles.iter().flatten()));
    }
    h.run();
    assert_eq!(shown(&h), native_canvas);
    let mut job = h.state().session.prepare_zone_fill(target, true).unwrap();
    let response = worker::execute(&job.worker_request().unwrap());
    job.accept_worker_response(&response).unwrap().unwrap();
    h.run();
    assert_eq!(shown(&h), native_canvas);
    h.state_mut().views.active.camera.set_mirrored(true);
    h.run();
    let mirrored = shown(&h);
    assert_eq!(mirrored.0, native_canvas.0);
    assert_ne!(mirrored.1, native_canvas.1);
    h.state_mut().views.active.board.hidden_layers.insert(front.clone());
    h.run();
    assert_eq!(shown(&h), (vec![], vec![]));
    h.state_mut().views.active.board.hidden_layers.remove(&front);
    h.state_mut().session.execute(pcbcraft_engine::UNFILL_ZONES, &json!({})).unwrap();
    h.run();
    assert_eq!(shown(&h), (vec![], vec![]));
}

/// The legend names the warning patterns where no panel hides it: beside the Browser card that
/// covers the top left of the canvas by default, and still on the canvas with the card closed.
#[test]
fn the_pour_warning_legend_stays_clear_of_the_panels() {
    let mut h = board();
    let (zone, revision) = {
        let project = h.state().session.project().unwrap();
        (project.board_view(project.board_target().unwrap()).unwrap().zones()[0].id, h.state().session.revision())
    };
    let hole =
        |left: i64, right: i64| [[left, -6], [right, -6], [right, 8], [left, 8]].map(|[x, y]| json!({"x_nm":x * 1_000_000,"y_nm":y * 1_000_000}));
    let points = [[-6, -7], [16, -7], [16, 9], [-6, 9]].map(|[x, y]: [i64; 2]| json!({"x_nm":x * 1_000_000,"y_nm":y * 1_000_000}));
    h.state_mut()
        .session
        .apply(
            pcbcraft_engine::board::zones::SET_ZONE,
            &json!({"zone":zone,"points":points,"holes":[hole(2, 3), hole(6, 7)],"expected_revision":revision}),
        )
        .unwrap();
    for browser in [true, false] {
        h.state_mut().browser.open = browser;
        h.run();
        let canvas = h.get_by_label("PCB canvas").rect();
        let labels: Vec<_> = h
            .output()
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if matches!(text.galley.text(), "Floating copper" | "Split / unanchored") => {
                    Some(text.visual_bounding_rect())
                }
                _ => None,
            })
            .collect();
        assert_eq!(labels.len(), 2, "browser {browser}");
        let cards = &h.state().views.active.canvas_cards;
        assert!(!browser || cards.iter().any(|card| card.contains(canvas.left_top() + egui::vec2(60., 40.))), "the Browser card is open: {cards:?}");
        for label in labels {
            assert!(canvas.contains_rect(label), "browser {browser}: {label:?} is on the canvas {canvas:?}");
            assert!(cards.iter().all(|card| !card.intersects(label)), "browser {browser}: {label:?} is clear of {cards:?}");
        }
    }
}

/// CPU layout rendering (`pcb.render_layout`) must repeat both floating and split warning patterns
/// even on islands several 16-pixel tiles above and left of canvas center (negative UVs).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn retained_connectivity_offscreen_render_repeats_both_warning_patterns_at_negative_uvs() {
    use pcbcraft_engine::board::fill::IslandStatus;

    let mut h = board();
    let project = h.state().session.project().unwrap();
    let target = project.board_target().unwrap();
    let zone = project.board_view(target).unwrap().zones()[0].clone();
    let front = zone.layers[0];
    let rect = |left, right, top, bottom| {
        [[left, top], [right, top], [right, bottom], [left, bottom]].map(|[x, y]: [i64; 2]| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 })
    };
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            pcbcraft_engine::board::zones::SET_ZONE,
            &json!({"zone":zone.id,"points":rect(-6,16,-7,9),"holes":[rect(2,3,-6,8),rect(6,7,-6,8)],"expected_revision":revision}),
        )
        .unwrap();
    let project = h.state().session.project().unwrap();
    let view = project.board_view(target).unwrap();
    let fill = view.fill_for_check().unwrap();

    // Frame a 16 mm × 12 mm window at 640 × 480 px (40 px/mm) so the entire warning island lies
    // above and left of canvas centre (320, 240) — all negative UVs — and its clear interior
    // patch lands at [56..104] × [96..144] (below the legend, U in [-16.5, -13.5], V in [-9, -6]).
    let close = |a: [u8; 4], b: [u8; 4]| a.into_iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 1);
    let inspect_patch = |status: IslandStatus| {
        let index = (0..fill.zones[0].islands.len()).find(|&i| fill.island_connectivity(0, i).unwrap().status == status).unwrap();
        let island = &fill.zones[0].islands[index];
        let [min_x, _, _, max_y] = island.region.bounds_nm().unwrap();
        let (min_x, max_y) = (min_x.round() as i64, max_y.round() as i64);
        // Verify the sampled interior box stays strictly inside the copper island (well away from pads at y = 0).
        for (dx, dy) in [(700_000, -2_300_000), (2_300_000, -2_300_000), (700_000, -700_000), (2_300_000, -700_000)] {
            assert_eq!(island.region.contains([min_x + dx, max_y + dy]).unwrap(), Some(true), "{status:?}");
        }
        let region = [Point { x_nm: min_x - 500_000, y_nm: max_y - 4_500_000 }, Point { x_nm: min_x + 15_500_000, y_nm: max_y + 7_500_000 }];
        let layout = crate::layout_snapshot::LayoutView { region: Some(region), layers: Some(vec![front]), bottom: false, dark: true };
        let snapshot = crate::layout_snapshot::render_layout(view, &layout, [640, 480]).unwrap();
        // Sample a 48 × 48 px (3 × 3 tile) block inside the patch at [56..104] × [96..144].
        let mut tile = Vec::with_capacity(16 * 16);
        for dy in 0..16_u32 {
            for dx in 0..16_u32 {
                let base = snapshot.image.pixel(56 + dx, 96 + dy).unwrap();
                for (rx, ry, axis) in [
                    (72 + dx, 96 + dy, "horizontal"),
                    (88 + dx, 96 + dy, "2nd horizontal"),
                    (56 + dx, 112 + dy, "vertical"),
                    (56 + dx, 128 + dy, "2nd vertical"),
                ] {
                    let other = snapshot.image.pixel(rx, ry).unwrap();
                    assert!(close(base, other), "{status:?} {axis} repeat at ({dx},{dy}): {base:?} vs {other:?}");
                }
                tile.push(base);
            }
        }
        let distinct: std::collections::BTreeSet<[u8; 4]> = tile.iter().copied().collect();
        assert!(distinct.len() >= 2, "{status:?} collapsed to a flat tint: {distinct:?}");
        let luma = |px: [u8; 4]| u32::from(px[0]) + u32::from(px[1]) + u32::from(px[2]);
        let darkest = tile.iter().copied().map(luma).min().unwrap();
        let marked = tile.iter().copied().filter(|&px| luma(px) > darkest + 30).count();
        assert!(marked > 0 && marked < tile.len(), "{status:?} marked count {marked}");
        (tile, marked)
    };

    let (floating_tile, floating_marked) = inspect_patch(IslandStatus::Floating);
    let (split_tile, split_marked) = inspect_patch(IslandStatus::Split);
    // Crosshatch marks both diagonals (~87/256 texels) while stripes mark one diagonal (~48/256 texels).
    assert!(floating_marked > split_marked + 20, "floating={floating_marked}, split={split_marked}");
    assert_ne!(floating_tile, split_tile);
}

/// Count the actual canvas fill triangles, independently from pads, traces and chrome.
fn poured_triangles(h: &Harness<'_, PcbApp>) -> usize {
    let canvas = h.get_by_label("PCB canvas").rect();
    let project = h.state().session.project().unwrap();
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let layer = view.layers().into_iter().find(|layer| layer.id == view.zones()[0].layers[0]).unwrap();
    let ink = h.state().board_appearance.color(view, &layer).gamma_multiply(0.32);
    h.output()
        .shapes
        .iter()
        .filter(|shape| shape.clip_rect == canvas)
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Mesh(mesh) if mesh.vertices.iter().all(|vertex| vertex.color == ink) => Some(mesh.indices.len() / 3),
            _ => None,
        })
        .sum()
}

/// Real menu actions remove physical copper/airwire proofs and restore it, keeping outlines,
/// layer visibility, native bytes and authored history. Pending automatic work cannot repour.
#[test]
fn ribbon_pour_and_remove_change_physical_copper_without_deleting_zones() {
    for (width, theme) in [(1400., crate::preferences::ThemeChoice::Dark), (760., crate::preferences::ThemeChoice::Light)] {
        let mut h = board();
        h.set_size(egui::vec2(width, 750.));
        h.state_mut().preferences.theme = theme;
        h.run();
        let revision = h.state().session.revision();
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let hidden = h.state().views.active.board.hidden_layers.clone();
        assert!(poured_triangles(&h) > 0);
        click(&mut h, "Layout");
        click_ribbon(&mut h, "Remove poured copper and keep zone outlines", "Board", "Remove pours");
        assert_eq!(poured_triangles(&h), 0);
        let project = h.state().session.project().unwrap();
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        assert_eq!(view.zones().len(), 1);
        assert!(!view.ratsnest().unwrap().lines.is_empty());
        assert!(!view.zone_fill_enabled());
        assert_eq!(h.state().views.active.board.hidden_layers, hidden);
        assert!(!ribbon_enabled(&mut h, "Remove poured copper and keep zone outlines", "Board", "Remove pours"));
        assert!(ribbon_enabled(&mut h, "Fill zone outlines with copper", "Board", "Pour copper"));
        click_ribbon(&mut h, "Fill zone outlines with copper", "Board", "Pour copper");
        assert!(poured_triangles(&h) > 0);
        let project = h.state().session.project().unwrap();
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        assert!(view.ratsnest().unwrap().lines.is_empty());
        assert_eq!(h.state().session.revision(), revision);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Keyboard and live MCP take the same board-wide derived command path as the ribbon.
#[test]
fn pour_shortcuts_and_live_commands_share_removal_and_resume() {
    let mut h = board();
    h.run();
    let revision = h.state().session.revision();
    h.key_press_modifiers(Modifiers::COMMAND, Key::B);
    h.run();
    assert_eq!(poured_triangles(&h), 0);
    h.key_press(Key::B);
    h.run();
    assert!(poured_triangles(&h) > 0);
    let ctx = h.ctx.clone();
    let remove = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::UNFILL_ZONES,"params":{},"inspect":false}});
    let answer = pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx }, &remove).unwrap();
    assert_eq!(answer["zone_fill"]["result"]["state"], "unfilled");
    h.run();
    assert_eq!(poured_triangles(&h), 0);
    let pour = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::REFILL_ZONES,"params":{},"inspect":false}});
    let answer = pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx }, &pour).unwrap();
    assert_eq!(answer["zone_fill"]["result"]["state"], "pending");
    h.run();
    assert!(poured_triangles(&h) > 0);
    assert_eq!(h.state().session.revision(), revision);
}
