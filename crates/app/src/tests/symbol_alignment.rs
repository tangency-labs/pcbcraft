//! Align and distribute in the schematic Modify menu, driven as an MCP client drives the editor:
//! the menu rows are found through `ui.handles` and chosen with named UI input.
use super::*;
use pcbcraft_engine::{PLACE_SYMBOL, schematic::GRID_NM as G, selection::Selection};

/// Run an engine or UI command through the live editor dispatcher, as the MCP endpoint does.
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

/// Click a named control through live UI automation and wait until the input retires.
fn live_click(h: &mut Harness<'_, PcbApp>, handle: &str) {
    command(h, "ui.click", json!({"window":0,"target":{"handle":handle}})).unwrap();
    let ctx = h.ctx.clone();
    for _ in 0..32 {
        let mut raw = std::mem::take(h.input_mut());
        h.state_mut().automation_input(&ctx, &mut raw);
        *h.input_mut() = raw;
        h.step();
        let status = command(h, "ui.inspect", Value::Null).unwrap();
        if status["operation"]["state"] != "pending" {
            assert_eq!(status["operation"]["state"], "completed", "{status}");
            h.run();
            return;
        }
    }
    panic!("Input did not retire: {handle}");
}

/// Whether the open Modify menu publishes `label` as a live target, and whether it is enabled.
fn menu_row(h: &mut Harness<'_, PcbApp>, label: &str) -> Option<bool> {
    let handles = command(h, "ui.handles", json!({"window":0,"prefix":"toolbar:Modify:menu:"})).unwrap();
    let name = format!("toolbar:Modify:menu:{label}");
    handles["handles"].as_array().unwrap().iter().find(|item| item["name"] == name.as_str()).map(|item| item["enabled"] == true)
}

/// Three capacitors at (0, 0), (4, 2) and (12, 0) grid steps with live control running.
fn harness_with_capacitors() -> (Harness<'static, PcbApp>, Vec<String>) {
    harness_with_capacitors_at(&[(0, 0), (4 * G, 2 * G), (12 * G, 0)])
}

/// Capacitors at `origins`, in nanometres, with live control running.
fn harness_with_capacitors_at(origins: &[(i64, i64)]) -> (Harness<'static, PcbApp>, Vec<String>) {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({"name":"Arrange"}));
    for &(x, y) in origins {
        app.run(PLACE_SYMBOL, &json!({"definition":"capacitor","x_nm":x,"y_nm":y,"expected_revision":app.session.revision()}));
        assert_eq!(app.message, None);
    }
    let caps: Vec<_> = app.session.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_max_steps(64).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    (h, caps)
}

/// The symbols' origins in grid steps, in placement order.
fn origins(h: &Harness<'_, PcbApp>, caps: &[String]) -> Vec<(i64, i64)> {
    let project = h.state().session.project().unwrap();
    caps.iter().map(|cap| project.symbol(cap).unwrap().position).map(|at| (at.x_nm / G, at.y_nm / G)).collect()
}

/// Modify › Distribute Horizontally and Align to Top publish live targets, are disabled until
/// enough symbols are selected, and each runs as one undo step through the shared commands.
#[test]
fn modify_menu_aligns_and_distributes_selected_symbols_through_named_input() {
    let (mut h, caps) = harness_with_capacitors();
    h.state_mut().select(Selection { symbols: caps[..2].iter().cloned().collect(), ..Selection::default() });
    h.run();
    live_click(&mut h, "toolbar:Modify:menu");
    assert_eq!(menu_row(&mut h, "Align to Top"), Some(true), "two symbols can be aligned");
    assert_eq!(menu_row(&mut h, "Distribute Horizontally"), Some(false), "distributing needs three symbols");
    h.key_press(Key::Escape);
    h.run();

    h.state_mut().select(Selection { symbols: caps.iter().cloned().collect(), ..Selection::default() });
    h.run();
    let revision = h.state().session.revision();
    live_click(&mut h, "toolbar:Modify:menu");
    assert_eq!(menu_row(&mut h, "Distribute Horizontally"), Some(true));
    live_click(&mut h, "toolbar:Modify:menu:Distribute Horizontally");
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "one edit");
    assert_eq!(origins(&h, &caps), [(0, 0), (6, 2), (12, 0)]);

    live_click(&mut h, "toolbar:Modify:menu");
    live_click(&mut h, "toolbar:Modify:menu:Align to Top");
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 2);
    assert_eq!(origins(&h, &caps), [(0, 0), (6, 0), (12, 0)]);

    command(&mut h, "edit.undo", json!({})).unwrap();
    h.run();
    assert_eq!(origins(&h, &caps), [(0, 0), (6, 2), (12, 0)], "Undo restores one step");
}

/// Align and distribute follow the view's schematic grid. On a 25 mil grid the horizontal
/// center of two symbols 50 mil apart stays at 25 mil instead of rounding to the 50 mil grid,
/// in a dry run of the request the menu builds and in the edit the menu applies. MCP asks for
/// the same spacing with `grid_nm`; without it the 50 mil grid applies, so headless calls stay
/// deterministic, and a 25 mil pitch is refused there but accepted with `grid_nm`. The engine
/// accepts exactly the editor's spacing range.
#[test]
fn modify_menu_follows_a_finer_schematic_grid_and_mcp_can_name_it() {
    let half = G / 2;
    let (mut h, caps) = harness_with_capacitors_at(&[(0, 0), (4 * G, 2 * half), (8 * G, 0)]);
    let pair: Vec<String> = caps[..2].to_vec();
    // The pair is 50 mil apart vertically, so its center is 25 mil below the first symbol.
    let nm = |h: &Harness<'_, PcbApp>| -> Vec<(i64, i64)> {
        let project = h.state().session.project().unwrap();
        caps.iter().map(|cap| project.symbol(cap).unwrap().position).map(|at| (at.x_nm, at.y_nm)).collect()
    };
    assert_eq!(nm(&h)[1], (4 * G, G));
    let range = pcbcraft_chrome::grid::SPACING_RANGE_NM;
    let engine = pcbcraft_engine::schematic::align::MIN_GRID_NM..=pcbcraft_engine::schematic::align::MAX_GRID_NM;
    assert_eq!(engine, range, "grid_nm accepts the editor's snap spacing range");
    assert!(h.state_mut().views.active.camera.set_snap_nm(half), "25 mil is an editor grid");

    // MCP: the default grid rounds the 25 mil center up to 50 mil; grid_nm keeps it.
    let request = json!({"symbols":pair,"axis":"y","anchor":"center","dry_run":true,"expected_revision":h.state().session.revision()});
    let default = command(&mut h, pcbcraft_engine::schematic::align::ALIGN_SYMBOLS, request.clone()).unwrap();
    let mut finer_request = request.clone();
    finer_request["grid_nm"] = json!(half);
    let finer = command(&mut h, pcbcraft_engine::schematic::align::ALIGN_SYMBOLS, finer_request).unwrap();
    let preview = |reply: &Value| reply["arrangement"]["symbols"][0]["to"]["y_nm"].as_i64().unwrap_or_else(|| panic!("{reply}"));
    assert_eq!(preview(&default), G, "the 50 mil default rounds the center up");
    assert_eq!(preview(&finer), half, "a 25 mil grid keeps it");
    assert_eq!(finer["arrangement"]["grid_nm"], half);

    // A 25 mil pitch needs the finer grid.
    let distribute = json!({"symbols":caps,"axis":"x","pitch_nm":half,"dry_run":true,"expected_revision":h.state().session.revision()});
    let refused = command(&mut h, pcbcraft_engine::schematic::align::DISTRIBUTE_SYMBOLS, distribute.clone()).unwrap_err();
    assert!(refused.contains("pitch_nm must be a positive multiple of the 1270000 nm arrangement grid"), "{refused}");
    let mut distribute = distribute;
    distribute["grid_nm"] = json!(half);
    command(&mut h, pcbcraft_engine::schematic::align::DISTRIBUTE_SYMBOLS, distribute).unwrap();

    // The menu sends the view's grid: a dry run of its request previews the 25 mil center,
    // and choosing the row applies that same center.
    h.state_mut().select(Selection { symbols: pair.iter().cloned().collect(), ..Selection::default() });
    h.run();
    let selected = h.state().views.active.schematic.selection.symbols.clone();
    let (id, mut menu_request) = crate::ribbon::Arrange::CenterY.request(&selected, h.state().views.active.camera.snap_nm());
    assert_eq!(menu_request["grid_nm"], half);
    menu_request["dry_run"] = json!(true);
    menu_request["expected_revision"] = json!(h.state().session.revision());
    let menu_preview = command(&mut h, id, menu_request).unwrap();
    assert_eq!(preview(&menu_preview), half);
    let revision = h.state().session.revision();
    live_click(&mut h, "toolbar:Modify:menu");
    live_click(&mut h, "toolbar:Modify:menu:Align to Horizontal Center");
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(&nm(&h)[..2], [(0, half), (4 * G, half)]);
}
