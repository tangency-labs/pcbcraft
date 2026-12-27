//! Align and distribute in the schematic Modify menu and the canvas context menu's Align
//! submenu, driven as an MCP client drives the editor: the menu rows are found through
//! `ui.handles` and chosen with named UI input.
use super::*;
use pcbcraft_engine::{CONNECT_PINS, PLACE_SYMBOL, schematic::GRID_NM as G, selection::Selection};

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
    live_input(h, json!({"window":0,"target":{"handle":handle}}));
}

/// Send one `ui.click` through live UI automation and wait until the input retires.
fn live_input(h: &mut Harness<'_, PcbApp>, click: Value) {
    let handle = click.to_string();
    command(h, "ui.click", click).unwrap();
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

/// Live targets under `prefix` that the open UI publishes, with whether each is enabled.
fn handles(h: &mut Harness<'_, PcbApp>, prefix: &str) -> Vec<(String, bool)> {
    let handles = command(h, "ui.handles", json!({"window":0,"prefix":prefix})).unwrap();
    handles["handles"].as_array().unwrap().iter().map(|item| (item["name"].as_str().unwrap().to_owned(), item["enabled"] == true)).collect()
}

/// Open the schematic canvas context menu with a right click on `symbol`'s origin, projected
/// through `ui.project` as an MCP client does.
fn open_canvas_menu(h: &mut Harness<'_, PcbApp>, symbol: &str) {
    let view = h.state().views.active.id().0;
    let at = h.state().session.project().unwrap().symbol(symbol).unwrap().position;
    let projected = command(h, "ui.project", json!({"view":view,"at":{"x_nm":at.x_nm,"y_nm":at.y_nm}})).unwrap();
    assert_eq!((projected["on_canvas"].clone(), projected["uncovered"].clone()), (json!(true), json!(true)), "{projected}");
    live_input(h, json!({"window":0,"button":"right","target":{"x":projected["x"],"y":projected["y"]}}));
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

/// Each wire's drawn route, in wire order.
fn wire_paths(h: &Harness<'_, PcbApp>) -> Vec<Vec<pcbcraft_engine::schematic::Point>> {
    let project = h.state().session.project().unwrap();
    project.wires().iter().map(|wire| project.wire_path(wire)).collect()
}

/// Whether every wire still starts and ends on a pin of one of `caps`.
fn wires_end_on_pins(h: &Harness<'_, PcbApp>, caps: &[String]) -> bool {
    let project = h.state().session.project().unwrap();
    let pins: Vec<_> = caps.iter().flat_map(|cap| project.symbol(cap).unwrap().pins()).collect();
    wire_paths(h).iter().all(|path| [path.first(), path.last()].into_iter().all(|end| end.is_some_and(|end| pins.contains(end))))
}

/// Right-clicking two selected symbols offers Align with the Modify menu's rows and rules; the
/// chosen row aligns them on the view's finer 25 mil grid as one undo step, and the wire
/// between them keeps both its pin ends.
#[test]
fn canvas_menu_aligns_selected_symbols_on_the_active_grid_through_named_input() {
    let half = G / 2;
    let (mut h, caps) = harness_with_capacitors_at(&[(0, 0), (4 * G, G), (12 * G, 0)]);
    // Tie the lower pins of the first two capacitors together.
    let pin = |h: &Harness<'_, PcbApp>, cap: &str| {
        let symbol = h.state().session.project().unwrap().symbol(cap).unwrap().clone();
        let mut pins: Vec<_> = symbol.terminals().into_iter().map(|t| t.number().to_owned()).zip(symbol.pins()).collect();
        pins.sort_by_key(|(_, at)| (at.y_nm, at.x_nm));
        pins.pop().unwrap().0
    };
    let (from, to) = (pin(&h, &caps[0]), pin(&h, &caps[1]));
    let app = h.state_mut();
    app.run(
        CONNECT_PINS,
        &json!({"from":{"symbol":caps[0],"terminal":from},"to":{"symbol":caps[1],"terminal":to},"expected_revision":app.session.revision()}),
    );
    assert_eq!(app.message, None);
    assert!(app.views.active.camera.set_snap_nm(half), "25 mil is an editor grid");
    let pair: Vec<String> = caps[..2].to_vec();
    app.select(Selection { symbols: pair.iter().cloned().collect(), ..Selection::default() });
    h.run();
    let (before, wires) = (h.state().session.project().unwrap().symbols().to_vec(), wire_paths(&h));
    assert!(!wires.is_empty() && wires_end_on_pins(&h, &caps));
    let revision = h.state().session.revision();

    let view = h.state().views.active.id().0;
    let scope = format!("canvas_menu:{view}:schematic:");
    open_canvas_menu(&mut h, &caps[0]);
    let align = format!("{scope}Align");
    assert!(handles(&mut h, &scope).contains(&(align.clone(), true)), "two symbols offer Align");
    live_click(&mut h, &align);
    let rows = handles(&mut h, &format!("{align}:"));
    for arrange in crate::ribbon::Arrange::ALL {
        let row = (format!("{align}:{}", arrange.label()), arrange.available(2));
        assert!(rows.contains(&row), "{row:?} in {rows:?}");
    }
    assert!(rows.contains(&(format!("{align}:Distribute Horizontally"), false)), "distributing needs three symbols");
    live_click(&mut h, &format!("{align}:Align to Horizontal Center"));
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1, "one edit");
    let project = h.state().session.project().unwrap();
    let at: Vec<_> = caps.iter().map(|cap| project.symbol(cap).unwrap().position).map(|at| (at.x_nm, at.y_nm)).collect();
    assert_eq!(at, [(0, half), (4 * G, half), (12 * G, 0)], "centered on the 25 mil grid; the unselected symbol stays");
    assert_eq!(wire_paths(&h).len(), wires.len());
    assert!(wires_end_on_pins(&h, &caps), "the wire follows both pins");

    command(&mut h, "edit.undo", json!({})).unwrap();
    h.run();
    assert_eq!(h.state().session.project().unwrap().symbols().to_vec(), before, "Undo restores the symbols in one step");
    assert_eq!(wire_paths(&h), wires, "and the wire");
}

/// Align is absent with fewer than two selected symbols: a single symbol's own menu does not
/// offer it, nor does a symbol and a wire selected together.
#[test]
fn canvas_menu_omits_align_for_a_single_selected_symbol() {
    let (mut h, caps) = harness_with_capacitors();
    let view = h.state().views.active.id().0;
    h.state_mut().select(Selection { symbols: [caps[0].clone()].into(), ..Selection::default() });
    h.run();
    open_canvas_menu(&mut h, &caps[0]);
    let symbol_menu = format!("canvas_menu:{view}:schematic:symbol:{}:", caps[0]);
    let rows = handles(&mut h, &format!("canvas_menu:{view}:"));
    assert!(rows.iter().any(|(name, _)| name == &format!("{symbol_menu}Rotate")), "{rows:?}");
    assert!(!rows.iter().any(|(name, _)| name.contains(":Align")), "{rows:?}");
    h.key_press(Key::Escape);
    h.run();

    let (from, to) = {
        let project = h.state().session.project().unwrap();
        let terminal = |cap: &str| project.symbol(cap).unwrap().terminals()[0].number().to_owned();
        (terminal(&caps[0]), terminal(&caps[2]))
    };
    let app = h.state_mut();
    app.run(
        CONNECT_PINS,
        &json!({"from":{"symbol":caps[0],"terminal":from},"to":{"symbol":caps[2],"terminal":to},"expected_revision":app.session.revision()}),
    );
    assert_eq!(app.message, None);
    let wire = app.session.project().unwrap().wires()[0].id();
    app.select(Selection { symbols: [caps[0].clone()].into(), wires: [wire].into(), ..Selection::default() });
    h.run();
    open_canvas_menu(&mut h, &caps[0]);
    let rows = handles(&mut h, &format!("canvas_menu:{view}:"));
    assert!(rows.contains(&(format!("canvas_menu:{view}:schematic:Delete selected items"), true)), "the group menu is open: {rows:?}");
    assert!(!rows.iter().any(|(name, _)| name.contains(":Align")), "{rows:?}");
}

/// A right click on a bus that is part of a larger selection opens the group menu with Delete
/// selected items, as it does on a selected symbol, rather than the empty-canvas menu (#1901).
#[test]
fn canvas_menu_on_a_selected_bus_opens_the_group_menu() {
    let (mut h, _) = harness_with_capacitors();
    let view = h.state().views.active.id().0;
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::buses::DRAW,
        &json!({"points":[{"x_nm":0,"y_nm":-10 * G},{"x_nm":12 * G,"y_nm":-10 * G}],"expected_revision":revision}),
    );
    assert_eq!(h.state().message, None);
    h.state_mut().select_all_schematic();
    h.run();
    assert_eq!(h.state().views.active.schematic.selection.buses.len(), 1);
    let projected = command(&mut h, "ui.project", json!({"view":view,"at":{"x_nm":6 * G,"y_nm":-10 * G}})).unwrap();
    assert_eq!((projected["on_canvas"].clone(), projected["uncovered"].clone()), (json!(true), json!(true)), "{projected}");
    live_input(&mut h, json!({"window":0,"button":"right","target":{"x":projected["x"],"y":projected["y"]}}));
    let rows = handles(&mut h, &format!("canvas_menu:{view}:"));
    assert!(rows.contains(&(format!("canvas_menu:{view}:schematic:Delete selected items"), true)), "the group menu is open: {rows:?}");
}
