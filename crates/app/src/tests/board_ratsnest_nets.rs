//! Hiding one net's airwires is a per-view display choice keyed by the persistent net.
use super::board_ratsnest::airwires;
use super::*;
use pcbcraft_engine::{
    CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_FOOTPRINT, PLACE_SYMBOL,
    board::update::INITIALIZE_BASELINE,
    persistence::{Documents, encode_documents},
    schematic::Point,
};
use uuid::Uuid;

/// Four resistors on an accepted board, R1.1–R2.1 (net NA) and R3.1–R4.1 (net NB) joined on
/// separate rows and named by local labels, open in PCB Layout: two persistent nets with one
/// airwire each. Returns the symbol IDs in order.
pub(crate) fn two_nets<'a>() -> (Harness<'a, PcbApp>, Vec<String>) {
    two_nets_with(true, false)
}

/// [`two_nets`], optionally without board copper setup (so pads resolve no copper layers while
/// accepted nets and airwires remain) and optionally with an extra unmapped 5th footprint placed
/// in clear board space before baseline initialization.
fn two_nets_with<'a>(copper_setup: bool, extra_unmapped: bool) -> (Harness<'a, PcbApp>, Vec<String>) {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let mut symbols = Vec::new();
    for (x_nm, y_nm) in [(0, 0), (10_000_000, 0), (0, 20_000_000), (10_000_000, 20_000_000)] {
        let revision = h.state().session.revision();
        h.state_mut().run(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":x_nm,"y_nm":y_nm,"expected_revision":revision}));
        let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
        symbols.push(symbol.clone());
        let revision = h.state().session.revision();
        h.state_mut().run(
            PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"2","2":"1"},"x_nm":x_nm,"y_nm":y_nm / 2,"expected_revision":revision}),
        );
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
    }
    if extra_unmapped {
        let revision = h.state().session.revision();
        h.state_mut().run(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":30_000_000,"y_nm":0,"expected_revision":revision}));
        let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
        symbols.push(symbol.clone());
        let revision = h.state().session.revision();
        h.state_mut().run(
            PLACE_FOOTPRINT,
            &json!({
                "symbol": symbol,
                "definition": "resistor-0402",
                "mapping": {"1": "2", "2": "1"},
                "x_nm": 0,
                "y_nm": 15_000_000,
                "expected_revision": revision,
            }),
        );
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
    }
    for (from, to) in [(0, 1), (2, 3)] {
        let revision = h.state().session.revision();
        h.state_mut().run(
            CONNECT_PINS,
            &json!({"from":{"symbol":symbols[from],"terminal":"1"},"to":{"symbol":symbols[to],"terminal":"1"},"expected_revision":revision}),
        );
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
    }
    // Name each net with a local label on its first pin and promote it to a persistent net record.
    for (symbol, name) in [(&symbols[0], "NA"), (&symbols[2], "NB")] {
        let terminal = pcbcraft_engine::schematic::Terminal::parse(&json!({"symbol":symbol,"terminal":"1"})).unwrap();
        let at = h.state().session.project().unwrap().terminal_position(terminal).unwrap();
        let revision = h.state().session.revision();
        h.state_mut()
            .run(pcbcraft_engine::net_labels::ADD, &json!({"name":name,"style":"local","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":revision}));
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::nets::PROMOTE, &json!({"anchor":{"symbol":symbol,"terminal":"1"},"expected_revision":revision}));
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
    }
    if copper_setup {
        let revision = h.state().session.revision();
        h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}));
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
    }
    let revision = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BASELINE, &json!({"expected_revision":revision}));
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();
    (h, symbols)
}

/// Each accepted airwire's persistent net, accepted name and first pad center, resolved through
/// the active view's copper presentation the way the canvas filter resolves them.
pub(crate) fn ratsnest_nets(h: &mut Harness<'_, PcbApp>) -> Vec<(Uuid, String, Point)> {
    let app = h.state_mut();
    let project = app.session.snapshot().unwrap();
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    let input = app.views.active.input(&app.session);
    let connectivity = app.views.active.board.copper_connectivity(board, input, true).unwrap();
    board
        .ratsnest()
        .unwrap()
        .lines
        .iter()
        .map(|line| {
            let (net, membership) = connectivity.airwire_identity(line).expect("every fixture airwire resolves to a persistent net");
            (net, board.net_membership_name(membership).unwrap(), line.from.position)
        })
        .collect()
}

/// How many persistent nets have pads on the board: the Net Inspector's row count.
fn board_net_count(h: &mut Harness<'_, PcbApp>) -> usize {
    let app = h.state_mut();
    let project = app.session.snapshot().unwrap();
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    let input = app.views.active.input(&app.session);
    app.views.active.board.copper_connectivity(board, input, true).unwrap().board_nets().len()
}

/// The same bytes, revision and dirty state as `before`: the filter never edits the project.
fn unchanged(h: &Harness<'_, PcbApp>, before: &(u64, bool, Documents)) {
    assert_eq!(h.state().session.revision(), before.0);
    assert_eq!(h.state().files.dirty(&h.state().session), before.1);
    assert_eq!(&encode_documents(h.state().session.snapshot().unwrap()).unwrap(), &before.2);
}

/// Capture what [`unchanged`] compares.
fn document(h: &Harness<'_, PcbApp>) -> (u64, bool, Documents) {
    (h.state().session.revision(), h.state().files.dirty(&h.state().session), encode_documents(h.state().session.snapshot().unwrap()).unwrap())
}

/// The Net Inspector lists the board's nets in PCB Layout. Its eye toggle hides one net's
/// airwires and keeps the other's; the header counts hidden nets and Show all brings them back.
/// The status bar keeps the full airwire count, and the project is never edited.
#[test]
fn net_inspector_eye_hides_one_nets_airwires_only() {
    let (mut h, _) = two_nets();
    let nets = ratsnest_nets(&mut h);
    assert_eq!(nets.len(), 2);
    assert_ne!(nets[0].0, nets[1].0);
    assert_eq!(airwires(&h).len(), 2);
    let total = board_net_count(&mut h);
    assert!(total >= 2);
    let before = document(&h);
    click(&mut h, "View");
    click(&mut h, "Toggle Net Inspector");
    for (_, name, _) in &nets {
        h.get_by_label(&format!("Net {name}"));
    }
    assert!(h.query_by_label("Show all ratsnest").is_none());

    h.get_by_label(&format!("Show ratsnest for {}", nets[0].1)).click();
    h.run();
    assert!(h.state().views.active.board.ratsnest_nets.hides(Some(nets[0].0)));
    assert!(!h.state().views.active.board.ratsnest_nets.hides(Some(nets[1].0)));
    let canvas = h.get_by_label("PCB canvas").rect();
    let camera = &h.state().views.active.camera;
    let kept = camera.screen(nets[1].2, canvas);
    let drawn = airwires(&h);
    assert_eq!(drawn.len(), 1);
    assert!(drawn[0].contains(&kept), "the other net's airwire stays: {drawn:?} {kept:?}");
    h.get_by_label(&format!("Ratsnest hidden for 1 of {total} nets"));
    assert!(
        h.query_by_label_contains("· 2 airwires · 1 hidden").is_some(),
        "a hidden airwire still counts as unrouted, and the status says the view hides it"
    );

    h.get_by_label(&format!("Show ratsnest for {}", nets[1].1)).click();
    h.run();
    assert!(airwires(&h).is_empty());
    h.get_by_label(&format!("Ratsnest hidden for 2 of {total} nets"));
    click(&mut h, "Show all ratsnest");
    assert_eq!(airwires(&h).len(), 2);
    assert!(h.state().views.active.board.ratsnest_nets.is_default());
    unchanged(&h, &before);
}

/// The board context menu over a pad offers hide, show only and show all for that pad's net,
/// through the same filter as the Net Inspector.
#[test]
fn board_context_menu_hides_shows_only_and_restores_a_nets_airwires() {
    let (mut h, _) = two_nets();
    let nets = ratsnest_nets(&mut h);
    let before = document(&h);
    let pad = |h: &Harness<'_, PcbApp>, at: Point| h.state().views.active.camera.screen(at, h.get_by_label("PCB canvas").rect());
    let (net, name, at) = nets[0].clone();

    let screen = pad(&h, at);
    super::tool_modes::right_click(&mut h, screen);
    click(&mut h, &format!("Hide ratsnest for {name}"));
    assert!(h.state().views.active.board.ratsnest_nets.hides(Some(net)));
    assert_eq!(airwires(&h).len(), 1);

    // The pad still names its hidden net, now offering to show it again.
    let screen = pad(&h, at);
    super::tool_modes::right_click(&mut h, screen);
    h.get_by_label(&format!("Show ratsnest for {name}"));
    click(&mut h, &format!("Show only ratsnest for {name}"));
    assert!(h.state().views.active.board.ratsnest_nets.only());
    assert!(!h.state().views.active.board.ratsnest_nets.hides(Some(net)));
    assert!(h.state().views.active.board.ratsnest_nets.hides(Some(nets[1].0)));
    assert_eq!(airwires(&h).len(), 1);

    let screen = pad(&h, at);
    super::tool_modes::right_click(&mut h, screen);
    click(&mut h, "Show all ratsnest");
    assert!(h.state().views.active.board.ratsnest_nets.is_default());
    assert_eq!(airwires(&h).len(), 2);
    unchanged(&h, &before);
}

/// `view.set_ratsnest_net` uses the same filter. It is saved with the view, stays with the
/// persistent net when the schematic renames it, and each split pane keeps its own choice.
/// Bad requests fail without changing the filter.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn ratsnest_net_command_is_per_view_saved_and_survives_a_rename() {
    use pcbcraft_engine::net_labels;
    let (mut h, _) = two_nets();
    let nets = ratsnest_nets(&mut h);
    let (a, b) = (nets[0].0, nets[1].0);
    let before = document(&h);
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    let set = |h: &mut Harness<'_, PcbApp>, params: Value| {
        let result = h.state_mut().run_window_command(&ctx, "view.set_ratsnest_net", &params);
        h.run();
        result
    };
    set(&mut h, json!({"view":view,"action":"hide","net":a})).unwrap();
    assert_eq!(airwires(&h).len(), 1);
    let inspected = crate::window_commands::inspect_editor(h.state());
    let entry = inspected["views"].as_array().unwrap().iter().find(|entry| entry["id"] == view).unwrap().clone();
    assert_eq!(entry["board"]["ratsnest_nets"], json!({"only":false,"nets":[a]}));

    let filter = h.state().views.active.board.ratsnest_nets.clone();
    for params in [
        json!({"view":view,"action":"hide","net":Uuid::nil()}),
        json!({"view":view,"action":"only"}),
        json!({"view":view,"action":"all","net":b}),
        json!({"view":999,"action":"hide","net":b}),
    ] {
        assert!(set(&mut h, params.clone()).is_err(), "{params}");
        assert_eq!(h.state().views.active.board.ratsnest_nets, filter, "{params}");
    }

    let saved = h.state().views.active.saved_state(&h.state().session).unwrap();
    let mut restored = crate::editor_view::EditorView::from_state(ViewId(99), &saved, &h.state().session);
    restored.sync(&h.state().session);
    assert_eq!(restored.board.ratsnest_nets, filter);

    // Rename both nets' labels on the schematic; the hidden one keeps its persistent ID and filter.
    for name in ["SIG_A", "SIG_B"] {
        let project = h.state().session.project().unwrap();
        let old = if name == "SIG_A" { "NA" } else { "NB" };
        let label = project.net_labels().iter().find(|label| label.name == old).unwrap().clone();
        let revision = h.state().session.revision();
        h.state_mut().run(
            net_labels::SET,
            &json!({"id":label.object_id(),"name":name,"style":"local","x_nm":label.at.x_nm,"y_nm":label.at.y_nm,"rotation":label.rotation,"expected_revision":revision}),
        );
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
    }
    h.run();
    let names: Vec<_> = {
        let graph = h.state().session.project().unwrap().connectivity();
        (0..graph.nets.len()).map(|index| graph.net_name(index)).collect()
    };
    assert!(names.iter().any(|name| name == "SIG_A") && names.iter().any(|name| name == "SIG_B"), "{names:?}");
    let renamed: Vec<_> = ratsnest_nets(&mut h).into_iter().map(|(net, _, _)| net).collect();
    assert_eq!(renamed, vec![a, b], "a schematic rename keeps the persistent nets");
    assert!(h.state().views.active.board.ratsnest_nets.hides(Some(a)));
    assert_eq!(airwires(&h).len(), 1);

    // A second PCB pane starts from its own filter and changes independently.
    click(&mut h, "Choose workspace");
    click(&mut h, "Open PCB Layout beside current view");
    let ids: Vec<u64> = crate::window_commands::inspect_editor(h.state())["views"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["workspace"] == "board")
        .map(|entry| entry["id"].as_u64().unwrap())
        .collect();
    assert_eq!(ids.len(), 2);
    let other = ids.into_iter().find(|id| *id != view).unwrap();
    set(&mut h, json!({"view":other,"action":"only","net":b})).unwrap();
    let filter_of = |h: &Harness<'_, PcbApp>, id: u64| h.state().views.view(ViewId(id)).unwrap().board.ratsnest_nets.clone();
    assert!(filter_of(&h, other).only());
    assert!(!filter_of(&h, view).only());
    assert!(filter_of(&h, view).hides(Some(a)) && !filter_of(&h, view).hides(Some(b)));
    set(&mut h, json!({"view":view,"action":"all"})).unwrap();
    assert!(filter_of(&h, view).is_default());
    assert!(filter_of(&h, other).hides(Some(a)));
    assert_eq!(h.state().session.revision(), before.0 + 2, "only the two schematic labels edited the project");
}

/// A short clears the identity of the copper islands it joins, but each pad keeps its own
/// accepted persistent net: airwires still resolve for the filter, the Net Inspector still lists
/// both nets with the same pad counts, and net colors still leave the conflicting copper unnamed.
#[test]
fn shorted_copper_keeps_each_pads_net_for_airwires_and_rows() {
    let (mut h, _) = two_nets();
    let nets = ratsnest_nets(&mut h);
    let app = h.state_mut();
    let project = app.session.snapshot().unwrap();
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    let input = app.views.active.input(&app.session);
    let accepted = app.views.active.board.copper_connectivity(board, input, true).unwrap();
    assert!(!accepted.pad_nets.is_empty(), "the presentation reports each pad's own net");
    // Every island unidentified, as the engine leaves copper that joins two nets.
    let shorted = crate::board_appearance::Connectivity {
        copper: accepted.copper.clone(),
        names_pending: accepted.names_pending,
        nets: accepted.nets.clone(),
        zone_nets: accepted.zone_nets.clone(),
        net_ids: vec![None; accepted.net_ids.len()],
        net_memberships: vec![None; accepted.net_memberships.len()],
        pad_nets: accepted.pad_nets.clone(),
    };
    let resolved: Vec<_> = board.ratsnest().unwrap().lines.iter().map(|line| shorted.airwire_net(line)).collect();
    assert_eq!(resolved, nets.iter().map(|(net, _, _)| Some(*net)).collect::<Vec<_>>());
    let rows = shorted.board_nets();
    assert_eq!(rows, accepted.board_nets());
    assert!(nets.iter().all(|(net, _, _)| rows.contains_key(net)), "{rows:?}");
    for (footprint, number) in shorted.copper.pads.keys() {
        assert_eq!(shorted.pad_net(footprint, number), None, "conflicting copper stays unnamed for net colors");
    }
}

/// A selected reference's airwires stay drawn while the filter hides their net and the
/// Ratsnest overlay is off, so a right click on one still offers that net's rows.
#[test]
fn a_selected_references_hidden_airwire_can_still_be_picked() {
    let (mut h, _) = two_nets();
    let nets = ratsnest_nets(&mut h);
    let (net, name, _) = nets[0].clone();
    let line = {
        let project = h.state().session.snapshot().unwrap();
        project.board_view(project.board_target().unwrap()).unwrap().ratsnest().unwrap().lines[0].clone()
    };
    let before = document(&h);
    let board = &mut h.state_mut().views.active.board;
    board.ratsnest_nets.apply(crate::editor_view::RatsnestChange::Hide(net)).unwrap();
    board.set_ratsnest_visibility(false);
    board.reference.selected = Some(line.from.footprint.clone());
    h.run();
    let canvas = h.get_by_label("PCB canvas").rect();
    let camera = &h.state().views.active.camera;
    let middle = camera.screen(line.from.position, canvas).lerp(camera.screen(line.to.position, canvas), 0.5);
    super::tool_modes::right_click(&mut h, middle);
    click(&mut h, &format!("Show ratsnest for {name}"));
    assert!(!h.state().views.active.board.ratsnest_nets.hides(Some(net)));
    unchanged(&h, &before);
}

/// Reaching the filter's cap reports an error that Show all ratsnest resolves; the successful
/// Show all clears it from the status bar.
#[test]
fn show_all_clears_the_ratsnest_filter_cap_error() {
    let (mut h, _) = two_nets();
    let nets = ratsnest_nets(&mut h);
    for index in 0..crate::editor_view::MAX_RATSNEST_NETS as u128 {
        h.state_mut().views.active.board.ratsnest_nets.apply(crate::editor_view::RatsnestChange::Hide(Uuid::from_u128(index + 10))).unwrap();
    }
    click(&mut h, "View");
    click(&mut h, "Toggle Net Inspector");
    h.get_by_label(&format!("Show ratsnest for {}", nets[0].1)).click();
    h.run();
    assert!(h.state().message.as_deref().is_some_and(|message| message.contains("Show all ratsnest")), "{:?}", h.state().message);
    click(&mut h, "Show all ratsnest");
    assert!(h.state().views.active.board.ratsnest_nets.is_default());
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
}

/// The board context menu's Show all ratsnest clears the cap error the same way, since it goes
/// through the same filter change as the Net Inspector.
#[test]
fn canvas_show_all_clears_the_ratsnest_filter_cap_error() {
    let (mut h, _) = two_nets();
    let nets = ratsnest_nets(&mut h);
    for index in 0..crate::editor_view::MAX_RATSNEST_NETS as u128 {
        h.state_mut().views.active.board.ratsnest_nets.apply(crate::editor_view::RatsnestChange::Hide(Uuid::from_u128(index + 10))).unwrap();
    }
    let (_, name, at) = nets[0].clone();
    let pad = |h: &Harness<'_, PcbApp>| h.state().views.active.camera.screen(at, h.get_by_label("PCB canvas").rect());
    let screen = pad(&h);
    super::tool_modes::right_click(&mut h, screen);
    click(&mut h, &format!("Hide ratsnest for {name}"));
    assert!(h.state().message.as_deref().is_some_and(|message| message.contains("Show all ratsnest")), "{:?}", h.state().message);
    let screen = pad(&h);
    super::tool_modes::right_click(&mut h, screen);
    click(&mut h, "Show all ratsnest");
    assert!(h.state().views.active.board.ratsnest_nets.is_default());
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
}

/// In PCB Layout, Nets lists a board's nets, so it is disabled until the project has a board;
/// the schematic keeps it available.
#[test]
fn nets_needs_a_board_in_pcb_layout() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().start_new_project();
    h.run();
    assert!(h.state().session.project().unwrap().board_target().is_none());
    click(&mut h, "View");
    assert!(!h.get_by_label("Toggle Net Inspector").accesskit_node().is_disabled());
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    assert_eq!(h.state().views.active.workspace, Workspace::Board);
    click(&mut h, "View");
    assert!(h.get_by_label("Toggle Net Inspector").accesskit_node().is_disabled());
}

/// Pads without copper lands (no board copper setup) still carry their accepted nets, so the
/// Net Inspector lists both nets and every airwire resolves to its persistent net.
#[test]
fn nets_without_copper_setup_still_list_and_resolve() {
    let (mut h, _) = two_nets_with(false, false);
    assert_eq!(board_net_count(&mut h), 2);
    let names: std::collections::BTreeSet<_> = ratsnest_nets(&mut h).into_iter().map(|(_, name, _)| name).collect();
    assert_eq!(names, ["NA".to_owned(), "NB".to_owned()].into());
}

/// Two PCB panes of one board keep their own per-net ratsnest filters across the presentation
/// refreshes that follow a project edit and a refill, on a board whose copper zone spans both
/// copper layers. Each pane keeps drawing only the airwires its own filter allows.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn split_panes_keep_their_ratsnest_filters_across_multilayer_zone_refreshes() {
    use pcbcraft_engine::{
        ADD_DRAWING,
        board::{
            setup::{LayerPurpose, Side},
            zones::ADD_ZONE,
        },
    };
    let (mut h, _) = two_nets();
    let nets = ratsnest_nets(&mut h);
    let net = |name: &str| nets.iter().find(|(_, net, _)| net == name).cloned().unwrap();
    let ((na, _, na_pad), (_, _, nb_pad)) = (net("NA"), net("NB"));
    let ctx = h.ctx.clone();
    click(&mut h, "Choose workspace");
    click(&mut h, "Open PCB Layout beside current view");
    let panes: Vec<u64> = crate::window_commands::inspect_editor(h.state())["views"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["workspace"] == "board")
        .map(|entry| entry["id"].as_u64().unwrap())
        .collect();
    assert_eq!(panes.len(), 2);
    let (first, second) = (panes[0], panes[1]);
    let window = |h: &mut Harness<'_, PcbApp>, id: &str, params: Value| {
        h.state_mut().run_window_command(&ctx, id, &params).unwrap();
        h.run();
    };
    for pane in [first, second] {
        window(&mut h, "view.fit", json!({"view":pane}));
    }
    window(&mut h, "view.set_ratsnest_net", json!({"view":first,"action":"hide","net":na}));
    window(&mut h, "view.set_ratsnest_net", json!({"view":second,"action":"only","net":na}));
    let filter_of = |h: &Harness<'_, PcbApp>, pane: u64| h.state().views.view(ViewId(pane)).unwrap().board.ratsnest_nets.clone();
    let filters = (filter_of(&h, first), filter_of(&h, second));

    // Each pane draws exactly the one airwire its own filter allows, at that pane's camera.
    let check = |h: &Harness<'_, PcbApp>, stage: &str| {
        assert_eq!((filter_of(h, first), filter_of(h, second)), filters, "{stage}: each pane keeps its filter");
        for (pane, kept) in [(first, nb_pad), (second, na_pad)] {
            let canvas = h.get_by_label(&format!("PCB canvas {}", pane + 1)).rect();
            let drawn: Vec<_> = h
                .output()
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::LineSegment { points, stroke }
                        if shape.clip_rect == canvas
                            && stroke.width == 1.
                            && stroke.color == pcbcraft_chrome::canvas_scheme::active().ratsnest.gamma_multiply(0.55) =>
                    {
                        Some(*points)
                    }
                    _ => None,
                })
                .collect();
            let at = h.state().views.view(ViewId(pane)).unwrap().camera.screen(kept, canvas);
            assert_eq!(drawn.len(), 1, "{stage}: pane {pane} draws one airwire: {drawn:?}");
            assert!(drawn[0].contains(&at), "{stage}: pane {pane} draws its own net's airwire: {drawn:?} {at:?}");
        }
    };
    check(&h, "before");

    // A board outline and a copper zone on both copper layers, away from the pads: two edits whose
    // presentation rebuild runs over a multi-layer zone and its automatic fill.
    let (front, back, outline, target) = {
        let project = h.state().session.project().unwrap();
        let board = project.board_view(project.board_target().unwrap()).unwrap();
        let copper = |side: Side| board.layers().iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(side)).unwrap().id;
        (
            copper(Side::Front),
            copper(Side::Back),
            board.layers().iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id,
            project.board_target().unwrap(),
        )
    };
    let edit = |h: &mut Harness<'_, PcbApp>, id: &str, mut params: Value| {
        params["expected_revision"] = json!(h.state().session.revision());
        h.state_mut().run(id, &params);
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
    };
    let rectangle = |[x0, y0, x1, y1]: [i64; 4]| [[x0, y0], [x1, y0], [x1, y1], [x0, y1]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    edit(&mut h, ADD_DRAWING, json!({"layer":outline,"points":rectangle([-4_000_000, -4_000_000, 34_000_000, 14_000_000]),"closed":true}));
    edit(&mut h, ADD_ZONE, json!({"net":na,"layers":[front, back],"points":rectangle([20_000_000, -2_000_000, 30_000_000, 12_000_000])}));
    h.run();
    h.run();
    let fill = |h: &Harness<'_, PcbApp>| {
        let project = h.state().session.project().unwrap();
        let board = project.board_view(target).unwrap();
        assert_eq!(board.zones().len(), 1);
        assert_eq!(board.zones()[0].layers.len(), 2, "the zone spans both copper layers");
        board.filled_zones().expect("the zone has a fill").expect("the fill succeeds")
    };
    let filled = fill(&h);
    check(&h, "after the zone edit");

    // Refilling replaces the derived fill without an edit; both panes rebuild their presentation.
    click(&mut h, "Layout");
    click(&mut h, "Fill zone outlines with copper");
    h.run();
    assert!(!std::sync::Arc::ptr_eq(&filled, &fill(&h)), "the refill publishes a new fill");
    check(&h, "after the refill");
}

/// Extract painted airwire segments with a specific resolved stroke colour from the active PCB canvas.
fn airwires_with_color(h: &Harness<'_, PcbApp>, custom: Option<egui::Color32>) -> Vec<[egui::Pos2; 2]> {
    airwire_strokes(h, pcbcraft_chrome::board::airwire_color(custom))
}

/// Extract 1-pt line segments painted inside the PCB canvas clip rect whose exact stroke colour
/// matches `expected`, distinguishing emphasized airwires from dimmed context-layer strokes.
fn airwire_strokes(h: &Harness<'_, PcbApp>, expected: egui::Color32) -> Vec<[egui::Pos2; 2]> {
    let canvas = h.get_by_label("PCB canvas").rect();
    h.output()
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::LineSegment { points, stroke } if shape.clip_rect == canvas && stroke.width == 1. && stroke.color == expected => {
                Some(*points)
            }
            _ => None,
        })
        .collect()
}

/// Per-net-class airwire colour and visibility work via the Net Inspector UI and live window
/// commands, honour the configured colour when painting airwires, persist across saved view
/// arrangement reopen in plain-text storage separate from design data, and never alter project
/// bytes, revision or DRC checks.
#[test]
fn net_class_ratsnest_color_visibility_ui_commands_and_persistence() {
    let (mut h, _) = two_nets();
    let nets = ratsnest_nets(&mut h);
    let na = nets.iter().find(|(_, name, _)| name == "NA").unwrap().0;
    let nb = nets.iter().find(|(_, name, _)| name == "NB").unwrap().0;

    // Define two net classes ("Signal" for NA, "GND" for NB) through production commands.
    let run_edit = |h: &mut Harness<'_, PcbApp>, id: &str, mut params: Value| {
        params["expected_revision"] = json!(h.state().session.revision());
        h.state_mut().run(id, &params);
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
    };
    run_edit(&mut h, pcbcraft_engine::net_classes::CREATE, json!({"name":"Signal","rules":{}}));
    run_edit(&mut h, pcbcraft_engine::net_classes::CREATE, json!({"name":"GND","rules":{}}));
    let (signal_class, gnd_class) = {
        let catalog = h.state().session.project().unwrap().net_classes();
        (catalog.definitions.iter().find(|d| d.name == "Signal").unwrap().id, catalog.definitions.iter().find(|d| d.name == "GND").unwrap().id)
    };
    let net_target = |h: &mut Harness<'_, PcbApp>, net: Uuid| {
        let app = h.state_mut();
        let project = app.session.snapshot().unwrap();
        let board = project.board_view(project.board_target().unwrap()).unwrap();
        let input = app.views.active.input(&app.session);
        let conn = app.views.active.board.copper_connectivity(board, input, true).unwrap();
        let line = board.ratsnest().unwrap().lines.into_iter().find(|line| conn.airwire_net(line) == Some(net)).unwrap();
        let pad_id = format!("{}:{}", line.from.footprint, line.from.pad.inspect()["pad"].as_str().unwrap());
        (board.net_class_target_for_copper(&pad_id).unwrap().unwrap(), [line.from.position, line.to.position])
    };
    let (na_target, na_points) = net_target(&mut h, na);
    let (nb_target, nb_points) = net_target(&mut h, nb);
    run_edit(&mut h, pcbcraft_engine::nets::SET_CLASSES, json!({"target":na_target,"classes":[signal_class]}));
    run_edit(&mut h, pcbcraft_engine::nets::SET_CLASSES, json!({"target":nb_target,"classes":[gnd_class]}));
    h.run();

    // Save project to disk through the production saver so local arrangements bind to it.
    let dir = tempfile::tempdir().unwrap();
    let project_path = dir.path().join("ratsnest-classes");
    h.state_mut().files.use_stand_in();
    h.state_mut().save_project_file(None, &egui::Context::default());
    h.state_mut().files.finish_stand_in(project_path.clone());
    h.run();

    let before = document(&h);
    let drc_before = h.state_mut().session.execute("pcb.check_design", &json!({})).unwrap();
    assert_eq!(airwires(&h).len(), 2, "both airwires start with the default ratsnest colour");

    // Open Net Inspector and verify Net classes controls are present.
    click(&mut h, "View");
    click(&mut h, "Toggle Net Inspector");
    h.get_by_label("Ratsnest color for class Signal");
    h.get_by_label("Show ratsnest for class GND");

    // Set Signal class airwire colour to red (#FF0000) via the Net Inspector swatch + dialog.
    h.get_by_label("Ratsnest color for class Signal").click();
    h.run();
    {
        use egui::accesskit::Role;
        h.get_by_role_and_label(Role::TextInput, "Hex").click();
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.get_by_role_and_label(Role::TextInput, "Hex").type_text("#FF0000");
        h.run();
        h.get_by_label("Apply color").click();
        h.run();
    }
    let red = egui::Color32::from_rgb(0xFF, 0x00, 0x00);
    // Compare endpoints, not just stroke counts: swapping NA and NB would keep both counts.
    let projected = |h: &Harness<'_, PcbApp>, points: [Point; 2]| {
        let rect = h.get_by_label("PCB canvas").rect();
        points.map(|point| h.state().views.active.camera.screen(point, rect))
    };
    assert_eq!(airwires_with_color(&h, Some(red)), [projected(&h, na_points)], "only NA is painted in Signal red");
    assert_eq!(airwires(&h), [projected(&h, nb_points)], "only NB uses the default colour");

    // The inspector must reclaim deleted visibility entries even before a reload.
    for i in 1..=crate::editor_view::MAX_RATSNEST_CLASSES {
        h.state_mut().views.active.board.ratsnest_classes.apply(crate::editor_view::RatsnestClassChange::Hide(Uuid::from_u128(i as u128))).unwrap();
    }
    // Hide GND class via the Net Inspector eye toggle.
    h.get_by_label("Show ratsnest for class GND").click();
    h.run();
    assert_eq!(airwires_with_color(&h, Some(red)), [projected(&h, na_points)], "NA stays red when NB is hidden");
    assert_eq!(airwires(&h).len(), 0, "GND class airwire is hidden");
    assert!(h.query_by_label("Show all ratsnest").is_some());

    // Inspect editor reports both class visibility and class colours, and project is untouched.
    let view_id = h.state().views.active.id().0;
    let inspected = crate::window_commands::inspect_editor(h.state());
    let view_entry = inspected["views"].as_array().unwrap().iter().find(|v| v["id"] == view_id).unwrap();
    assert_eq!(
        view_entry["board"]["ratsnest_classes"],
        json!({"only": false, "classes": [gnd_class], "colors": { signal_class.to_string(): "#FF0000" }})
    );
    unchanged(&h, &before);
    assert_eq!(h.state_mut().session.execute("pcb.check_design", &json!({})).unwrap(), drc_before);

    // Saved view arrangement is plain-text JSON separate from design data and survives reopen.
    let storage = h.state().arrangements.storage_text().expect("arrangement storage saved");
    assert!(storage.contains(&signal_class.to_string()));
    assert!(!serde_json::to_string(&before.2).unwrap().contains("ratsnest_classes"));

    let mut fresh = PcbApp { arrangements: crate::arrangements::Arrangements::from_storage(Some(storage)), ..PcbApp::default() };
    fresh.files.open_path_for_test(&project_path.join("project.json"), fresh.session.revision());
    let mut reopened =
        Harness::builder().with_size(egui::vec2(1400., 900.)).with_max_steps(30).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), fresh);
    reopened.run();
    assert_eq!(airwires_with_color(&reopened, Some(red)), [projected(&reopened, na_points)], "NA stays red on reopen");
    assert_eq!(airwires(&reopened).len(), 0, "hidden class survives reopen");
    assert_eq!(encode_documents(reopened.state().session.snapshot().unwrap()).unwrap(), before.2);
    assert!(!reopened.state().files.dirty(&reopened.state().session));

    // Live window commands: show all clears visibility while keeping class colour; null resets colour.
    let ctx = reopened.ctx.clone();
    let reopened_view = reopened.state().views.active.id().0;
    assert!(
        reopened
            .state_mut()
            .run_window_command(&ctx, "view.set_ratsnest_class", &json!({"view":reopened_view,"action":"hide","class":Uuid::from_u128(999)}))
            .is_err(),
        "unknown net class is refused"
    );
    reopened.state_mut().run_window_command(&ctx, "view.set_ratsnest_class", &json!({"view":reopened_view,"action":"all"})).unwrap();
    reopened.run();
    assert_eq!(airwires_with_color(&reopened, Some(red)), [projected(&reopened, na_points)], "All keeps NA red");
    assert_eq!(airwires(&reopened), [projected(&reopened, nb_points)], "All restores NB in the default colour");

    reopened
        .state_mut()
        .run_window_command(&ctx, "view.set_ratsnest_class_color", &json!({"view":reopened_view,"class":signal_class,"color":null}))
        .unwrap();
    reopened.run();
    assert_eq!(airwires_with_color(&reopened, Some(red)).len(), 0);
    assert_eq!(airwires(&reopened).len(), 2, "resetting colour restores default ratsnest stroke");
}

/// A 5-pad cross net paints 4 MST airwires on canvas, updates live while routing before commit,
/// and drops to 3 airwires once one link is routed.
#[test]
fn five_pad_cross_mst_paints_four_airwires_and_live_routing_updates_count() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let rev = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":rev}));
    let offsets = [(0_i64, 0_i64), (0_i64, 10_000_000_i64), (0_i64, -10_000_000_i64), (-10_000_000_i64, 0_i64), (10_000_000_i64, 0_i64)];
    let mut symbols = Vec::new();
    for (i, (x_nm, y_nm)) in offsets.into_iter().enumerate() {
        let rev = h.state().session.revision();
        h.state_mut().run(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":(i as i64) * 10_000_000,"y_nm":0,"expected_revision":rev}));
        let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
        symbols.push(symbol.clone());
        let rev = h.state().session.revision();
        h.state_mut().run(
            PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"2","2":"1"},"x_nm":x_nm,"y_nm":y_nm,"expected_revision":rev}),
        );
    }
    for i in 1..symbols.len() {
        let rev = h.state().session.revision();
        h.state_mut().run(
            CONNECT_PINS,
            &json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[i],"terminal":"1"},"expected_revision":rev}),
        );
    }
    let rev = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BASELINE, &json!({"expected_revision":rev}));
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();

    // 5 unjoined pads -> 4 MST airwires painted on canvas.
    assert_eq!(airwires(&h).len(), 4);

    let (front, center, north) = {
        let project = h.state().session.project().unwrap();
        let board = project.board_view(project.board_target().unwrap()).unwrap();
        let front = board
            .layers()
            .into_iter()
            .find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper && l.side == Some(pcbcraft_engine::board::setup::Side::Front))
            .unwrap()
            .id;
        let fps: Vec<_> = board.footprints().collect();
        let pad_pos = |idx: usize| fps[idx].pads.iter().find(|p| p.number == "2").unwrap().center;
        (front, pad_pos(0), pad_pos(1))
    };

    // Start an uncommitted interactive route from Center and hover over North: the live MST
    // preview merges the two islands and drops rendered airwires from 4 to 3 BEFORE commit!
    let canvas_rect = h.get_by_label("PCB canvas").rect();
    let to_screen = |h: &Harness<'_, PcbApp>, pt: Point| h.state().views.active.camera.screen(pt, canvas_rect);
    let rev_before_draft = h.state().session.revision();
    h.key_press(Key::X);
    h.run();
    let center_px = to_screen(&h, center);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: center_px, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    }
    h.run();
    assert!(h.state().views.active.board.tracks.routing(), "route draft started on center pad");
    let north_px = to_screen(&h, north);
    h.hover_at(north_px);
    h.run_steps(60);
    assert_eq!(h.state().session.revision(), rev_before_draft, "route preview has not committed");
    assert_eq!(airwires(&h).len(), 3, "live routing preview to North pad drops rendered MST airwires from 4 to 3");
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(airwires(&h).len(), 4, "cancelling route draft restores all 4 MST airwires");

    // Route the Center -> North link through production track command -> 3 airwires remain.
    let rev = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::board::track::ADD_TRACKS,
        &json!({"layer":front,"width_nm":pcbcraft_engine::board::track::DEFAULT_WIDTH_NM,"points":[center, north],"expected_revision":rev}),
    );
    h.run();
    assert_eq!(airwires(&h).len(), 3, "routing one cross arm leaves 3 MST airwires on canvas");
}

/// Moving a footprint whose pad is routed to another pad that carries the net's airwire
/// (A routed to B, committed airwire B–C) still recomputes that net's MST during the move
/// preview so the painted airwire switches from B–C to A–C before commit.
#[test]
fn move_preview_recomputes_net_when_moved_pad_is_routed_to_airwire_pad() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let rev = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":rev}));
    // Three footprints in a line: A at x=0, B at x=10mm, C at x=20mm.
    let mut symbols = Vec::new();
    for (i, x_nm) in [0_i64, 10_000_000, 20_000_000].into_iter().enumerate() {
        let rev = h.state().session.revision();
        h.state_mut().run(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":(i as i64) * 10_000_000,"y_nm":0,"expected_revision":rev}));
        let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
        symbols.push(symbol.clone());
        let rev = h.state().session.revision();
        h.state_mut().run(
            PLACE_FOOTPRINT,
            &json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"2","2":"1"},"x_nm":x_nm,"y_nm":0,"expected_revision":rev}),
        );
    }
    for i in 1..symbols.len() {
        let rev = h.state().session.revision();
        h.state_mut().run(
            CONNECT_PINS,
            &json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[i],"terminal":"1"},"expected_revision":rev}),
        );
    }
    let rev = h.state().session.revision();
    h.state_mut().run(INITIALIZE_BASELINE, &json!({"expected_revision":rev}));
    let (front, fp_a_pos, pad_a, pad_b, pad_c) = {
        let project = h.state().session.project().unwrap();
        let board = project.board_view(project.board_target().unwrap()).unwrap();
        let front = board
            .layers()
            .into_iter()
            .find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper && l.side == Some(pcbcraft_engine::board::setup::Side::Front))
            .unwrap()
            .id;
        let fps: Vec<_> = board.footprints().collect();
        let pad2 = |idx: usize| fps[idx].pads.iter().find(|p| p.number == "2").unwrap().center;
        (front, fps[0].position, pad2(0), pad2(1), pad2(2))
    };
    // Route A -> B so the only committed airwire is B–C (no committed airwire touches A).
    let rev = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::board::track::ADD_TRACKS,
        &json!({"layer":front,"width_nm":pcbcraft_engine::board::track::DEFAULT_WIDTH_NM,"points":[pad_a, pad_b],"expected_revision":rev}),
    );
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();

    let canvas = h.get_by_label("PCB canvas").rect();
    let to_screen = |h: &Harness<'_, PcbApp>, pt: Point| h.state().views.active.camera.screen(pt, canvas);
    let committed_lines = airwires(&h);
    assert_eq!(committed_lines.len(), 1);
    let committed_len = committed_lines[0][0].distance(committed_lines[0][1]);
    // Confirm committed airwire spans B–C (~10 mm), not A–C.
    let b_px = to_screen(&h, pad_b);
    let c_px = to_screen(&h, pad_c);
    assert!(
        (committed_lines[0][0].distance(b_px) < 1.5 && committed_lines[0][1].distance(c_px) < 1.5)
            || (committed_lines[0][0].distance(c_px) < 1.5 && committed_lines[0][1].distance(b_px) < 1.5),
        "committed airwire should be B-C"
    );

    // Start dragging footprint A (routed to B, carrying no committed airwire) toward x = 18 mm,
    // right beside C (x = 20 mm) -> preview airwire must switch to A–C (~2 mm) before commit!
    let verify_live_move_preview = |h: &mut Harness<'_, PcbApp>| {
        let rev_before = h.state().session.revision();
        h.hover_at(to_screen(h, fp_a_pos));
        h.run();
        h.key_press(Key::M);
        h.run();
        assert!(h.state().views.active.board.draft.is_some(), "footprint move draft active");
        let target = to_screen(h, Point { x_nm: fp_a_pos.x_nm + 18_000_000, y_nm: fp_a_pos.y_nm });
        h.hover_at(target);
        h.run();
        assert_eq!(h.state().session.revision(), rev_before, "move preview has not committed");
        assert!(h.state().views.active.board.copper_connectivity_cache.is_some(), "move preview caches copper connectivity");
        let preview_lines = airwires(h);
        assert_eq!(preview_lines.len(), 1);
        let preview_len = preview_lines[0][0].distance(preview_lines[0][1]);
        assert!(
            preview_len < committed_len * 0.4,
            "live move preview must recompute net MST to A-C (~2 mm), got {preview_len}px vs committed B-C {committed_len}px"
        );
        h.key_press(Key::Escape);
        h.run();
    };
    verify_live_move_preview(&mut h);

    // Repeat with "Show Net Names" hidden and default net/class filters so connectivity in the
    // canvas is only triggered by the active move preview.
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "view.set_net_names_visibility", &json!({"view":view,"visible":false})).unwrap();
    h.run();
    assert!(h.state().views.active.board.hidden_layers.contains("net_names"));
    assert!(h.state().views.active.board.ratsnest_nets.is_default());
    assert!(h.state().views.active.board.ratsnest_classes.is_default());
    verify_live_move_preview(&mut h);
}

/// `view.set_ratsnest_net` with `action: "all"` clears both per-net and per-class visibility
/// filters (preserving custom class colours), `view.set_ratsnest_class_color` allows `null`
/// reset for a deleted class still stored in `colors`, restoring a view prunes undefined
/// classes, and the Net Inspector summary and eye icons honour combined net and class hiding.
#[test]
fn ratsnest_class_filters_net_inspector_all_and_deleted_class_cleanup() {
    let (mut h, _) = two_nets();
    let nets = ratsnest_nets(&mut h);
    let na = nets.iter().find(|(_, name, _)| name == "NA").unwrap().0;
    let nb = nets.iter().find(|(_, name, _)| name == "NB").unwrap().0;

    let run_edit = |h: &mut Harness<'_, PcbApp>, id: &str, mut params: Value| {
        params["expected_revision"] = json!(h.state().session.revision());
        h.state_mut().run(id, &params);
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
    };
    run_edit(&mut h, pcbcraft_engine::net_classes::CREATE, json!({"name":"Signal","rules":{}}));
    run_edit(&mut h, pcbcraft_engine::net_classes::CREATE, json!({"name":"GND","rules":{}}));
    run_edit(&mut h, pcbcraft_engine::net_classes::CREATE, json!({"name":"Ephemeral","rules":{}}));
    let (signal_class, gnd_class, ephemeral_class) = {
        let catalog = h.state().session.project().unwrap().net_classes();
        (
            catalog.definitions.iter().find(|d| d.name == "Signal").unwrap().id,
            catalog.definitions.iter().find(|d| d.name == "GND").unwrap().id,
            catalog.definitions.iter().find(|d| d.name == "Ephemeral").unwrap().id,
        )
    };
    let net_target = |h: &mut Harness<'_, PcbApp>, net: Uuid| {
        let app = h.state_mut();
        let project = app.session.snapshot().unwrap();
        let board = project.board_view(project.board_target().unwrap()).unwrap();
        let input = app.views.active.input(&app.session);
        let conn = app.views.active.board.copper_connectivity(board, input, true).unwrap();
        let line = board.ratsnest().unwrap().lines.into_iter().find(|line| conn.airwire_net(line) == Some(net)).unwrap();
        let pad_id = format!("{}:{}", line.from.footprint, line.from.pad.inspect()["pad"].as_str().unwrap());
        board.net_class_target_for_copper(&pad_id).unwrap().unwrap()
    };
    let na_target = net_target(&mut h, na);
    let nb_target = net_target(&mut h, nb);
    run_edit(&mut h, pcbcraft_engine::nets::SET_CLASSES, json!({"target":na_target,"classes":[signal_class]}));
    run_edit(&mut h, pcbcraft_engine::nets::SET_CLASSES, json!({"target":nb_target,"classes":[gnd_class]}));
    h.run();

    click(&mut h, "View");
    click(&mut h, "Toggle Net Inspector");
    h.run();

    let ctx = h.ctx.clone();
    let view_id = h.state().views.active.id().0;
    let red = egui::Color32::from_rgb(0xFF, 0x00, 0x00);

    // F6: hiding GND class updates both the Net Inspector hidden-nets summary and NB's eye icon.
    h.state_mut().run_window_command(&ctx, "view.set_ratsnest_class_color", &json!({"view":view_id,"class":signal_class,"color":"#FF0000"})).unwrap();
    h.state_mut().run_window_command(&ctx, "view.set_ratsnest_class", &json!({"view":view_id,"action":"hide","class":gnd_class})).unwrap();
    h.run();
    h.get_by_label("Ratsnest hidden for 1 of 2 nets");
    assert_eq!(h.get_by_label("Show ratsnest for NA").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    assert_eq!(h.get_by_label("Show ratsnest for NB").accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));

    assert!(h.get_by_label("Show ratsnest for NB").accesskit_node().is_disabled());
    assert!(!h.get_by_label("Show ratsnest for NA").accesskit_node().is_disabled());

    // Also hide NA via per-net filter: combined count becomes 2 of 2 and both eyes show hidden.
    h.state_mut().run_window_command(&ctx, "view.set_ratsnest_net", &json!({"view":view_id,"action":"hide","net":na})).unwrap();
    h.run();
    h.get_by_label("Ratsnest hidden for 2 of 2 nets");
    assert_eq!(h.get_by_label("Show ratsnest for NA").accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    assert_eq!(h.get_by_label("Show ratsnest for NB").accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));

    // F4: `view.set_ratsnest_net` with `action: "all"` clears both per-net AND class filters,
    // while keeping the custom class colour intact.
    h.state_mut().run_window_command(&ctx, "view.set_ratsnest_net", &json!({"view":view_id,"action":"all"})).unwrap();
    h.run();
    assert_eq!(airwires_with_color(&h, Some(red)).len(), 1, "custom Signal class colour kept");
    assert_eq!(airwires(&h).len(), 1, "GND airwire returns after set_ratsnest_net all");
    assert_eq!(h.get_by_label("Show ratsnest for NA").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    assert_eq!(h.get_by_label("Show ratsnest for NB").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));

    // F5 (part 1): a custom colour saved for a class that is later deleted can be cleared with
    // `color: null`, while setting a non-null colour or clearing an unstored unknown class fails.
    h.state_mut()
        .run_window_command(&ctx, "view.set_ratsnest_class_color", &json!({"view":view_id,"class":ephemeral_class,"color":"#00AA00"}))
        .unwrap();
    run_edit(&mut h, pcbcraft_engine::net_classes::REMOVE, json!({"class":ephemeral_class}));
    h.run();
    assert!(
        h.state_mut()
            .run_window_command(&ctx, "view.set_ratsnest_class_color", &json!({"view":view_id,"class":ephemeral_class,"color":"#0000FF"}))
            .is_err(),
        "setting a new colour on a deleted class is still refused"
    );
    h.state_mut().run_window_command(&ctx, "view.set_ratsnest_class_color", &json!({"view":view_id,"class":ephemeral_class,"color":null})).unwrap();
    assert!(
        h.state_mut()
            .run_window_command(&ctx, "view.set_ratsnest_class_color", &json!({"view":view_id,"class":ephemeral_class,"color":null}))
            .is_err(),
        "clearing an unknown class that is no longer stored is refused"
    );
    let inspected = crate::window_commands::inspect_editor(h.state());
    let view_entry = inspected["views"].as_array().unwrap().iter().find(|v| v["id"] == view_id).unwrap();
    assert!(view_entry["board"]["ratsnest_classes"]["colors"].get(ephemeral_class.to_string()).is_none());

    click(&mut h, "View");
    click(&mut h, "Toggle Net Inspector");
    h.state_mut().run_window_command(&ctx, "view.set_ratsnest_class", &json!({"view":view_id,"action":"hide","class":gnd_class})).unwrap();
    let settings = &mut h.state_mut().views.active.board.ratsnest_classes;
    for i in 1..crate::editor_view::MAX_RATSNEST_CLASSES {
        settings.set_color(Uuid::from_u128(i as u128), Some([0, 1, 2])).unwrap();
    }
    assert!(settings.set_color(gnd_class, Some([0, 0, 255])).is_err());
    h.state_mut().run_window_command(&ctx, "view.set_ratsnest_class_color", &json!({"view":view_id,"class":gnd_class,"color":"#0000FF"})).unwrap();
    h.run();
    let settings = &h.state().views.active.board.ratsnest_classes;
    assert_eq!(settings.colors_hex().len(), 2);
    assert_eq!(settings.class_color(signal_class), Some(red));
    assert_eq!(settings.class_color(gnd_class), Some(egui::Color32::BLUE));
    assert!(settings.hides_class(gnd_class));

    // Reclaim stale entries in show-only mode too, preserving the existing class and colours.
    use crate::editor_view::RatsnestClassChange;
    let settings = &mut h.state_mut().views.active.board.ratsnest_classes;
    settings.apply(RatsnestClassChange::Only(signal_class)).unwrap();
    for i in 1..crate::editor_view::MAX_RATSNEST_CLASSES {
        settings.apply(RatsnestClassChange::Show(Uuid::from_u128(i as u128))).unwrap();
    }
    h.state_mut().run_window_command(&ctx, "view.set_ratsnest_class", &json!({"view":view_id,"action":"show","class":gnd_class})).unwrap();
    let settings = &h.state().views.active.board.ratsnest_classes;
    assert!(settings.only());
    assert_eq!(settings.classes(), &std::collections::BTreeSet::from([signal_class, gnd_class]));
    assert_eq!(settings.class_color(signal_class), Some(red));
    assert_eq!(settings.class_color(gnd_class), Some(egui::Color32::BLUE));
    h.state_mut().run_window_command(&ctx, "view.set_ratsnest_class", &json!({"view":view_id,"action":"hide","class":gnd_class})).unwrap();
    h.run();
    let at = nets.iter().find(|row| row.0 == nb).unwrap().2;
    let screen = h.state().views.active.camera.screen(at, h.get_by_label("PCB canvas").rect());
    super::tool_modes::right_click(&mut h, screen);
    h.get_by_label("Ratsnest for NB hidden by class filter");
    assert!(h.query_by_label("Hide ratsnest for NB").is_none());
    assert!(h.query_by_label("Show only ratsnest for NB").is_none());
    click(&mut h, "Show all ratsnest");
    assert!(!h.state().views.active.board.ratsnest_classes.hides_class(gnd_class));
}

/// Starting a route on Bottom at a pad whose centre coincides with an opposite-side Front pad
/// must snap and recompute only the Back net: the emphasized Back airwire follows the live tip
/// mid-route and disappears at the destination, with no dimmed stale Back stroke left behind
/// under routing focus (as would happen if the canvas had recomputed the hidden Front net).
#[test]
fn route_from_coincident_bottom_pad_updates_only_the_snapped_net() {
    let (mut h, _) = two_nets();
    let footprints = |h: &Harness<'_, PcbApp>| {
        let p = h.state().session.project().unwrap();
        p.board_view(p.board_target().unwrap()).unwrap().footprints().map(|fp| fp.into_owned()).collect::<Vec<_>>()
    };
    let before = footprints(&h);
    for fp in &before[2..] {
        let revision = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::SET_FOOTPRINT_TRANSFORM,
            &json!({"footprint":fp.id,"x_nm":fp.position.x_nm,"y_nm":0,"rotation":180,"side":"back","expected_revision":revision}),
        );
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
    }
    h.run();
    click(&mut h, "Expand Board layers");
    click(&mut h, "Set active layer Bottom");
    // Only the back net is visible: recomputing the front net would leave its airwire on screen.
    let front = ratsnest_nets(&mut h).into_iter().find(|row| row.1 == "NA").unwrap().0;
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "view.set_ratsnest_net", &json!({"view":view,"action":"hide","net":front})).unwrap();
    h.run();
    assert_eq!(airwires(&h).len(), 1);
    let fps = footprints(&h);
    let pad = |i: usize| fps[i].pads.iter().find(|p| p.number == "2").unwrap();
    assert_eq!(pad(0).center, pad(2).center);
    assert_ne!(pad(0).net_membership, pad(2).net_membership);
    let rect = h.get_by_label("PCB canvas").rect();
    let start = h.state().views.active.camera.screen(pad(2).center, rect);
    let end = h.state().views.active.camera.screen(pad(3).center, rect);
    h.key_press(Key::X);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: start, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    }
    h.run();
    assert!(
        matches!(h.state().views.active.board.tracks.route_contact(), Some(crate::board_appearance::RouteContact::Pad { membership, .. }) if *membership == pad(2).net_membership)
    );
    // Check the canvas consumes the snap, not just that the contact stored it.
    // Level with the end pad the dashed alignment line stands in for the airwire.
    h.hover_at(start.lerp(end, 0.5));
    h.run_steps(60);
    let tip = h.state().views.active.board.tracks.live_route_preview().unwrap().tip;
    assert_eq!(h.state().views.active.board.tracks.lined_up_for_test(), (Some(tip), Some(pad(3).center)));
    assert!(airwires(&h).is_empty(), "an airwire would fill the gaps of the alignment line");
    // Also in each frame while the pointer moves and the planned route may still end behind it.
    for step in 1..=10 {
        h.hover_at(start.lerp(end, 0.5 + step as f32 * 0.02));
        h.step();
        assert_eq!(h.state().views.active.board.tracks.lined_up_for_test().1, Some(pad(3).center));
        assert!(airwires(&h).is_empty(), "step {step}");
    }
    h.hover_at(start.lerp(end, 0.5) + egui::vec2(0., 20.));
    h.run_steps(60);
    assert_eq!(h.state().views.active.board.tracks.lined_up_for_test().1, None);
    let tip = h.state().views.active.board.tracks.live_route_preview().unwrap().tip;
    let tip_px = h.state().views.active.camera.screen(tip, rect);
    assert!(tip_px.distance(start) > 2. && tip_px.distance(end) > 2.);
    let lines = airwires(&h);
    assert_eq!(lines.len(), 1, "the live Back airwire should be emphasized");
    let [a, b] = lines[0];
    assert!(
        (a.distance(tip_px) < 1.5 && b.distance(end) < 1.5) || (b.distance(tip_px) < 1.5 && a.distance(end) < 1.5),
        "expected an airwire from the draft tip to the Back destination"
    );

    h.hover_at(end);
    h.run_steps(60);
    assert_eq!(h.state().views.active.board.tracks.live_route_preview().unwrap().tip, pad(3).center);
    assert!(airwires(&h).is_empty());
    // Recomputing Front instead would leave the committed Back line dimmed by routing focus.
    let dim = pcbcraft_chrome::board::copper_emphasis(pcbcraft_chrome::board::airwire_color(None), Some(false));
    assert!(airwire_strokes(&h, dim).is_empty(), "stale Back airwire under routing focus");
}

/// Board branches use the same active layer and net highlight as the PCB panels.
#[test]
fn board_tree_changes_layer_and_highlight_without_edits() {
    let (mut h, _) = two_nets();
    let before = h.state().session.snapshot().unwrap();
    click(&mut h, "Expand Board layers");
    let board = before.board_view(before.board_target().unwrap()).unwrap();
    let layer = board.layers().into_iter().find(|l| l.name == "Bottom").unwrap();
    click(&mut h, "Set active layer Bottom");
    assert_eq!(h.state().views.active.board.active_layer, Some(layer.id.to_string()));
    click(&mut h, "Collapse Board layers");
    click(&mut h, "Expand Nets");
    let member = board.footprints().flat_map(|fp| fp.pads.into_iter()).find_map(|pad| pad.net_membership).unwrap();
    let name = board.net_membership_name(member).unwrap();
    click(&mut h, &format!("Highlight net {name}"));
    assert_eq!(h.state().views.net_probe.as_ref().unwrap().board_membership, Some(member));
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Moving the pointer outside the canvas without hovering "Place next section" hides the route
/// draft and restores the accepted airwire, while hovering "Place next section" deliberately
/// keeps both the draft and the live airwire substitution active.
#[test]
fn hidden_route_draft_off_canvas_restores_accepted_airwire_unless_next_section_hovered() {
    let (mut h, _) = two_nets();
    let r2 = {
        let p = h.state().session.project().unwrap();
        p.board_view(p.board_target().unwrap()).unwrap().footprints().nth(1).unwrap().id.clone()
    };
    let rev = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::SET_FOOTPRINT_TRANSFORM,
        &json!({"footprint":r2,"x_nm":10_000_000,"y_nm":4_000_000,"rotation":0,"expected_revision":rev}),
    );
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.run();
    h.query_all_by_label("Fit board").next().unwrap().click();
    h.run();

    // Hide NB so only NA's single airwire is in play.
    let nb = ratsnest_nets(&mut h).into_iter().find(|row| row.1 == "NB").unwrap().0;
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "view.set_ratsnest_net", &json!({"view":view,"action":"hide","net":nb})).unwrap();
    h.run();
    assert_eq!(airwires(&h).len(), 1);

    let (start_pt, end_pt) = {
        let p = h.state().session.project().unwrap();
        let fps: Vec<_> = p.board_view(p.board_target().unwrap()).unwrap().footprints().collect();
        let pad2 = |idx: usize| fps[idx].pads.iter().find(|pad| pad.number == "2").unwrap().center;
        (pad2(0), pad2(1))
    };
    let rect = h.get_by_label("PCB canvas").rect();
    let start = h.state().views.active.camera.screen(start_pt, rect);
    let end = h.state().views.active.camera.screen(end_pt, rect);
    let dim = pcbcraft_chrome::board::copper_emphasis(pcbcraft_chrome::board::airwire_color(None), Some(false));

    h.key_press(Key::X);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: start, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    }
    h.run();
    h.hover_at(end);
    h.run_steps(60);
    assert!(airwires(&h).is_empty(), "live route reaching destination suppresses emphasized airwire");
    assert!(airwire_strokes(&h, dim).is_empty(), "live route reaching destination suppresses dimmed airwire");

    // Move pointer outside the canvas without hovering "Place next section": draft is hidden, so
    // the accepted airwire must reappear rather than stay suppressed by the retained plan.
    let off_canvas = egui::pos2(2., 2.);
    assert!(!rect.contains(off_canvas));
    h.hover_at(off_canvas);
    h.run_steps(4);
    assert_eq!(airwire_strokes(&h, dim).len(), 1, "hidden route draft must restore the accepted airwire");

    // Hovering the status-bar "Place next section" button deliberately keeps the draft visible
    // off-canvas, so the live airwire substitution stays active.
    let button_center = h.get_by_label("Place next section").rect().center();
    h.hover_at(button_center);
    h.run_steps(4);
    assert!(h.state().views.active.board.tracks.next_section_hovered);
    assert!(airwires(&h).is_empty());
    assert!(airwire_strokes(&h, dim).is_empty(), "Place next section hover must preserve live airwire substitution");
}

/// Live MST results for routing and footprint moves are cached across unchanged repaints,
/// invalidated when preview geometry changes, skipped when filters hide every affected net,
/// and still built when a selected reference needs a hidden net's airwire.
#[test]
fn live_ratsnest_cache_reuses_unchanged_preview_and_skips_hidden_nets() {
    let (mut h, _) = two_nets();
    let nets = ratsnest_nets(&mut h);
    let na = nets.iter().find(|row| row.1 == "NA").unwrap().0;
    let nb = nets.iter().find(|row| row.1 == "NB").unwrap().0;
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "view.set_ratsnest_net", &json!({"view":view,"action":"hide","net":nb})).unwrap();
    h.run();

    let (r1_id, start_pt, end_pt) = {
        let p = h.state().session.project().unwrap();
        let fps: Vec<_> = p.board_view(p.board_target().unwrap()).unwrap().footprints().collect();
        let pad2 = |idx: usize| fps[idx].pads.iter().find(|pad| pad.number == "2").unwrap().center;
        (fps[0].id.clone(), pad2(0), pad2(1))
    };
    let rect = h.get_by_label("PCB canvas").rect();
    let start = h.state().views.active.camera.screen(start_pt, rect);
    let mid_a = start.lerp(h.state().views.active.camera.screen(end_pt, rect), 0.35);
    let mid_b = start.lerp(h.state().views.active.camera.screen(end_pt, rect), 0.65);
    let mid_c = start.lerp(h.state().views.active.camera.screen(end_pt, rect), 0.80);

    // 1. Live routing cache: reuse on unchanged repaints, invalidate on geometry change, skip when hidden.
    h.key_press(Key::X);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: start, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    }
    h.run();
    h.hover_at(mid_a);
    h.run_steps(40);
    let builds_after_a = h.state().views.active.board.live_ratsnest_cache.route_builds;
    assert!(builds_after_a >= 1);
    h.run_steps(5);
    assert_eq!(h.state().views.active.board.live_ratsnest_cache.route_builds, builds_after_a, "unchanged route preview must reuse cached live MST");

    h.hover_at(mid_b);
    h.run_steps(40);
    let builds_after_b = h.state().views.active.board.live_ratsnest_cache.route_builds;
    assert!(builds_after_b > builds_after_a, "changed route geometry must invalidate cached live MST");

    h.state_mut().run_window_command(&ctx, "view.set_ratsnest_net", &json!({"view":view,"action":"hide","net":na})).unwrap();
    h.run();
    let builds_hidden = h.state().views.active.board.live_ratsnest_cache.route_builds;
    h.hover_at(mid_c);
    h.run_steps(40);
    assert_eq!(h.state().views.active.board.live_ratsnest_cache.route_builds, builds_hidden, "hidden routed net must skip live MST build");

    h.key_press(Key::Escape);
    h.run();
    h.key_press(Key::Escape);
    h.run();

    // 2. Live move cache: reuse on unchanged pose, invalidate on pose change, skip when hidden,
    //    and still build when a selected reference requires the hidden net.
    h.state_mut().run_window_command(&ctx, "view.set_ratsnest_net", &json!({"view":view,"action":"show","net":na})).unwrap();
    h.run();
    let r1_pos = {
        let p = h.state().session.project().unwrap();
        p.board_view(p.board_target().unwrap()).unwrap().footprints().next().unwrap().position
    };
    let to_screen = |h: &Harness<'_, PcbApp>, pt: Point| h.state().views.active.camera.screen(pt, rect);
    h.hover_at(to_screen(&h, r1_pos));
    h.run();
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.board.draft.is_some());
    h.hover_at(to_screen(&h, Point { x_nm: 2_000_000, y_nm: 0 }));
    h.run();
    let move_builds_1 = h.state().views.active.board.live_ratsnest_cache.move_builds;
    assert!(move_builds_1 >= 1);
    h.run_steps(5);
    assert_eq!(h.state().views.active.board.live_ratsnest_cache.move_builds, move_builds_1, "unchanged move pose must reuse cached live MST");

    h.hover_at(to_screen(&h, Point { x_nm: 4_000_000, y_nm: 0 }));
    h.run();
    let move_builds_2 = h.state().views.active.board.live_ratsnest_cache.move_builds;
    assert!(move_builds_2 > move_builds_1, "new move pose must invalidate cache");

    h.state_mut().run_window_command(&ctx, "view.set_ratsnest_net", &json!({"view":view,"action":"hide","net":na})).unwrap();
    h.hover_at(to_screen(&h, Point { x_nm: 6_000_000, y_nm: 0 }));
    h.run();
    assert_eq!(h.state().views.active.board.live_ratsnest_cache.move_builds, move_builds_2, "hidden moved net must skip live MST build");

    // Selecting R1's reference overrides the hidden net filter, so live move MST must build again.
    let policy = h.state().preferences.selection_follow;
    {
        let app = h.state_mut();
        app.views.select_board_reference(r1_id, &app.session, policy);
    }
    h.hover_at(to_screen(&h, Point { x_nm: 7_000_000, y_nm: 0 }));
    h.run();
    assert!(
        h.state().views.active.board.live_ratsnest_cache.move_builds > move_builds_2,
        "selected reference on a hidden net must still build its live move MST"
    );
    h.key_press(Key::Escape);
    h.run();
}

/// Moving an unmapped footprint from clear board space onto two separated tracks of the same net
/// updates the canvas ratsnest live and hides the bridged airwire before commit.
#[test]
fn move_preview_bridges_two_tracks_with_unmapped_footprint_pad() {
    let (mut h, _) = two_nets_with(true, true);

    // Hide NB so only NA's single airwire is painted.
    let nb = ratsnest_nets(&mut h).into_iter().find(|row| row.1 == "NB").unwrap().0;
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "view.set_ratsnest_net", &json!({"view":view,"action":"hide","net":nb})).unwrap();

    let (front, r1_pad2, r2_pad2, r5_pos, r5_pad2_dx) = {
        let p = h.state().session.project().unwrap();
        let board = p.board_view(p.board_target().unwrap()).unwrap();
        let front = board
            .layers()
            .into_iter()
            .find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper && l.side == Some(pcbcraft_engine::board::setup::Side::Front))
            .unwrap()
            .id;
        let fps: Vec<_> = board.footprints().collect();
        let pad2 = |idx: usize| fps[idx].pads.iter().find(|pad| pad.number == "2").unwrap().center;
        let r5 = &fps[4];
        let r5_pad2 = pad2(4);
        assert!(r5.pads.iter().all(|pad| pad.net_membership.is_none()), "R5 must start unmapped");
        (front, pad2(0), pad2(1), r5.position, r5_pad2.x_nm - r5.position.x_nm)
    };

    // Route two separated tracks of NA leaving a 0.30 mm gap around the bridge target pad centre
    // when R5 is dragged 20 steps along the default 10 mil grid.
    let bridge_fp_pos = Point { x_nm: 5_080_000, y_nm: r1_pad2.y_nm };
    let bridge_pad_x = bridge_fp_pos.x_nm + r5_pad2_dx;
    let y = r1_pad2.y_nm;
    for (a, b) in [(r1_pad2.x_nm, bridge_pad_x - 150_000), (bridge_pad_x + 150_000, r2_pad2.x_nm)] {
        let rev = h.state().session.revision();
        h.state_mut().run(
            pcbcraft_engine::board::track::ADD_TRACKS,
            &json!({"layer":front,"width_nm":100_000,"points":[{"x_nm":a,"y_nm":y},{"x_nm":b,"y_nm":y}],"expected_revision":rev}),
        );
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
    }
    h.run();
    assert_eq!(airwires(&h).len(), 1, "two separated NA tracks still leave 1 airwire");

    // Drag unmapped R5 onto `bridge_fp_pos` so its pad 2 bridges the gap between the two NA tracks.
    let rect = h.get_by_label("PCB canvas").rect();
    let to_screen = |h: &Harness<'_, PcbApp>, pt: Point| h.state().views.active.camera.screen(pt, rect);
    h.hover_at(to_screen(&h, r5_pos));
    h.run();
    h.key_press(Key::M);
    h.run();
    assert!(h.state().views.active.board.draft.is_some());
    h.hover_at(to_screen(&h, bridge_fp_pos));
    h.run();
    assert_eq!(h.state().views.active.board.draft.as_ref().unwrap().position, bridge_fp_pos);
    assert!(airwires(&h).is_empty(), "bridging two NA tracks with an unmapped pad must hide the NA airwire live");
    h.key_press(Key::Escape);
    h.run();
}

/// On the eight-net Dual LED board at the default Net Inspector width, hiding a single net or
/// a whole net class lets "Show all ratsnest" wrap below the hidden count instead of pushing
/// past the card edge, keeping every class and net eye aligned inside the card.
#[test]
fn net_inspector_visibility_controls_fit_at_default_panel_width() {
    let mut h = harness();
    h.set_size(egui::vec2(1280., 800.));
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/dual-led.pc");
    let revision = h.state().session.revision();
    h.state_mut().files.open_path_for_test(&path, revision);
    h.run();
    if h.state().views.active.workspace != Workspace::Board {
        click(&mut h, "Choose workspace");
        click(&mut h, "PCB Layout");
    }
    // Properties shares the column; folded, it leaves the Net Inspector room for every row.
    h.state_mut().views.active.board.properties_collapsed = true;
    click(&mut h, "View");
    click(&mut h, "Toggle Net Inspector");
    h.run_steps(2);

    let nets = ["+3V3", "BASE_A", "BASE_B", "COL_A", "COL_B", "GND", "LED_A", "LED_B"];
    let baseline_card = h.state().net_inspector.rect;
    assert!((baseline_card.width() - 260.).abs() <= 2., "expected default 260 pt panel width: {baseline_card:?}");

    let assert_text_unclipped = |h: &Harness<'_, PcbApp>, label: &str| {
        assert!(
            h.output().shapes.iter().any(|shape| matches!(
                &shape.shape,
                egui::Shape::Text(text)
                    if text.galley.text() == label
                        && !text.galley.elided
                        && shape.clip_rect.round().contains_rect(text.visual_bounding_rect())
            )),
            "{label:?} should paint unclipped inside the Net Inspector"
        );
    };

    let assert_controls_fit = |h: &Harness<'_, PcbApp>, card: egui::Rect, eye_right: f32, class_names: &[&str], summary_text: Option<&str>| {
        assert!((card.width() - baseline_card.width()).abs() <= 1., "Net Inspector width grew: {card:?} vs {baseline_card:?}");
        if let Some(summary_text) = summary_text {
            let summary = h.get_by_label(summary_text).rect();
            let all = h.get_by_label("Show all ratsnest").rect();
            assert!(card.contains_rect(summary), "summary {summary:?} overflowed card {card:?}");
            assert!(card.contains_rect(all), "Show all ratsnest {all:?} overflowed card {card:?}");
            assert!(all.top() >= summary.bottom() - 1., "Show all ratsnest {all:?} should wrap below summary {summary:?}");
            assert!(all.left() <= summary.left() + 1., "wrapped Show all ratsnest {all:?} should align with summary {summary:?}");
            assert!(all.height() <= 32., "Show all ratsnest {all:?} should stay a single-line button");
            assert_text_unclipped(h, summary_text);
            assert_text_unclipped(h, "Show all ratsnest");
        }
        for class in class_names {
            let eye = h.get_by_label(&format!("Show ratsnest for class {class}")).rect();
            let swatch = h.get_by_label(&format!("Ratsnest color for class {class}")).rect();
            assert!(card.contains_rect(eye), "class {class} eye {eye:?} overflowed card {card:?}");
            assert!(card.contains_rect(swatch), "class {class} swatch {swatch:?} overflowed card {card:?}");
            assert!(eye.left() >= swatch.right(), "class {class} eye {eye:?} overlapped swatch {swatch:?}");
            assert!((eye.right() - eye_right).abs() <= 0.5, "class {class} eye right {} drifted from {eye_right}", eye.right());
        }
        for net in nets {
            let row = h.get_by_label(&format!("Net {net}")).rect();
            let eye = h.get_by_label(&format!("Show ratsnest for {net}")).rect();
            assert!(card.contains_rect(row), "net {net} row {row:?} overflowed card {card:?}");
            assert!(card.contains_rect(eye), "net {net} eye {eye:?} overflowed card {card:?}");
            assert!(eye.left() >= row.right(), "net {net} eye {eye:?} overlapped row {row:?}");
            assert!((eye.right() - eye_right).abs() <= 0.5, "net {net} eye right {} drifted from {eye_right}", eye.right());
        }
    };

    let baseline_eye_right = h.get_by_label("Show ratsnest for LED_B").rect().right();
    assert_controls_fit(&h, baseline_card, baseline_eye_right, &[], None);

    // Hide a single net (LED_B) and run two frames so any ScrollArea cached width takes effect.
    h.get_by_label("Show ratsnest for LED_B").click();
    h.run_steps(2);
    assert_controls_fit(&h, h.state().net_inspector.rect, baseline_eye_right, &[], Some("Ratsnest hidden for 1 of 8 nets"));

    // Reset via Show all ratsnest and verify the summary disappears cleanly.
    click(&mut h, "Show all ratsnest");
    h.run_steps(2);
    assert!(h.query_by_label("Show all ratsnest").is_none());
    assert_controls_fit(&h, h.state().net_inspector.rect, baseline_eye_right, &[], None);

    // Define net classes, assign all eight nets, and check hiding one whole class and both classes.
    let run_edit = |h: &mut Harness<'_, PcbApp>, id: &str, mut params: Value| {
        params["expected_revision"] = json!(h.state().session.revision());
        h.state_mut().run(id, &params);
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
    };
    run_edit(&mut h, pcbcraft_engine::net_classes::CREATE, json!({"name":"Power","rules":{}}));
    run_edit(&mut h, pcbcraft_engine::net_classes::CREATE, json!({"name":"Indicator Signals","rules":{}}));
    let (power_class, signal_class) = {
        let catalog = h.state().session.project().unwrap().net_classes();
        (
            catalog.definitions.iter().find(|d| d.name == "Power").unwrap().id,
            catalog.definitions.iter().find(|d| d.name == "Indicator Signals").unwrap().id,
        )
    };
    let net_target = |h: &Harness<'_, PcbApp>, name: &str| {
        let project = h.state().session.project().unwrap();
        let board = project.board_view(project.board_target().unwrap()).unwrap();
        let pad_id = board
            .footprints()
            .find_map(|fp| {
                fp.pads.iter().find_map(|pad| {
                    let membership = pad.net_membership?;
                    (board.net_membership_name(membership).as_deref() == Some(name)).then(|| format!("{}:{}", fp.id, pad.number))
                })
            })
            .unwrap();
        board.net_class_target_for_copper(&pad_id).unwrap().unwrap()
    };
    for name in ["+3V3", "GND"] {
        let target = net_target(&h, name);
        run_edit(&mut h, pcbcraft_engine::nets::SET_CLASSES, json!({"target":target,"classes":[power_class]}));
    }
    for name in ["BASE_A", "BASE_B", "COL_A", "COL_B", "LED_A", "LED_B"] {
        let target = net_target(&h, name);
        run_edit(&mut h, pcbcraft_engine::nets::SET_CLASSES, json!({"target":target,"classes":[signal_class]}));
    }
    h.run_steps(2);

    let classes = ["Indicator Signals", "Power"];
    assert_controls_fit(&h, h.state().net_inspector.rect, baseline_eye_right, &classes, None);

    h.get_by_label("Show ratsnest for class Indicator Signals").click();
    h.run_steps(2);
    assert_controls_fit(&h, h.state().net_inspector.rect, baseline_eye_right, &classes, Some("Ratsnest hidden for 6 of 8 nets"));
    assert!(h.get_by_label("Show ratsnest for LED_B").accesskit_node().is_disabled());
    assert!(!h.get_by_label("Show ratsnest for GND").accesskit_node().is_disabled());

    h.get_by_label("Show ratsnest for class Power").click();
    h.run_steps(2);
    assert_controls_fit(&h, h.state().net_inspector.rect, baseline_eye_right, &classes, Some("Ratsnest hidden for 8 of 8 nets"));

    // Compact panel style keeps the same alignment and wrapping inside the card.
    h.state_mut().preferences.panel_style = pcbcraft_chrome::workspace::PanelStyle::Compact;
    h.run_steps(2);
    let compact_card = h.state().net_inspector.rect;
    let compact_eye_right = h.get_by_label("Show ratsnest for class Power").rect().right();
    assert_controls_fit(&h, compact_card, compact_eye_right, &classes, Some("Ratsnest hidden for 8 of 8 nets"));

    click(&mut h, "Show all ratsnest");
    h.run_steps(2);
    assert!(h.query_by_label("Show all ratsnest").is_none());
    assert!(!h.get_by_label("Show ratsnest for LED_B").accesskit_node().is_disabled());
}
