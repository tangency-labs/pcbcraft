//! #61 `view.reveal_counterpart`: the PCB ribbon's Reveal as an addressed window command.
use super::*;

/// Run the Reveal window command on `view`, as a live MCP client does.
fn command(h: &mut Harness<'_, PcbApp>, view: u64) -> Result<(), String> {
    let ctx = h.ctx.clone();
    let result = h.state_mut().run_window_command(&ctx, "view.reveal_counterpart", &json!({"view":view}));
    h.run();
    result
}

/// Each view's edit selection and inspection, and the focused view.
fn selections(h: &Harness<'_, PcbApp>, sch: ViewId, pcb: ViewId) -> String {
    let app = h.state();
    let (sch, pcb) = (app.views.view(sch).unwrap(), app.views.view(pcb).unwrap());
    format!(
        "{:?} {:?} {:?} {:?} {:?} focus {}",
        sch.schematic.selection,
        sch.inspection,
        pcb.board.selection,
        pcb.inspection,
        pcb.schematic.selection,
        app.views.active.id().0
    )
}

/// Select R1's symbol in the schematic pane through `view.select`.
fn select_symbol(h: &mut Harness<'_, PcbApp>, sch: ViewId, reference: &str) {
    let ctx = h.ctx.clone();
    let id = {
        let project = h.state().session.project().unwrap();
        project.symbols().iter().find(|symbol| project.reference(symbol) == reference).unwrap().id().to_string()
    };
    h.state_mut().set_selection_filters(sch, &json!({"pins":false})).unwrap();
    h.state_mut().run_window_command(&ctx, "view.select", &json!({"view":sch.0,"items":{"symbols":[id],"wires":[]}})).unwrap();
    h.run();
}

/// The command is listed with the other view commands and takes only the view.
#[test]
fn the_reveal_command_is_in_the_window_catalog() {
    let catalog = crate::window_commands::window_catalog();
    let command = catalog.iter().find(|command| command["id"] == "view.reveal_counterpart").expect("view.reveal_counterpart is listed");
    assert_eq!(command["params"]["required"], json!(["view"]));
    assert_eq!(command["params"]["properties"].as_object().unwrap().len(), 1);
}

/// The command frames what the ribbon button frames in the PCB pane: the exact lands of an
/// inspected pin at the pane's zoom, with the same camera. Addressed to the pane while another
/// has focus, it centers the same lands. Focus, both views' selections and inspections, the
/// status bar and the document with its history stay as they were.
#[test]
fn the_reveal_command_frames_what_the_ribbon_button_frames() {
    let (mut h, sch, pcb) = fixture();
    let ctx = h.ctx.clone();
    let before = super::super::inspection_selection::document(&h);
    let lands = pads_mid(&h, "1", "3");
    let (pin_1, _) = terminal(&h, "R1", "1");
    h.state_mut().select_inspection(sch, vec![pin_1], "replace").unwrap();
    park(&mut h, pcb);
    h.state_mut().activate_editor(&ctx, pcb);
    h.run();
    reveal(&mut h);
    let by_button = placement(&h, pcb);
    assert!(near(camera(&h, pcb).0, lands));

    park(&mut h, pcb);
    let parked = placement(&h, pcb);
    assert_ne!(parked, by_button);
    command(&mut h, pcb.0).unwrap();
    assert_eq!(placement(&h, pcb), by_button, "the command and the button leave the same camera");

    // Unfocused, the pane has no cards over its canvas, so the same lands sit in its middle.
    park(&mut h, pcb);
    h.state_mut().activate_editor(&ctx, sch);
    h.run();
    let kept = selections(&h, sch, pcb);
    command(&mut h, pcb.0).unwrap();
    let (center, zoom) = camera(&h, pcb);
    assert!(near(center, lands), "the unfocused pane centers pads 1 and 3 at {lands:?}, not at {center:?}");
    assert_eq!(zoom, parked.1, "the zoom is kept");
    assert_eq!(selections(&h, sch, pcb), kept, "focus stays on the schematic pane and nothing is selected");
    assert_eq!(h.state().views.pending_reveals(), 0);
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    assert_eq!(super::super::inspection_selection::document(&h), before);
}

/// General Reveal: an ordinary symbol selection is revealed on the board like the button does,
/// and a footprint selection is revealed in an addressed schematic pane as Follow selection
/// pans it. Neither changes a selection, the focus or the document.
#[test]
fn the_reveal_command_follows_an_ordinary_selection_in_both_directions() {
    let (mut h, sch, pcb) = fixture();
    let ctx = h.ctx.clone();
    let before = super::super::inspection_selection::document(&h);
    select_symbol(&mut h, sch, "R1");
    park(&mut h, pcb);
    h.state_mut().activate_editor(&ctx, pcb);
    h.run();
    reveal(&mut h);
    let by_button = placement(&h, pcb);
    park(&mut h, pcb);
    assert_ne!(placement(&h, pcb), by_button);
    let kept = selections(&h, sch, pcb);
    command(&mut h, pcb.0).unwrap();
    assert_eq!(placement(&h, pcb), by_button);
    assert_eq!(selections(&h, sch, pcb), kept);

    let footprint = h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap().id.to_string();
    let pick = json!({"view":pcb.0,"footprints":[footprint]});
    h.state_mut().set_selection_filters(pcb, &json!({"pads":false})).unwrap();
    h.state_mut().preferences.selection_follow = SelectionFollow::Both;
    park(&mut h, sch);
    let parked = placement(&h, sch);
    h.state_mut().run_window_command(&ctx, "view.select_footprints", &pick).unwrap();
    h.run();
    let followed = placement(&h, sch);
    assert_ne!(followed, parked, "Follow selection pans the schematic pane to R1");

    h.state_mut().preferences.selection_follow = SelectionFollow::Off;
    park(&mut h, sch);
    let kept = selections(&h, sch, pcb);
    command(&mut h, sch.0).unwrap();
    assert_eq!(placement(&h, sch), followed, "the command reveals R1 where Follow selection does");
    assert_eq!(selections(&h, sch, pcb), kept);
    assert_eq!(h.state().views.pending_reveals(), 0);
    assert_eq!(super::super::inspection_selection::document(&h), before);
}

/// With no counterpart the command succeeds and moves nothing, as the button does: nothing
/// selected, a symbol without a footprint, and an inspected pin without lands, whose state goes
/// to the status bar exactly as the button reports it.
#[test]
fn the_reveal_command_moves_nothing_without_a_counterpart() {
    let (mut h, sch, pcb) = fixture();
    let ctx = h.ctx.clone();
    let before = super::super::inspection_selection::document(&h);
    park(&mut h, pcb);
    park(&mut h, sch);
    let (sch_parked, pcb_parked) = (placement(&h, sch), placement(&h, pcb));
    command(&mut h, pcb.0).unwrap();
    command(&mut h, sch.0).unwrap();
    assert_eq!((placement(&h, sch), placement(&h, pcb)), (sch_parked, pcb_parked), "nothing is highlighted");
    assert!(h.state().message.is_none());

    select_symbol(&mut h, sch, "R2");
    command(&mut h, pcb.0).unwrap();
    assert_eq!(placement(&h, pcb), pcb_parked, "R2 has no footprint");
    assert!(h.state().message.is_none());

    h.state_mut().set_selection_filters(sch, &json!({"pins":true})).unwrap();
    let (unassigned, _) = terminal(&h, "R2", "1");
    h.state_mut().select_inspection(sch, vec![unassigned], "replace").unwrap();
    h.state_mut().activate_editor(&ctx, pcb);
    h.run();
    reveal(&mut h);
    let by_button = h.state().message.clone();
    assert_eq!(by_button.as_deref(), Some("Pin R2.1 counterpart: unassigned"));
    h.state_mut().message = None;
    h.state_mut().activate_editor(&ctx, sch);
    h.run();
    command(&mut h, pcb.0).unwrap();
    assert_eq!(h.state().message, by_button, "the command reports the state the button reports");
    assert_eq!(placement(&h, pcb), pcb_parked);
    assert_eq!(h.state().views.pending_reveals(), 0);
    assert_eq!(super::super::inspection_selection::document(&h), before);
}

/// Unknown and closed views are refused with the shared stale-view reason, a pane without a
/// schematic or PCB canvas is refused, and a highlight whose source pane closed moves nothing.
/// No refusal moves a camera or changes the document.
#[test]
fn the_reveal_command_refuses_stale_views_and_ignores_a_closed_source() {
    let (mut h, sch, pcb) = fixture();
    let ctx = h.ctx.clone();
    let before = super::super::inspection_selection::document(&h);
    select_symbol(&mut h, sch, "R1");
    park(&mut h, pcb);
    let parked = placement(&h, pcb);
    assert_eq!(command(&mut h, 999).unwrap_err(), "There is no open view 999. Inspect the editor for the current view IDs.");
    assert!(h.state_mut().run_window_command(&ctx, "view.reveal_counterpart", &json!({})).is_err());
    assert!(h.state_mut().run_window_command(&ctx, "view.reveal_counterpart", &json!({"view":pcb.0,"zoom":1})).is_err());

    h.state_mut().activate_editor(&ctx, pcb);
    h.state_mut().run_window_command(&ctx, "app.set_workspace", &json!({"view":pcb.0,"workspace":"manufacturing","placement":"beside"})).unwrap();
    h.run();
    let other = h.state_mut().views.all_mut().find(|view| view.manufacturing.is_some()).unwrap().id();
    assert_eq!(command(&mut h, other.0).unwrap_err(), "Reveal needs a schematic or PCB Layout view. Inspect the editor for one.");
    h.state_mut().run_window_command(&ctx, "view.close", &json!({"view":other.0})).unwrap();
    h.run();
    assert_eq!(command(&mut h, other.0).unwrap_err(), format!("There is no open view {}. Inspect the editor for the current view IDs.", other.0));
    assert_eq!(placement(&h, pcb), parked, "a refused command moves nothing");

    h.state_mut().run_window_command(&ctx, "view.close", &json!({"view":sch.0})).unwrap();
    h.run();
    let parked = placement(&h, pcb);
    command(&mut h, pcb.0).unwrap();
    assert_eq!(placement(&h, pcb), parked, "the closed pane's selection is not revealed");
    assert_eq!(super::super::inspection_selection::document(&h), before);
}

/// The view `inspect_editor` reports as displayed by the pane holding `view`.
fn displayed(h: &Harness<'_, PcbApp>, view: ViewId) -> Value {
    let inspection = crate::window_commands::inspect_editor(h.state());
    let entry = inspection["views"].as_array().unwrap().iter().find(|entry| entry["id"] == view.0).unwrap();
    entry["displayed_view"].clone()
}

/// Add a Power sheet holding one more resistor with a placed footprint. Returns the sheet, the
/// schematic position of that resistor's pin 1 and the address of its land 1.
fn power_sheet(h: &mut Harness<'_, PcbApp>) -> (pcbcraft_engine::SheetTarget, pcbcraft_engine::schematic::Point, Source) {
    use pcbcraft_engine::{PLACE_FOOTPRINT, sheets::CREATE_SHEET};

    edit(h, CREATE_SHEET, json!({"name":"Power"}));
    let power = h.state().session.snapshot().unwrap().sheets().nth(1).unwrap().target;
    edit(h, PLACE_SYMBOL, json!({"sheet":power.id(),"definition":"resistor","x_nm":0,"y_nm":0}));
    let (symbol, pin_at) = {
        let snapshot = h.state().session.snapshot().unwrap();
        let scoped = snapshot.for_sheet(power).unwrap();
        let symbol = scoped.symbols().last().unwrap();
        let terminal = *symbol.terminals().iter().find(|terminal| terminal.number() == "1").unwrap();
        (symbol.id(), scoped.terminal_position(terminal).unwrap())
    };
    edit(
        h,
        PLACE_FOOTPRINT,
        json!({"sheet":power.id(),"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":20_000_000,"y_nm":0}),
    );
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    let footprint = board.footprints().last().unwrap();
    let land = Source::Pad(PadTarget {
        board: board.target,
        pad: pcbcraft_engine::board::Pad::parse(&footprint.id, "1").unwrap().on_board(board.target.board),
    });
    (power, pin_at, land)
}

/// A reveal that has to show another sheet displays it under another view ID in the same pane,
/// and the addressed view stays behind as a cached tab with its own camera. The inspection names
/// the displayed document on every view of the pane, at once and before the pan lands, so a
/// client can tell a sheet switch from a pan of the addressed view and from no move at all.
#[test]
fn the_reveal_command_names_the_sheet_view_it_shows() {
    let (mut h, sch, pcb) = fixture();
    let ctx = h.ctx.clone();
    let (power, pin_at, land) = power_sheet(&mut h);
    let before = super::super::inspection_selection::document(&h);
    park(&mut h, sch);
    let parked = camera(&h, sch);
    assert_eq!((displayed(&h, sch), displayed(&h, pcb)), (json!(sch.0), json!(pcb.0)), "each pane displays its only document");

    // Nothing is highlighted: no move, and the pane still displays the addressed view.
    command(&mut h, sch.0).unwrap();
    assert_eq!((displayed(&h, sch), camera(&h, sch)), (json!(sch.0), parked));

    h.state_mut().select_inspection(pcb, vec![land], "replace").unwrap();
    h.run();
    assert_eq!(displayed(&h, sch), json!(sch.0), "Follow selection is off");
    h.state_mut().run_window_command(&ctx, "view.reveal_counterpart", &json!({"view":sch.0})).unwrap();
    let (_, shown) = h.state().views.pane(sch);
    assert_ne!(shown, sch, "the Power sheet is another document of the pane");
    assert_eq!((displayed(&h, sch), displayed(&h, shown)), (json!(shown.0), json!(shown.0)), "named before the pan lands");
    assert_eq!(h.state().views.pending_reveals(), 1, "the pan waits for the sheet's next paint");
    h.run();
    assert_eq!(h.state().views.pending_reveals(), 0);
    assert_eq!((displayed(&h, sch), displayed(&h, shown), displayed(&h, pcb)), (json!(shown.0), json!(shown.0), json!(pcb.0)));
    let inspection = crate::window_commands::inspect_editor(h.state());
    let entry = inspection["views"].as_array().unwrap().iter().find(|entry| entry["id"] == shown.0).unwrap();
    assert_eq!(entry["sheet_id"], json!(power.id()));
    assert!(near(camera(&h, shown).0, pin_at), "the shown sheet centers the pin at {pin_at:?}, not at {:?}", camera(&h, shown).0);
    assert_eq!(camera(&h, sch), parked, "the addressed view keeps its camera as a cached tab");

    // Addressed again by its cached ID, the pane keeps the sheet and the pin where they are.
    let revealed = camera(&h, shown);
    command(&mut h, sch.0).unwrap();
    assert_eq!((displayed(&h, sch), camera(&h, shown), camera(&h, sch)), (json!(shown.0), revealed, parked));
    assert_eq!(h.state().views.active.id(), shown, "focus stays in the schematic pane, on the sheet it displays");
    assert_eq!(super::super::inspection_selection::document(&h), before);
}

/// A cached sheet's ID addresses the document its pane displays, as the ribbon button acts on
/// its pane. The reveal starts from the displayed sheet and shows the cached sheet again when
/// that one holds the counterpart, and the pane's focus follows the document it displays.
#[test]
fn the_reveal_command_addressed_to_a_cached_sheet_reveals_in_its_pane() {
    let (mut h, sch, pcb) = fixture();
    let (_, _, land) = power_sheet(&mut h);
    let before = super::super::inspection_selection::document(&h);
    h.state_mut().select_inspection(pcb, vec![land], "replace").unwrap();
    h.run();
    command(&mut h, sch.0).unwrap();
    let (_, shown) = h.state().views.pane(sch);
    assert_ne!(shown, sch);
    assert_eq!((displayed(&h, sch), h.state().views.active.id()), (json!(shown.0), shown), "the focused pane displays the Power sheet");

    // R1's pin is on the root sheet, now a cached document of the pane.
    let (_, pin_at) = terminal(&h, "R1", "1");
    let land = pad(&h, "1");
    h.state_mut().select_inspection(pcb, vec![land], "replace").unwrap();
    h.run();
    park(&mut h, sch);
    park(&mut h, shown);
    let parked = camera(&h, shown);
    command(&mut h, sch.0).unwrap();
    assert_eq!((displayed(&h, sch), displayed(&h, shown)), (json!(sch.0), json!(sch.0)), "the pane shows the root sheet again");
    assert!(near(camera(&h, sch).0, pin_at), "the root sheet centers R1's pin at {pin_at:?}, not at {:?}", camera(&h, sch).0);
    assert_eq!(camera(&h, shown), parked, "the Power sheet keeps its camera as a cached document");
    assert_eq!(h.state().views.active.id(), sch, "focus follows the document the pane displays");
    let inspection = crate::window_commands::inspect_editor(h.state());
    assert!(inspection["windows"].as_array().unwrap().iter().any(|window| window["focused_view"] == sch.0), "{}", inspection["windows"]);

    // Addressed by the other cached ID, the displayed root sheet pans in place.
    park(&mut h, sch);
    command(&mut h, shown.0).unwrap();
    assert_eq!(displayed(&h, shown), json!(sch.0));
    assert!(near(camera(&h, sch).0, pin_at));
    assert_eq!(camera(&h, shown), parked);
    assert_eq!(h.state().views.pending_reveals(), 0);
    assert_eq!(super::super::inspection_selection::document(&h), before);
}

/// A camera command that reaches a newly shown sheet before its first paint wins: `view.center`
/// and `view.fit` drop the reveal still waiting for that paint, so it cannot move the view again.
#[test]
fn a_camera_command_wins_over_a_reveal_waiting_for_its_sheet() {
    for (id, extra) in [("view.center", json!({"at":{"x_nm":50_000_000,"y_nm":50_000_000}})), ("view.fit", json!({}))] {
        let (mut h, sch, pcb) = fixture();
        let ctx = h.ctx.clone();
        let (_, pin_at, land) = power_sheet(&mut h);
        h.state_mut().select_inspection(pcb, vec![land], "replace").unwrap();
        h.run();
        h.state_mut().run_window_command(&ctx, "view.reveal_counterpart", &json!({"view":sch.0})).unwrap();
        let (_, shown) = h.state().views.pane(sch);
        assert_ne!(shown, sch);
        assert_eq!(h.state().views.pending_reveals(), 1, "the pan waits for the sheet's next paint");
        let mut params = extra;
        params["view"] = json!(shown.0);
        h.state_mut().run_window_command(&ctx, id, &params).unwrap();
        assert_eq!(h.state().views.pending_reveals(), 0, "{id} drops the waiting reveal");
        h.run();
        if id == "view.center" {
            let (center, _) = camera(&h, shown);
            assert!(!near(center, pin_at), "the view stays where view.center put it, not on the pin at {center:?}");
        }
    }
}

/// Zoom to selection on a cached sheet that a reveal shows again also wins: its framing is not
/// displaced by the reveal still waiting for that sheet's paint.
#[test]
fn zoom_to_selection_wins_over_a_reveal_waiting_for_a_cached_sheet() {
    let (mut h, sch, pcb) = fixture();
    let ctx = h.ctx.clone();
    let (power, _, land) = power_sheet(&mut h);
    h.state_mut().select_inspection(pcb, vec![land], "replace").unwrap();
    h.run();
    command(&mut h, sch.0).unwrap();
    let (_, shown) = h.state().views.pane(sch);
    assert_ne!(shown, sch);
    let symbol = h.state().session.snapshot().unwrap().for_sheet(power).unwrap().symbols().last().unwrap().id().to_string();
    h.state_mut().set_selection_filters(shown, &json!({"pins":false})).unwrap();
    h.state_mut().run_window_command(&ctx, "view.select", &json!({"view":shown.0,"items":{"symbols":[symbol],"wires":[]}})).unwrap();
    h.run();

    // Back to the root sheet, so the Power sheet is a cached document that keeps its selection.
    let r1 = pad(&h, "1");
    h.state_mut().select_inspection(pcb, vec![r1], "replace").unwrap();
    h.run();
    command(&mut h, shown.0).unwrap();
    assert_eq!(displayed(&h, shown), json!(sch.0));

    h.state_mut().select_inspection(pcb, vec![land], "replace").unwrap();
    h.run();
    h.state_mut().run_window_command(&ctx, "view.reveal_counterpart", &json!({"view":sch.0})).unwrap();
    assert_eq!((displayed(&h, sch), h.state().views.pending_reveals()), (json!(shown.0), 1), "the pan waits for the cached sheet's paint");
    h.state_mut().run_window_command(&ctx, "view.zoom_to_selection", &json!({"view":shown.0})).unwrap();
    assert_eq!(h.state().views.pending_reveals(), 0, "the framing drops the waiting reveal");
}
