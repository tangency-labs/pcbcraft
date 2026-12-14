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
    two_nets_with(true)
}

/// [`two_nets`], optionally without the board copper setup, so the pads resolve no copper layers
/// and have no copper lands while the accepted nets and their airwires remain.
pub(crate) fn two_nets_with<'a>(copper_setup: bool) -> (Harness<'a, PcbApp>, Vec<String>) {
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
    let (mut h, _) = two_nets_with(false);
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
