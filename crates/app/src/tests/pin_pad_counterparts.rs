//! #398 exact pin/pad counterparts of an inspection paint in the other visible views.
use super::*;
use crate::preferences::SelectionFollow;
use pcbcraft_engine::{
    ASSIGN_FOOTPRINT, INITIALIZE_BOARD_SETUP, PLACE_ASSIGNED_FOOTPRINT, PLACE_SYMBOL,
    board::correspondence::{PadTarget, Source, TerminalTarget},
};

mod reveal_command;

/// Apply a revision-bound fixture command through the shared dispatcher.
fn edit(h: &mut Harness<'_, PcbApp>, command: &str, mut params: Value) {
    params["expected_revision"] = json!(h.state().session.revision());
    h.state_mut().run(command, &params);
    assert!(h.state().message.is_none(), "{command}: {:?}", h.state().message);
    h.run();
}

/// R1 maps pin 1 to two lands (pads 1 and 3), pin 2 to pad 2 and leaves pad 4 unconnected.
/// R2 has no footprint. A schematic pane (inspecting pins) sits beside a PCB pane (pads).
pub(super) fn fixture<'a>() -> (Harness<'a, PcbApp>, ViewId, ViewId) {
    let mut h = harness();
    h.set_size(egui::vec2(1600., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    edit(&mut h, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":0}));
    h.state_mut()
        .session
        .execute("library.load_source", &json!({"source":"multipad","documents":super::footprint_assignment::four_pad_source()}))
        .unwrap();
    let component = h.state().session.project().unwrap().components().next().unwrap().id();
    edit(
        &mut h,
        ASSIGN_FOOTPRINT,
        json!({"component":component,"library":"parts-demo","definition":"resistor-0603","definition_revision":1,
        "mapping":{"1":["1","3"],"2":"2"},"unconnected_pads":["4"]}),
    );
    edit(&mut h, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":0,"y_nm":0}));
    edit(&mut h, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    edit(&mut h, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":20_000_000,"y_nm":0}));
    let (sch, pcb) = {
        let app = h.state_mut();
        app.browser.open = false;
        let sch = app.views.active.id();
        app.views.switch_workspace(sch, Workspace::Schematic, &app.session);
        let pcb = app.views.open_beside(sch).unwrap();
        app.views.switch_workspace(pcb, Workspace::Board, &app.session);
        app.set_selection_filters(sch, &json!({"pins":true})).unwrap();
        app.set_selection_filters(pcb, &json!({"pads":true})).unwrap();
        (sch, pcb)
    };
    h.run();
    (h, sch, pcb)
}

/// The qualified address and schematic position of `pin` on the symbol with `reference`.
pub(super) fn terminal(h: &Harness<'_, PcbApp>, reference: &str, pin: &str) -> (Source, pcbcraft_engine::schematic::Point) {
    let project = h.state().session.project().unwrap();
    let symbol = project.symbols().iter().find(|symbol| project.reference(symbol) == reference).unwrap();
    let terminal = *symbol.terminals().iter().find(|terminal| terminal.number() == pin).unwrap();
    (Source::Terminal(TerminalTarget { sheet: project.sheet_target(), terminal }), project.terminal_position(terminal).unwrap())
}

/// The qualified address of R1's land `number` on the board.
pub(super) fn pad(h: &Harness<'_, PcbApp>, number: &str) -> Source {
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    let footprint = board.footprints().next().unwrap();
    Source::Pad(PadTarget {
        board: board.target,
        pad: pcbcraft_engine::board::Pad::parse(&footprint.id, number).unwrap().on_board(board.target.board),
    })
}

/// R1's lands, in pad-number order, whose filled copper the PCB pane paints in the emphasis ink.
pub(super) fn lit_pads(h: &Harness<'_, PcbApp>, pcb: ViewId) -> Vec<String> {
    let app = h.state();
    let board = app.session.project().unwrap().boards().next().unwrap();
    let footprint = board.footprints().next().unwrap();
    let rect = h.get_by_label(&format!("PCB canvas {}", pcb.0 + 1)).rect();
    let camera = &app.views.view(pcb).unwrap().camera;
    let lit = pcbcraft_chrome::board::copper_emphasis(pcbcraft_chrome::canvas_scheme::active().copper_front, Some(true));
    let mut numbers: Vec<_> = footprint
        .pads
        .iter()
        .filter(|pad| {
            let at = camera.screen(pad.center, rect);
            h.output().shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Path(path) if path.closed && path.fill == lit && egui::Rect::from_points(&path.points).contains(at))
            })
        })
        .map(|pad| pad.number.clone())
        .collect();
    numbers.sort();
    numbers
}

/// Whether the schematic pane paints a counterpart ring in the amber highlight ink at `at`.
fn amber_ring(h: &Harness<'_, PcbApp>, sch: ViewId, at: pcbcraft_engine::schematic::Point) -> bool {
    let rect = h.get_by_label(&format!("Schematic canvas {}", sch.0 + 1)).rect();
    let at = h.state().views.view(sch).unwrap().camera.screen(at, rect);
    let ink = pcbcraft_chrome::Tokens::drawing().schematic_highlight;
    h.output().shapes.iter().any(|shape| {
        matches!(&shape.shape, egui::Shape::Circle(circle) if circle.center.distance(at) < 0.01 && circle.radius == 7. && circle.stroke.color == ink)
    })
}

/// A pin lights every exact land of its pin in the board pane (one-to-many), a pad rings the
/// exact pin in the schematic pane, and both clear with the source or a new revision. Nothing
/// else becomes selected or focused, and the document, history and dirty state stay as they are.
#[test]
fn inspected_pins_and_pads_paint_their_exact_counterparts_in_other_views() {
    let (mut h, sch, pcb) = fixture();
    let before = super::inspection_selection::document(&h);
    let active = h.state().views.active.id();
    assert!(lit_pads(&h, pcb).is_empty());
    let (pin_1, pin_1_at) = terminal(&h, "R1", "1");
    let (_, pin_2_at) = terminal(&h, "R1", "2");
    h.state_mut().select_inspection(sch, vec![pin_1], "replace").unwrap();
    h.run();
    assert_eq!(lit_pads(&h, pcb), ["1", "3"]);
    assert!(h.state().views.board_highlight_for(pcb, &h.state().session).is_empty(), "no whole owner stands in for the pads");
    assert!(h.state().views.view(pcb).unwrap().board.selection.is_empty());
    assert!(h.state().views.view(pcb).unwrap().inspection.is_empty());
    h.state_mut().select_inspection(sch, vec![], "replace").unwrap();
    h.run();
    assert!(lit_pads(&h, pcb).is_empty());

    let land = pad(&h, "3");
    h.state_mut().select_inspection(pcb, vec![land], "replace").unwrap();
    h.run();
    assert!(amber_ring(&h, sch, pin_1_at));
    assert!(!amber_ring(&h, sch, pin_2_at));
    assert!(h.state().views.highlight_for(sch, &h.state().session).is_empty(), "no whole symbol stands in for the pin");
    assert!(h.state().views.view(sch).unwrap().inspection.is_empty());
    assert_eq!(h.state().views.active.id(), active);
    assert_eq!(super::inspection_selection::document(&h), before);
    h.state_mut().run("project.rename", &json!({"name":"Peer edit"}));
    h.run();
    assert!(!amber_ring(&h, sch, pin_1_at));
}

/// Unavailable counterparts are named in the status bar with the resolver's state; no owner or
/// representative land is painted instead.
#[test]
fn unavailable_counterparts_show_their_state_in_the_status_bar() {
    let (mut h, sch, pcb) = fixture();
    let ctx = h.ctx.clone();
    let (unassigned, _) = terminal(&h, "R2", "1");
    h.state_mut().activate_editor(&ctx, sch);
    h.state_mut().select_inspection(sch, vec![unassigned], "replace").unwrap();
    h.run();
    h.get_by_label("Pin R2.1 counterpart: unassigned");
    assert!(lit_pads(&h, pcb).is_empty());
    assert!(h.state().views.board_highlight_for(pcb, &h.state().session).is_empty());
    h.state_mut().activate_editor(&ctx, pcb);
    let land = pad(&h, "4");
    h.state_mut().select_inspection(pcb, vec![land], "replace").unwrap();
    h.run();
    h.get_by_label("Pad R1.4 counterpart: unconnected pad");
    assert!(h.query_by_label_contains("Pin R2.1").is_none());
}

/// Open one more pane of `workspace` beside `from`.
pub(super) fn open_pane(h: &mut Harness<'_, PcbApp>, from: ViewId, workspace: Workspace) -> ViewId {
    let app = h.state_mut();
    let id = app.views.open_beside(from).unwrap();
    app.views.switch_workspace(id, workspace, &app.session);
    h.run();
    id
}

/// An unavailable counterpart paints nothing, even in another pane of the source's own kind:
/// the resolver keeps the source land (unconnected pad) or the source pin's own appearance
/// (unassigned symbol) in its result, and neither may stand in as a counterpart.
#[test]
fn unavailable_counterparts_paint_nothing_in_a_second_pane_of_the_same_kind() {
    let (mut h, sch, pcb) = fixture();
    let board_peer = open_pane(&mut h, pcb, Workspace::Board);
    let sheet_peer = open_pane(&mut h, sch, Workspace::Schematic);
    let land = pad(&h, "4");
    h.state_mut().select_inspection(pcb, vec![land], "replace").unwrap();
    h.run();
    assert!(lit_pads(&h, board_peer).is_empty(), "the unconnected land is not its own counterpart");
    let (unassigned, unassigned_at) = terminal(&h, "R2", "1");
    h.state_mut().select_inspection(sch, vec![unassigned], "replace").unwrap();
    h.run();
    assert!(!amber_ring(&h, sheet_peer, unassigned_at), "the unassigned pin is not its own counterpart");
    let (pin_1, pin_1_at) = terminal(&h, "R1", "1");
    h.state_mut().select_inspection(sch, vec![pin_1], "replace").unwrap();
    h.run();
    assert_eq!(lit_pads(&h, board_peer), ["1", "3"], "a resolved mapping still paints in every board pane");
    assert!(amber_ring(&h, sheet_peer, pin_1_at), "and rings its pin in every sheet pane");
}

/// The receiving pane's Pins/Pads selection filters govern picking only: with them off, the
/// exact counterparts still paint.
#[test]
fn counterparts_paint_while_the_receiving_selection_filters_are_off() {
    let (mut h, sch, pcb) = fixture();
    let (pin_1, pin_1_at) = terminal(&h, "R1", "1");
    h.state_mut().select_inspection(sch, vec![pin_1], "replace").unwrap();
    h.state_mut().set_selection_filters(pcb, &json!({"pads":false})).unwrap();
    h.run();
    assert_eq!(lit_pads(&h, pcb), ["1", "3"], "the board pane has its Pads filter off");
    h.state_mut().select_inspection(sch, vec![], "replace").unwrap();
    let land = pad(&h, "3");
    h.state_mut().set_selection_filters(pcb, &json!({"pads":true})).unwrap();
    h.state_mut().select_inspection(pcb, vec![land], "replace").unwrap();
    h.state_mut().set_selection_filters(sch, &json!({"pins":false})).unwrap();
    h.run();
    assert!(amber_ring(&h, sch, pin_1_at), "the sheet pane has its Pins filter off");
}

/// Model points closer than 0.1 mm: the camera rounds its center to the screen raster.
fn near(a: pcbcraft_engine::schematic::Point, b: pcbcraft_engine::schematic::Point) -> bool {
    (a.x_nm - b.x_nm).abs() < 100_000 && (a.y_nm - b.y_nm).abs() < 100_000
}

/// The board point midway between R1's lands `a` and `b`, the center of their equal lands.
fn pads_mid(h: &Harness<'_, PcbApp>, a: &str, b: &str) -> pcbcraft_engine::schematic::Point {
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    let footprint = board.footprints().next().unwrap();
    let at = |number: &str| footprint.pads.iter().find(|pad| pad.number == number).unwrap().center;
    let (a, b) = (at(a), at(b));
    pcbcraft_engine::schematic::Point { x_nm: (a.x_nm + b.x_nm) / 2, y_nm: (a.y_nm + b.y_nm) / 2 }
}

/// Pan `view` far from every object, so a reveal has to move it.
pub(super) fn park(h: &mut Harness<'_, PcbApp>, view: ViewId) {
    let far = pcbcraft_engine::schematic::Point { x_nm: 200_000_000, y_nm: 200_000_000 };
    h.state_mut().views.view_mut(view).unwrap().camera.center_on(far);
    h.run();
}

/// The model point at the middle of `view`'s uncovered canvas and its zoom.
fn camera(h: &Harness<'_, PcbApp>, view: ViewId) -> (pcbcraft_engine::schematic::Point, f32) {
    let camera = &h.state().views.view(view).unwrap().camera;
    (camera.center(), camera.zoom())
}

/// Where `view`'s pan puts the model origin, and its zoom, whatever panels cover the canvas.
pub(super) fn placement(h: &Harness<'_, PcbApp>, view: ViewId) -> (egui::Pos2, f32) {
    let camera = &h.state().views.view(view).unwrap().camera;
    (camera.screen(pcbcraft_engine::schematic::Point { x_nm: 0, y_nm: 0 }, egui::Rect::ZERO), camera.zoom())
}

/// Press Reveal in the focused PCB pane: the Analyze tab, then its Cross-probe button.
pub(super) fn reveal(h: &mut Harness<'_, PcbApp>) {
    click(h, "Analyze");
    click(h, "Reveal highlighted counterpart");
}

/// Reveal in the PCB pane, and Follow selection when it is on, center the exact lands of an
/// inspected pin (pads 1 and 3), not its footprint, at the receiving zoom. The source keeps focus
/// and its inspection; the PCB pane selects and inspects nothing; the document is unchanged.
#[test]
fn reveal_and_follow_frame_the_exact_pads_of_an_inspected_pin() {
    let (mut h, sch, pcb) = fixture();
    let ctx = h.ctx.clone();
    let before = super::inspection_selection::document(&h);
    let lands = pads_mid(&h, "1", "3");
    let (pin_1, _) = terminal(&h, "R1", "1");
    park(&mut h, pcb);
    let parked = placement(&h, pcb);
    let zoom = parked.1;
    h.state_mut().activate_editor(&ctx, sch);
    h.state_mut().select_inspection(sch, vec![pin_1], "replace").unwrap();
    h.run();
    assert_eq!(placement(&h, pcb), parked, "Follow selection is off");

    h.state_mut().activate_editor(&ctx, pcb);
    h.run();
    reveal(&mut h);
    let (center, revealed_zoom) = camera(&h, pcb);
    assert!(near(center, lands), "Reveal centers pads 1 and 3 at {lands:?}, not at {center:?}");
    assert_eq!(revealed_zoom, zoom);
    assert_eq!(h.state().views.view(sch).unwrap().inspection, [pin_1]);
    assert!(h.state().views.view(pcb).unwrap().board.selection.is_empty());
    assert!(h.state().views.view(pcb).unwrap().inspection.is_empty());

    park(&mut h, pcb);
    h.state_mut().activate_editor(&ctx, sch);
    h.state_mut().preferences.selection_follow = SelectionFollow::Both;
    h.state_mut().select_inspection(sch, vec![pin_1], "replace").unwrap();
    h.run();
    let (center, followed_zoom) = camera(&h, pcb);
    assert!(near(center, lands), "Follow centers pads 1 and 3 at {lands:?}, not at {center:?}");
    assert_eq!(followed_zoom, zoom);
    assert_eq!(h.state().views.active.id(), sch);
    assert_eq!(h.state().views.pending_reveals(), 0);
    assert!(h.state().views.view(pcb).unwrap().board.selection.is_empty());
    assert_eq!(super::inspection_selection::document(&h), before);
}

/// With Follow selection on, an inspected pad shows the sheet that holds its exact pin in the
/// schematic pane (the cached view of that sheet) and centers that pin, not its symbol, at the
/// receiving zoom; a pane already showing the pin keeps its sheet. Focus stays on the PCB pane.
#[test]
fn follow_shows_the_sheet_holding_the_exact_pin_of_an_inspected_pad() {
    use crate::editor_view::DocumentTarget;

    let (mut h, sch, pcb) = fixture();
    let ctx = h.ctx.clone();
    let root = h.state().session.project().unwrap().sheet_target();
    edit(&mut h, pcbcraft_engine::hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":"Child","x_nm":0,"y_nm":30_000_000}));
    let (_, pin_1_at) = terminal(&h, "R1", "1");
    let (_, pin_2_at) = terminal(&h, "R1", "2");
    park(&mut h, sch);
    let (_, zoom) = camera(&h, sch);
    let child = {
        let app = h.state_mut();
        let project = app.session.project().unwrap();
        let child = project.child_sheet(project.sheet_symbols()[0].id).unwrap();
        app.views.open_document(sch, DocumentTarget::Sheet(child), &app.session).unwrap()
    };
    h.run();
    assert_eq!(h.state().views.pane(sch), (vec![sch, child], child));
    h.state_mut().activate_editor(&ctx, pcb);
    h.state_mut().preferences.selection_follow = SelectionFollow::Both;
    let land = pad(&h, "3");
    h.state_mut().select_inspection(pcb, vec![land], "replace").unwrap();
    h.run();
    assert_eq!(h.state().views.pane(sch), (vec![sch, child], sch), "the pane shows the sheet holding pin 1");
    let (center, followed_zoom) = camera(&h, sch);
    assert!(near(center, pin_1_at), "Follow centers pin 1 at {pin_1_at:?}, not at {center:?}");
    assert_eq!(followed_zoom, zoom);
    assert_eq!(h.state().views.active.id(), pcb);
    assert!(h.state().views.view(sch).unwrap().schematic.selection.is_empty());
    assert!(h.state().views.view(sch).unwrap().inspection.is_empty());
    assert_eq!(h.state().views.pending_reveals(), 0);

    park(&mut h, sch);
    let land = pad(&h, "2");
    h.state_mut().select_inspection(pcb, vec![land], "replace").unwrap();
    h.run();
    assert_eq!(h.state().views.pane(sch), (vec![sch, child], sch));
    let (center, _) = camera(&h, sch);
    assert!(near(center, pin_2_at), "Follow centers pin 2 at {pin_2_at:?}, not at {center:?}");
}

/// An unavailable counterpart moves no camera and no owner stands in: an unconnected pad leaves
/// its symbol off screen, an unassigned pin leaves the board alone, and Reveal reports its state.
#[test]
fn unavailable_counterparts_reveal_nothing_and_report_their_state() {
    let (mut h, sch, pcb) = fixture();
    let ctx = h.ctx.clone();
    h.state_mut().preferences.selection_follow = SelectionFollow::Both;
    park(&mut h, sch);
    park(&mut h, pcb);
    let (sch_parked, pcb_parked) = (placement(&h, sch), placement(&h, pcb));
    h.state_mut().activate_editor(&ctx, pcb);
    let land = pad(&h, "4");
    h.state_mut().select_inspection(pcb, vec![land], "replace").unwrap();
    h.run();
    assert_eq!(placement(&h, sch), sch_parked, "no R1 symbol stands in for the unconnected pad");

    h.state_mut().activate_editor(&ctx, sch);
    let (unassigned, _) = terminal(&h, "R2", "1");
    h.state_mut().select_inspection(sch, vec![unassigned], "replace").unwrap();
    h.run();
    h.state_mut().activate_editor(&ctx, pcb);
    h.run();
    reveal(&mut h);
    assert_eq!(placement(&h, pcb), pcb_parked);
    h.get_by_label("Pin R2.1 counterpart: unassigned");
}

/// With Follow selection on, an added pad inspection shows the sheet holding that pad's exact
/// pin even while the PCB pane keeps another footprint selected whose symbol is on the shown
/// sheet. The kept edit selection does not hold the pane, and it stays selected.
#[test]
fn follow_shows_the_inspected_pin_beside_a_kept_board_selection() {
    use crate::editor_view::DocumentTarget;
    use pcbcraft_engine::{PLACE_FOOTPRINT, sheets::CREATE_SHEET};

    let (mut h, sch, pcb) = fixture();
    let ctx = h.ctx.clone();
    edit(&mut h, CREATE_SHEET, json!({"name":"Power"}));
    let power = h.state().session.snapshot().unwrap().sheets().nth(1).unwrap().target;
    edit(&mut h, PLACE_SYMBOL, json!({"sheet":power.id(),"definition":"resistor","x_nm":0,"y_nm":0}));
    let (symbol, pin_at) = {
        let snapshot = h.state().session.snapshot().unwrap();
        let scoped = snapshot.for_sheet(power).unwrap();
        let symbol = scoped.symbols().last().unwrap();
        let terminal = *symbol.terminals().iter().find(|terminal| terminal.number() == "1").unwrap();
        (symbol.id(), scoped.terminal_position(terminal).unwrap())
    };
    edit(
        &mut h,
        PLACE_FOOTPRINT,
        json!({"sheet":power.id(),"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":20_000_000,"y_nm":0}),
    );
    let (board, kept, other) = {
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        let ids: Vec<_> = board.footprints().map(|footprint| footprint.id.clone()).collect();
        (board.target, ids[0].clone(), ids[ids.len() - 1].clone())
    };
    assert_ne!(kept, other);
    h.state_mut().set_selection_filters(pcb, &json!({"footprints":true,"pads":true})).unwrap();
    h.state_mut().activate_editor(&ctx, pcb);
    {
        let app = h.state_mut();
        app.views.select_board(std::collections::BTreeSet::from([kept.clone()]), &app.session, SelectionFollow::Off);
    }
    h.run();
    let root = h.state().session.project().unwrap().sheet_target();
    assert_eq!(h.state().views.view(sch).and_then(|view| view.target()), Some(DocumentTarget::Sheet(root)), "the pane shows R1's sheet");
    park(&mut h, sch);

    h.state_mut().preferences.selection_follow = SelectionFollow::Both;
    let land = Source::Pad(PadTarget { board, pad: pcbcraft_engine::board::Pad::parse(&other, "1").unwrap().on_board(board.board) });
    h.state_mut().select_inspection(pcb, vec![land], "add").unwrap();
    h.run();
    assert_eq!(h.state().views.view(pcb).unwrap().board.selection, std::collections::BTreeSet::from([kept]), "the edit selection is kept");
    let (_, shown) = h.state().views.pane(sch);
    assert_eq!(
        h.state().views.view(shown).and_then(|view| view.target()),
        Some(DocumentTarget::Sheet(power)),
        "the pane shows the inspected pin's sheet"
    );
    let (center, _) = camera(&h, shown);
    assert!(near(center, pin_at), "Follow centers the inspected pin at {pin_at:?}, not at {center:?}");
    assert_eq!(h.state().views.active.id(), pcb);
}

/// Keep R1's footprint selected in the PCB pane, park the schematic pane and turn Follow
/// selection on; returns the kept footprint.
fn keep_board_selection(h: &mut Harness<'_, PcbApp>, sch: ViewId, pcb: ViewId) -> String {
    let ctx = h.ctx.clone();
    let footprint = h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap().id.clone();
    h.state_mut().set_selection_filters(pcb, &json!({"footprints":true,"pads":true})).unwrap();
    h.state_mut().activate_editor(&ctx, pcb);
    {
        let app = h.state_mut();
        app.views.select_board(std::collections::BTreeSet::from([footprint.clone()]), &app.session, SelectionFollow::Off);
    }
    h.run();
    park(h, sch);
    h.state_mut().preferences.selection_follow = SelectionFollow::Both;
    footprint
}

/// While a pad inspection is active, Follow frames only its exact pin: R1's footprint kept
/// selected beside the added inspection of pad 3 is not framed with pin 1.
#[test]
fn follow_frames_only_the_inspected_pin_beside_a_kept_board_selection() {
    let (mut h, sch, pcb) = fixture();
    let (_, pin_1_at) = terminal(&h, "R1", "1");
    let footprint = keep_board_selection(&mut h, sch, pcb);
    let land = pad(&h, "3");
    h.state_mut().select_inspection(pcb, vec![land], "add").unwrap();
    h.run();
    let (center, _) = camera(&h, sch);
    assert!(near(center, pin_1_at), "Follow centers pin 1 at {pin_1_at:?}, not at {center:?}");
    assert_eq!(h.state().views.view(pcb).unwrap().board.selection, std::collections::BTreeSet::from([footprint]));
}

/// An added inspection without counterparts moves nothing, even beside a kept edit selection:
/// an unconnected pad does not follow R1's selected footprint to its symbol, and an unassigned
/// pin does not follow R1's selected symbol to its footprint.
#[test]
fn an_unavailable_inspection_does_not_follow_a_kept_selection() {
    let (mut h, sch, pcb) = fixture();
    let ctx = h.ctx.clone();
    keep_board_selection(&mut h, sch, pcb);
    let parked = placement(&h, sch);
    let unconnected = pad(&h, "4");
    h.state_mut().select_inspection(pcb, vec![unconnected], "add").unwrap();
    h.run();
    assert_eq!(placement(&h, sch), parked, "R1's footprint is not followed to its symbol");

    h.state_mut().preferences.selection_follow = SelectionFollow::Off;
    let symbol = {
        let project = h.state().session.project().unwrap();
        project.symbols().iter().find(|symbol| project.reference(symbol) == "R1").unwrap().id()
    };
    h.state_mut().set_selection_filters(sch, &json!({"symbols":true,"pins":true})).unwrap();
    h.state_mut().activate_editor(&ctx, sch);
    h.state_mut().select(pcbcraft_engine::selection::Selection { symbols: [symbol].into(), ..Default::default() });
    h.run();
    park(&mut h, pcb);
    let parked = placement(&h, pcb);
    h.state_mut().preferences.selection_follow = SelectionFollow::Both;
    let (unassigned, _) = terminal(&h, "R2", "1");
    h.state_mut().select_inspection(sch, vec![unassigned], "add").unwrap();
    h.run();
    assert_eq!(placement(&h, pcb), parked, "R1's symbol is not followed to its footprint");
    assert_eq!(h.state().views.view(sch).unwrap().schematic.selection.symbols.len(), 1);
}

/// A queued Follow from an inspection is dropped when the inspection is pruned before the
/// other pane paints: hiding every layer of pad 3 does not frame R1's kept footprint instead.
#[test]
fn a_pruned_inspection_does_not_follow_a_kept_selection() {
    let (mut h, sch, pcb) = fixture();
    let ctx = h.ctx.clone();
    keep_board_selection(&mut h, sch, pcb);
    let parked = placement(&h, sch);
    let land = pad(&h, "3");
    h.state_mut().select_inspection(pcb, vec![land], "add").unwrap();
    let layers: Vec<String> = {
        let project = h.state().session.project().unwrap();
        let target = h.state().views.view(pcb).unwrap().board.target.unwrap();
        project.board_view(target).unwrap().layers().iter().map(|record| record.id.to_string()).collect()
    };
    for layer in layers {
        h.state_mut().run_window_command(&ctx, "view.set_layer", &json!({"view":pcb.0,"layer":layer,"visible":false})).unwrap();
    }
    h.run();
    assert!(h.state().views.view(pcb).unwrap().inspection.is_empty(), "hiding the pad's layers prunes the inspection");
    assert_eq!(placement(&h, sch), parked, "R1's kept footprint is not followed to its symbol");
}

/// A net Follow does not depend on an inspection beside it: pruning the inspected pad before the
/// schematic pane paints still reveals the probed net there.
#[test]
fn a_pruned_inspection_keeps_a_queued_net_follow() {
    let (mut h, sch, pcb) = fixture();
    let ctx = h.ctx.clone();
    let [r1, r2] = ["R1", "R2"].map(|reference| {
        let project = h.state().session.project().unwrap();
        project.symbols().iter().find(|symbol| project.reference(symbol) == reference).unwrap().id().to_string()
    });
    let pin = |symbol: &str| json!({"symbol":symbol,"terminal":"1"});
    edit(&mut h, pcbcraft_engine::CONNECT_PINS, json!({"from":pin(&r1),"to":pin(&r2)}));
    let footprint = keep_board_selection(&mut h, sch, pcb);
    let parked = placement(&h, sch);
    let land = pad(&h, "3");
    h.state_mut().select_inspection(pcb, vec![land], "add").unwrap();
    let (revision, root) = (h.state().session.revision(), h.state().session.history_root_revision());
    let probe =
        json!({"view":pcb.0,"target":{"kind":"pad","footprint":footprint,"pad":"3"},"expected_revision":revision,"history_root_revision":root});
    h.state_mut().run_window_command(&ctx, "view.highlight_net", &probe).unwrap();
    let layers: Vec<String> = {
        let project = h.state().session.project().unwrap();
        let target = h.state().views.view(pcb).unwrap().board.target.unwrap();
        project.board_view(target).unwrap().layers().iter().map(|record| record.id.to_string()).collect()
    };
    for layer in layers {
        h.state_mut().run_window_command(&ctx, "view.set_layer", &json!({"view":pcb.0,"layer":layer,"visible":false})).unwrap();
    }
    h.run();
    assert!(h.state().views.view(pcb).unwrap().inspection.is_empty(), "hiding the pad's layers prunes the inspection");
    assert_ne!(placement(&h, sch), parked, "the probed net is revealed in the schematic pane");
}
