//! Folding Project Browser rows over live MCP (#61): `window.set_browser_node` folds or expands
//! one row as its disclosure arrow does, and `inspect_editor` lists the folding rows each
//! window's Browser shows as `browser_nodes`. Neither touches the project, its unsaved mark,
//! its history, the selection or the keyboard focus.
use super::*;

const COMMAND: &str = "window.set_browser_node";

/// Rows of the chain fixture's tree that a fold can hide.
const ROWS: [&str; 7] = ["Main", "Symbols", "R1  R", "R2  R", "R3  R", "Net-0001", "Net-0002"];

/// Send one command through the production live dispatcher, as an attached client does, then
/// paint so the tree settles as it does after a click.
fn live(h: &mut Harness<'_, PcbApp>, id: &str, params: Value) -> Result<Value, String> {
    let result = undrawn(h, id, params);
    h.run();
    result
}

/// Send one command as [`live`] does, without the paint that follows it. A minimized or covered
/// window runs its commands this way, on passes that draw nothing.
fn undrawn(h: &mut Harness<'_, PcbApp>, id: &str, params: Value) -> Result<Value, String> {
    let ctx = h.ctx.clone();
    pcbcraft_mcp::live::call_editor(
        &mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx },
        &json!({"method":"engine.execute","params":{"command":id,"params":params}}),
    )
    .map_err(|failure| failure.to_string())
}

/// The folding rows `inspect_editor` reports for the main window, as address and state.
fn nodes(h: &Harness<'_, PcbApp>) -> Vec<(String, bool)> {
    let window = crate::window_commands::inspect_editor(h.state())["windows"][0].clone();
    assert_eq!(window["browser_nodes_omitted"], 0, "the fixture's tree fits the reported rows");
    window["browser_nodes"]
        .as_array()
        .expect("each window reports browser_nodes")
        .iter()
        .map(|row| (row["node"].as_str().unwrap().to_owned(), row["open"].as_bool().unwrap()))
        .collect()
}

/// The same rows by kind, so two projects with their own sheet IDs compare equal.
fn kinds(h: &Harness<'_, PcbApp>) -> Vec<(String, bool)> {
    nodes(h).into_iter().map(|(node, open)| (node.split(':').next().unwrap_or_default().to_owned(), open)).collect()
}

/// The ID of the sheet the main window's focused view shows.
fn sheet_id(h: &Harness<'_, PcbApp>) -> String {
    crate::window_commands::inspect_editor(h.state())["views"][0]["sheet_id"].as_str().unwrap().to_owned()
}

/// The fixture rows the Browser shows now.
fn shown(h: &Harness<'_, PcbApp>) -> Vec<&'static str> {
    ROWS.into_iter().filter(|row| h.query_all_by_label(row).next().is_some()).collect()
}

/// The project's revision, unsaved mark, history and the view's selection.
fn document(h: &Harness<'_, PcbApp>) -> (u64, bool, Value, Value, String) {
    let app = h.state();
    let inspected = app.session.inspect();
    (
        app.session.revision(),
        app.files.dirty(&app.session),
        inspected["can_undo"].clone(),
        inspected["can_redo"].clone(),
        format!("{:?}", app.views.active.schematic.selection),
    )
}

/// `count` resistors in rows of ten, each wired to the next, with the first one selected.
fn resistors(count: i64) -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.session.execute("project.new", &json!({"name": "chain"})).unwrap();
    for index in 0..count {
        let revision = app.session.revision();
        app.session
            .execute(
                pcbcraft_engine::PLACE_RESISTOR,
                &json!({"x_nm": index % 10 * 20_000_000, "y_nm": index / 10 * 20_000_000, "expected_revision": revision}),
            )
            .unwrap();
    }
    let symbols = symbol_ids(&app);
    for pair in symbols.windows(2) {
        let revision = app.session.revision();
        let wire = json!({"from": {"symbol": pair[0], "terminal": "2"}, "to": {"symbol": pair[1], "terminal": "1"}, "expected_revision": revision});
        app.session.execute(pcbcraft_engine::CONNECT_PINS, &wire).unwrap();
    }
    let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(1000.0, 700.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.state_mut().select(Selection::one_symbol(symbols[0].clone()));
    h.run();
    h
}

/// The schematic's symbol IDs in project order.
fn symbol_ids(app: &PcbApp) -> Vec<String> {
    app.session.inspect()["project"]["schematic"]["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .map(|symbol| symbol["id"].as_str().unwrap().to_owned())
        .collect()
}

/// Three resistors in a chain: one sheet with three symbols and two connected nets.
fn chain() -> Harness<'static, PcbApp> {
    let h = resistors(3);
    assert_eq!(shown(&h), ["Main", "Symbols"], "the sheet is open and its lists start folded");
    h
}

/// The command shows and hides the rows the row's disclosure arrow shows and hides, and
/// `inspect_editor` reports the same rows and states from either side. A sheet folded and
/// expanded again keeps the folds below it. The command takes no keyboard focus, where a
/// click focuses the arrow, and leaves the project, its revision, its unsaved mark, its
/// history and the selection unchanged.
#[test]
fn the_command_folds_and_expands_as_the_disclosure_arrow_does() {
    let mut clicked = chain();
    let mut sent = chain();
    let sheet = sheet_id(&sent);
    let node = |kind: &str| format!("{kind}:{sheet}");
    assert_eq!(
        nodes(&sent),
        [("project".to_owned(), true), ("sheets".to_owned(), true), (node("sheet"), true), (node("symbols"), false), (node("nets"), false)],
        "inspection lists the folding rows the Browser shows, top to bottom"
    );
    let project = sent.state().session.snapshot().unwrap();
    let before = document(&sent);

    sent.get_by_label("Expand Nets").focus();
    sent.run();
    assert!(sent.get_by_label("Expand Nets").is_focused(), "another row's arrow holds the keyboard focus");
    click(&mut clicked, "Expand Symbols");
    live(&mut sent, COMMAND, json!({"window": 0, "node": node("symbols"), "open": true})).unwrap();
    assert!(sent.get_by_label("Expand Nets").is_focused(), "the command leaves the keyboard focus where it was");
    assert_eq!(shown(&sent), ["Main", "Symbols", "R1  R", "R2  R", "R3  R"], "the command expands the list");
    assert_eq!(shown(&sent), shown(&clicked), "the command and the arrow show the same rows");
    assert_eq!(kinds(&sent), kinds(&clicked), "inspection reports the same states from either side");
    assert!(clicked.get_by_label("Collapse Symbols").is_focused(), "a click focuses the arrow");
    assert!(!sent.get_by_label("Collapse Symbols").is_focused(), "the command takes no keyboard focus");

    live(&mut sent, COMMAND, json!({"window": 0, "node": node("symbols"), "open": true})).unwrap();
    assert_eq!(shown(&sent), shown(&clicked), "expanding an expanded row keeps it expanded");

    click(&mut clicked, "Expand Nets");
    live(&mut sent, COMMAND, json!({"window": 0, "node": node("nets"), "open": true})).unwrap();
    assert_eq!(shown(&sent), ROWS);
    assert_eq!((shown(&sent), kinds(&sent)), (shown(&clicked), kinds(&clicked)));

    click(&mut clicked, "Collapse Symbols");
    live(&mut sent, COMMAND, json!({"window": 0, "node": node("symbols"), "open": false})).unwrap();
    assert_eq!(shown(&sent), ["Main", "Symbols", "Net-0001", "Net-0002"], "the command folds the list");
    assert_eq!((shown(&sent), kinds(&sent)), (shown(&clicked), kinds(&clicked)));

    click(&mut clicked, "Collapse Main");
    live(&mut sent, COMMAND, json!({"window": 0, "node": node("sheet"), "open": false})).unwrap();
    assert_eq!(shown(&sent), ["Main"], "a folded sheet hides its lists");
    assert_eq!(nodes(&sent), [("project".to_owned(), true), ("sheets".to_owned(), true), (node("sheet"), false)]);
    assert_eq!((shown(&sent), kinds(&sent)), (shown(&clicked), kinds(&clicked)));

    click(&mut clicked, "Expand Main");
    live(&mut sent, COMMAND, json!({"window": 0, "node": node("sheet"), "open": true})).unwrap();
    assert_eq!(shown(&sent), ["Main", "Symbols", "Net-0001", "Net-0002"], "the lists keep their own folds");
    assert_eq!((shown(&sent), kinds(&sent)), (shown(&clicked), kinds(&clicked)));

    assert!(std::sync::Arc::ptr_eq(&project, &sent.state().session.snapshot().unwrap()));
    assert_eq!(document(&sent), before);
}

/// The command is refused, with the tree and the document as they were, for an address the
/// Browser does not show: an unknown or stale one, a row of the other workspace, a row that
/// does not fold and a row under a folded parent. It is also refused for a window that is not
/// open, for parameters that do not fit, and while the card is folded to its header or
/// closed, and while Home covers the window. A closed, folded or covered card reports no rows
/// and keeps its folds.
#[test]
fn a_refused_fold_changes_nothing() {
    let mut h = chain();
    let sheet = sheet_id(&h);
    let symbol = symbol_ids(h.state())[0].clone();
    live(&mut h, COMMAND, json!({"window": 0, "node": format!("nets:{sheet}"), "open": true})).unwrap();
    let rows = nodes(&h);
    let project = h.state().session.snapshot().unwrap();
    let before = document(&h);

    for (params, reason) in [
        (json!({"window": 0, "node": "symbols:00000000-0000-0000-0000-000000000000", "open": true}), "shows no folding row"),
        (json!({"window": 0, "node": "boards", "open": false}), "shows no folding row"),
        (json!({"window": 0, "node": format!("pins:{sheet}:{symbol}"), "open": true}), "shows no folding row"),
        (json!({"window": 0, "node": format!("net:{sheet}:Net-0001"), "open": false}), "shows no folding row"),
        (json!({"window": 0, "node": "sheets\nproject", "open": false}), "\\n"),
        (json!({"window": 7, "node": "sheets", "open": false}), "There is no open window 7"),
        (json!({"window": 0, "node": "sheets"}), "needs `open`"),
        (json!({"window": 0, "open": false}), "needs `node`"),
        (json!({"window": 0, "node": "", "open": true}), "must be 1 to 128 characters"),
        (json!({"window": 0, "node": "s".repeat(129), "open": true}), "must be 1 to 128 characters"),
        (json!({"window": 0, "node": "sheets", "open": "no"}), "must be true or false"),
        (json!({"window": 0, "node": "sheets", "open": false, "view": 1}), "has no parameter `view`"),
    ] {
        let refused = live(&mut h, COMMAND, params.clone()).unwrap_err();
        assert!(refused.contains(reason), "{params}: {refused}");
        assert!(refused.len() < 400, "a refusal stays short: {refused}");
        assert_eq!(nodes(&h), rows, "{params} changed the tree");
    }

    live(&mut h, COMMAND, json!({"window": 0, "node": format!("sheet:{sheet}"), "open": false})).unwrap();
    let refused = live(&mut h, COMMAND, json!({"window": 0, "node": format!("nets:{sheet}"), "open": false})).unwrap_err();
    assert!(refused.contains("shows no folding row"), "a row under a folded sheet is not shown: {refused}");
    live(&mut h, COMMAND, json!({"window": 0, "node": format!("sheet:{sheet}"), "open": true})).unwrap();
    assert_eq!(nodes(&h), rows, "the refused fold left the list expanded");

    click(&mut h, "Collapse Browser");
    let refused = live(&mut h, COMMAND, json!({"window": 0, "node": "sheets", "open": false})).unwrap_err();
    assert!(refused.contains("Expand the Browser"), "{refused}");
    assert!(nodes(&h).is_empty(), "a card folded to its header shows no rows");
    click(&mut h, "Expand Browser");
    live(&mut h, "window.set_panel", json!({"window": 0, "panel": "browser", "open": false})).unwrap();
    let refused = live(&mut h, COMMAND, json!({"window": 0, "node": "sheets", "open": false})).unwrap_err();
    assert!(refused.contains("Open the Browser"), "{refused}");
    assert!(nodes(&h).is_empty(), "a closed card shows no rows");

    live(&mut h, "window.set_panel", json!({"window": 0, "panel": "browser", "open": true})).unwrap();
    live(&mut h, "app.set_home", json!({"shown": true})).unwrap();
    let refused = live(&mut h, COMMAND, json!({"window": 0, "node": "sheets", "open": false})).unwrap_err();
    assert!(refused.contains("Home is showing"), "{refused}");
    assert!(nodes(&h).is_empty(), "Home covers the tree");
    live(&mut h, "app.set_home", json!({"shown": false})).unwrap();
    assert_eq!(nodes(&h), rows, "the reopened card shows its rows folded as before");
    assert_eq!(shown(&h), ["Main", "Symbols", "Net-0001", "Net-0002"]);
    assert!(std::sync::Arc::ptr_eq(&project, &h.state().session.snapshot().unwrap()));
    assert_eq!(document(&h), before);
}

/// A window that is not drawn still runs its commands, so a fold takes the rows below it out
/// of the reported rows at once, and a row hidden that way is refused before any paint, as it
/// is after one. A row expanded while nothing draws lists the rows below it after the next draw.
#[test]
fn a_fold_hides_the_rows_below_it_before_the_next_draw() {
    let mut h = chain();
    let sheet = sheet_id(&h);
    let node = |kind: &str| format!("{kind}:{sheet}");
    let rows = nodes(&h);
    let folded = [("project".to_owned(), true), ("sheets".to_owned(), true), (node("sheet"), false)];

    undrawn(&mut h, COMMAND, json!({"window": 0, "node": node("sheet"), "open": false})).unwrap();
    assert_eq!(nodes(&h), folded, "the folded sheet's lists leave the reported rows at once");
    let refused = undrawn(&mut h, COMMAND, json!({"window": 0, "node": node("symbols"), "open": true})).unwrap_err();
    assert!(refused.contains("shows no folding row"), "a row under the folded sheet is refused before any paint: {refused}");
    undrawn(&mut h, COMMAND, json!({"window": 0, "node": node("sheet"), "open": true})).unwrap();
    assert_eq!(
        nodes(&h),
        [folded[0].clone(), folded[1].clone(), (node("sheet"), true)],
        "the expanded sheet lists the rows below it only after the next draw"
    );
    h.run();
    assert_eq!(nodes(&h), rows, "the next draw lists the expanded sheet's rows, folded as before");
    assert_eq!(shown(&h), ["Main", "Symbols"], "the refused command left Symbols folded");

    undrawn(&mut h, COMMAND, json!({"window": 0, "node": "project", "open": false})).unwrap();
    assert_eq!(nodes(&h), [("project".to_owned(), false)], "a folded project hides every row below it");
    let refused = undrawn(&mut h, COMMAND, json!({"window": 0, "node": "sheets", "open": false})).unwrap_err();
    assert!(refused.contains("shows no folding row"), "{refused}");
    live(&mut h, COMMAND, json!({"window": 0, "node": "project", "open": true})).unwrap();
    assert_eq!(nodes(&h), rows);
}

/// A fold made with the disclosure arrow takes the rows below it out of the reported rows in
/// the pass that takes the click, so a command that arrives before the next draw is refused
/// for a row the fold hid.
#[test]
fn an_arrow_fold_hides_the_rows_below_it_before_the_next_draw() {
    let mut h = chain();
    let sheet = sheet_id(&h);
    let node = |kind: &str| format!("{kind}:{sheet}");
    let rows = nodes(&h);

    h.get_by_label("Collapse Main").click();
    h.step();
    assert_eq!(
        nodes(&h),
        [("project".to_owned(), true), ("sheets".to_owned(), true), (node("sheet"), false)],
        "the pass that takes the click reports the sheet folded and nothing below it"
    );
    let refused = undrawn(&mut h, COMMAND, json!({"window": 0, "node": node("symbols"), "open": true})).unwrap_err();
    assert!(refused.contains("shows no folding row"), "{refused}");
    h.run();
    click(&mut h, "Expand Main");
    assert_eq!(nodes(&h), rows, "the refused command left Symbols folded");
}

/// The rows depend on the Pins and Pads filters and on the project, so a change of either
/// that is not drawn yet leaves no rows: inspection lists none and a command is refused until
/// the next draw. A Pins row refused that way is still folded when its filter is back on.
#[test]
fn an_undrawn_filter_or_project_change_shows_no_rows() {
    let mut h = chain();
    h.state_mut().views.active.filters.pins = true;
    h.run();
    let sheet = sheet_id(&h);
    let pins = format!("pins:{sheet}:{}", symbol_ids(h.state())[0]);
    live(&mut h, COMMAND, json!({"window": 0, "node": format!("symbols:{sheet}"), "open": true})).unwrap();
    let rows = nodes(&h);
    assert!(rows.contains(&(pins.clone(), false)), "each symbol has a folded Pins row while the Pins filter is on: {rows:?}");

    h.state_mut().views.active.filters.pins = false;
    assert!(nodes(&h).is_empty(), "rows drawn with the Pins filter on are not the rows without it: {:?}", nodes(&h));
    let refused = undrawn(&mut h, COMMAND, json!({"window": 0, "node": pins, "open": true})).unwrap_err();
    assert!(refused.contains("shows no folding row"), "{refused}");
    h.run();
    assert!(!nodes(&h).is_empty() && nodes(&h).iter().all(|(node, _)| !node.starts_with("pins:")), "the next draw lists the tree without Pins rows");
    h.state_mut().views.active.filters.pins = true;
    h.run();
    assert_eq!(nodes(&h), rows, "the refused command left the Pins row folded");

    let revision = h.state().session.revision();
    h.state_mut().session.execute(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm": 80_000_000, "y_nm": 0, "expected_revision": revision})).unwrap();
    assert!(nodes(&h).is_empty(), "rows drawn for the earlier project are not listed: {:?}", nodes(&h));
    let refused = undrawn(&mut h, COMMAND, json!({"window": 0, "node": pins, "open": true})).unwrap_err();
    assert!(refused.contains("shows no folding row"), "{refused}");
    h.run();
    assert_eq!(nodes(&h).len(), rows.len() + 1, "the next draw lists the new symbol's Pins row too");
    assert!(nodes(&h).contains(&(pins, false)));
}

/// A workspace change that is not drawn yet leaves no row of the tree it left: inspection
/// lists none and a schematic row is refused in PCB Layout before any paint. The next draw
/// lists the board tree, and the schematic tree comes back with its folds as they were.
#[test]
fn an_undrawn_workspace_change_shows_no_row_of_the_tree_it_left() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    resistor_with_board_at_origin(&mut h);
    let view = h.state().views.active.id().0;
    let rows = nodes(&h);
    assert_eq!(rows[..2], [("project".to_owned(), true), ("sheets".to_owned(), true)], "{rows:?}");

    undrawn(&mut h, "view.set_workspace", json!({"view": view, "workspace": "board"})).unwrap();
    assert!(nodes(&h).is_empty(), "the schematic rows are not rows of the PCB Layout tree: {:?}", nodes(&h));
    let refused = undrawn(&mut h, COMMAND, json!({"window": 0, "node": "sheets", "open": false})).unwrap_err();
    assert!(refused.contains("shows no folding row"), "{refused}");
    h.run();
    assert_eq!(nodes(&h)[..2], [("project".to_owned(), true), ("boards".to_owned(), true)]);

    let view = h.state().views.active.id().0;
    live(&mut h, "view.set_workspace", json!({"view": view, "workspace": "schematic"})).unwrap();
    assert_eq!(nodes(&h), rows, "the refused fold left Sheets expanded");
}

/// Inspection lists at most 64 folding rows of a window and counts the rest, so a sheet with
/// many expanded symbols cannot make the reply grow without bound. The command still reaches a
/// shown row past that limit, and still refuses a row that does not exist.
#[test]
fn inspection_bounds_the_listed_rows_and_the_command_reaches_the_rest() {
    let mut h = resistors(70);
    h.state_mut().views.active.filters.pins = true;
    h.run();
    let sheet = sheet_id(&h);
    let symbols = symbol_ids(h.state());
    let revision = h.state().session.revision();
    live(&mut h, COMMAND, json!({"window": 0, "node": format!("symbols:{sheet}"), "open": true})).unwrap();

    let window = crate::window_commands::inspect_editor(h.state())["windows"][0].clone();
    let listed: Vec<&str> = window["browser_nodes"].as_array().unwrap().iter().map(|row| row["node"].as_str().unwrap()).collect();
    assert_eq!(listed.len(), 64, "inspection lists the first 64 folding rows");
    assert_eq!(window["browser_nodes_omitted"], 5 + 70 - 64, "and counts the rows it left out");
    let pins = |symbol: &str| format!("pins:{sheet}:{symbol}");
    assert!(listed.contains(&pins(&symbols[0]).as_str()), "each symbol has a Pins row while the Pins filter is on");
    assert!(!listed.contains(&pins(&symbols[69]).as_str()), "the last symbol's Pins row is past the limit");

    assert!(h.query_by_label("Pin R1.1").is_none());
    live(&mut h, COMMAND, json!({"window": 0, "node": pins(&symbols[0]), "open": true})).unwrap();
    h.get_by_label("Pin R1.1");
    live(&mut h, COMMAND, json!({"window": 0, "node": pins(&symbols[69]), "open": true})).unwrap();
    let refused = live(&mut h, COMMAND, json!({"window": 0, "node": pins("symbol-9999"), "open": true})).unwrap_err();
    assert!(refused.contains("shows no folding row"), "{refused}");
    assert_eq!(h.state().session.revision(), revision);
}

/// PCB Layout shows the board tree in the same card, and the same command folds its rows as
/// their arrows do. A schematic row is not shown there, and the PCB Layout card folded to its
/// header takes no fold.
#[test]
fn the_board_tree_folds_by_the_same_command() {
    let board = || {
        let mut h = harness();
        h.set_size(egui::vec2(1400., 900.));
        resistor_with_board_at_origin(&mut h);
        click(&mut h, "Choose workspace");
        click(&mut h, "PCB Layout");
        h
    };
    let mut clicked = board();
    let mut sent = board();
    let revision = sent.state().session.revision();
    let rows = nodes(&sent);
    assert_eq!(rows[..2], [("project".to_owned(), true), ("boards".to_owned(), true)], "{rows:?}");
    let footprints = rows.iter().find(|(node, _)| node.starts_with("footprints:")).expect("the board lists its footprints").clone();
    assert!(footprints.1, "footprints start expanded");
    sent.get_by_label("Collapse Footprints");

    click(&mut clicked, "Collapse Footprints");
    live(&mut sent, COMMAND, json!({"window": 0, "node": footprints.0, "open": false})).unwrap();
    sent.get_by_label("Expand Footprints");
    assert_eq!(kinds(&sent), kinds(&clicked), "the command and the arrow leave the same states");
    assert!(nodes(&sent).contains(&(footprints.0.clone(), false)));

    let refused = live(&mut sent, COMMAND, json!({"window": 0, "node": "sheets", "open": false})).unwrap_err();
    assert!(refused.contains("shows no folding row"), "{refused}");
    click(&mut sent, "Collapse Browser");
    let refused = live(&mut sent, COMMAND, json!({"window": 0, "node": footprints.0, "open": true})).unwrap_err();
    assert!(refused.contains("Expand the Browser"), "{refused}");
    click(&mut sent, "Expand Browser");

    click(&mut clicked, "Expand Footprints");
    live(&mut sent, COMMAND, json!({"window": 0, "node": footprints.0, "open": true})).unwrap();
    assert_eq!((nodes(&sent), kinds(&sent)), (rows, kinds(&clicked)));
    assert_eq!(sent.state().session.revision(), revision);
}

/// The command is listed with the other window commands and takes the window, the row's
/// address and the wanted state.
#[test]
fn the_browser_node_command_is_in_the_window_catalog() {
    let catalog = crate::window_commands::window_catalog();
    let command = catalog.iter().find(|command| command["id"] == COMMAND).expect("window.set_browser_node is listed");
    assert_eq!(command["params"]["required"], json!(["window", "node", "open"]));
    assert_eq!(command["params"]["properties"].as_object().unwrap().len(), 3);
    assert_eq!(command["params"]["properties"]["node"]["maxLength"], 128);
}
