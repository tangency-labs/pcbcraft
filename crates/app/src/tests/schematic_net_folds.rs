//! Folding schematic Net Inspector rows over live MCP (#61): `window.set_net_inspector_row`
//! folds or expands one net row as its arrow does, and `inspect_editor` lists the folding rows
//! each window's card shows as `net_inspector_rows`. Neither touches the project, its unsaved
//! mark, its history, the selection or the keyboard focus.
use super::*;

const COMMAND: &str = "window.set_net_inspector_row";

/// Rows of the bus fixture's card that a fold or a search can hide: the pins of its three
/// connected nets and the two sheets of its cross-sheet net.
const ROWS: [&str; 7] = ["R1.1", "R1.2", "R2.1", "R2.2", "R3.1", "1 · Main — global label", "3 · Radio — global label"];

/// Send one command through the production live dispatcher, as an attached client does, with
/// no paint after it: the card has not drawn when the reply is made.
fn live_undrawn(h: &mut Harness<'_, PcbApp>, id: &str, params: Value) -> Result<Value, String> {
    let ctx = h.ctx.clone();
    pcbcraft_mcp::live::call_editor(
        &mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx },
        &json!({"method":"engine.execute","params":{"command":id,"params":params}}),
    )
    .map_err(|failure| failure.to_string())
}

/// Send one command through the production live dispatcher, as an attached client does, then
/// paint so the card settles as it does after a click.
fn live(h: &mut Harness<'_, PcbApp>, id: &str, params: Value) -> Result<Value, String> {
    let result = live_undrawn(h, id, params);
    h.run();
    result
}

/// Fold or expand one row of the main window's card with the command.
fn fold(h: &mut Harness<'_, PcbApp>, section: &str, net: &str, open: bool) -> Result<Value, String> {
    live(h, COMMAND, json!({"window": 0, "section": section, "net": net, "open": open}))
}

/// The folding rows `inspect_editor` reports for the main window: section, net, whether the row
/// shows open and whether it is recorded as folded.
fn rows(h: &Harness<'_, PcbApp>) -> Vec<(String, String, bool, bool)> {
    let window = crate::window_commands::inspect_editor(h.state())["windows"][0].clone();
    assert_eq!(window["net_inspector_rows_omitted"], 0, "the fixture's rows fit the reported list");
    window["net_inspector_rows"]
        .as_array()
        .expect("each window reports net_inspector_rows")
        .iter()
        .map(|row| {
            (
                row["section"].as_str().unwrap().to_owned(),
                row["net"].as_str().unwrap().to_owned(),
                row["open"].as_bool().unwrap(),
                row["folded"].as_bool().unwrap(),
            )
        })
        .collect()
}

/// One reported row, for comparisons.
fn row(section: &str, net: &str, open: bool, folded: bool) -> (String, String, bool, bool) {
    (section.to_owned(), net.to_owned(), open, folded)
}

/// The fixture rows the card shows now.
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

/// The first sheet's symbol IDs in project order.
fn symbol_ids(app: &PcbApp) -> Vec<String> {
    app.session.inspect()["project"]["sheets"][0]["schematic"]["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .map(|symbol| symbol["id"].as_str().unwrap().to_owned())
        .collect()
}

/// Place `count` resistors on the first page in rows of ten and wire each to the next.
fn chain(app: &mut PcbApp, count: i64) {
    let sheet = app.session.project().unwrap().page_order()[0].id();
    for index in 0..count {
        let revision = app.session.revision();
        app.session
            .execute(
                pcbcraft_engine::PLACE_RESISTOR,
                &json!({"sheet": sheet, "x_nm": index % 10 * 20_000_000, "y_nm": index / 10 * 20_000_000, "expected_revision": revision}),
            )
            .unwrap();
    }
    let symbols = symbol_ids(app);
    for pair in symbols.windows(2) {
        let revision = app.session.revision();
        let wire = json!({"sheet": sheet, "from": {"symbol": pair[0], "terminal": "2"}, "to": {"symbol": pair[1], "terminal": "1"}, "expected_revision": revision});
        app.session.execute(pcbcraft_engine::CONNECT_PINS, &wire).unwrap();
    }
}

/// Draw `app` with its first symbol selected and the Net Inspector open, in a window tall enough
/// that the pointer reaches every row of the bus fixture's card.
fn opened(app: PcbApp) -> Harness<'static, PcbApp> {
    let first = symbol_ids(&app)[0].clone();
    let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(1000.0, 1100.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.state_mut().select(Selection::one_symbol(first));
    toggle_net_inspector(&mut h);
    h
}

/// The names of the active sheet's nets that have pins, in the card's order.
fn net_names(h: &Harness<'_, PcbApp>) -> Vec<String> {
    let project = h.state().session.project().unwrap();
    let graph = project.connectivity();
    graph.nets.iter().enumerate().filter(|(_, net)| !net.is_empty()).map(|(index, _)| graph.net_name(index)).collect()
}

/// Three sheets. Main has R1, R2 and R3 in a chain, R1.2 to R2.1 and R2.2 to R3.1, and a global
/// label CAN_H on R1.1. Radio, the third page, has one resistor with the same label. So the
/// card on Main lists three connected nets, CAN_H among them, and CAN_H again under Across
/// sheets with its two sheets.
fn bus() -> Harness<'static, PcbApp> {
    use pcbcraft_engine::{net_labels, sheets};
    let mut app = PcbApp::default();
    app.session.execute("project.new", &json!({"name": "bus"})).unwrap();
    for name in ["Bus", "Radio"] {
        let revision = app.session.revision();
        app.session.execute(sheets::CREATE_SHEET, &json!({"name": name, "expected_revision": revision})).unwrap();
    }
    chain(&mut app, 3);
    let pages = app.session.project().unwrap().page_order();
    let revision = app.session.revision();
    app.session
        .execute(pcbcraft_engine::PLACE_RESISTOR, &json!({"sheet": pages[2].id(), "x_nm": 0, "y_nm": 0, "expected_revision": revision}))
        .unwrap();
    for sheet in [pages[0], pages[2]] {
        let projection = app.session.project().unwrap().for_sheet(sheet).unwrap();
        let at = projection.terminal_position(projection.symbols()[0].terminals()[0]).unwrap();
        let revision = app.session.revision();
        let label = json!({"sheet": sheet.id(), "name": "CAN_H", "style": "global", "x_nm": at.x_nm, "y_nm": at.y_nm, "expected_revision": revision});
        app.session.execute(net_labels::ADD, &label).unwrap();
    }
    let h = opened(app);
    assert_eq!(shown(&h), ROWS, "the fixture shows every pin and both sheets");
    let mut nets = net_names(&h);
    nets.sort();
    assert_eq!(nets, ["CAN_H", "Net-0001", "Net-0002"], "the chain's two nets get generated names");
    h
}

/// Type into **Search nets or pins** as a person does.
fn type_query(h: &mut Harness<'_, PcbApp>, text: &str) {
    click(h, "Search nets or pins");
    h.get_by_label("Search nets or pins").type_text(text);
    h.run();
}

/// Select the whole search text and delete it, which is how a person clears the field.
fn clear_query(h: &mut Harness<'_, PcbApp>) {
    click(h, "Search nets or pins");
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    h.key_press(Key::Backspace);
    h.run();
}

/// The command hides and shows the rows a net's arrow hides and shows, in both sections, and
/// `inspect_editor` reports the same rows and states from either side. The section tells a
/// connected net from the cross-sheet net of the same name. The command takes no keyboard
/// focus, where a click focuses the arrow, and leaves the project, its revision, its unsaved
/// mark, its history and the selection unchanged.
#[test]
fn the_command_folds_and_expands_as_the_row_arrows_do() {
    let mut clicked = bus();
    let mut sent = bus();
    let listed = rows(&sent);
    assert_eq!(listed.len(), 4, "three connected nets and one cross-sheet net fold: {listed:?}");
    assert!(listed.iter().all(|(_, _, open, folded)| *open && !*folded), "every row starts open: {listed:?}");
    assert_eq!(listed[3], row("across_sheets", "CAN_H", true, false), "Across sheets follows Connected nets");
    assert!(listed.contains(&row("connected", "CAN_H", true, false)), "{listed:?}");
    let project = sent.state().session.snapshot().unwrap();
    let before = document(&sent);

    click(&mut clicked, "Collapse Net-0001");
    fold(&mut sent, "connected", "Net-0001", false).unwrap();
    assert_eq!(shown(&sent), ["R1.1", "R2.2", "R3.1", "1 · Main — global label", "3 · Radio — global label"], "the command folds the net's pins");
    assert_eq!((shown(&sent), rows(&sent)), (shown(&clicked), rows(&clicked)), "the command and the arrow leave the same rows");
    assert!(rows(&sent).contains(&row("connected", "Net-0001", false, true)));
    assert!(clicked.get_by_label("Expand Net-0001").is_focused(), "a click focuses the arrow");
    assert!(!sent.get_by_label("Expand Net-0001").is_focused(), "the command takes no keyboard focus");

    fold(&mut sent, "connected", "Net-0001", false).unwrap();
    assert_eq!((shown(&sent), rows(&sent)), (shown(&clicked), rows(&clicked)), "folding a folded row keeps it folded");

    click(&mut clicked, "Cross-sheet net CAN_H");
    fold(&mut sent, "across_sheets", "CAN_H", false).unwrap();
    assert_eq!(shown(&sent), ["R1.1", "R2.2", "R3.1"], "the cross-sheet net folds its sheets and the connected CAN_H keeps its pin");
    assert_eq!((shown(&sent), rows(&sent)), (shown(&clicked), rows(&clicked)));

    click(&mut clicked, "Collapse CAN_H");
    fold(&mut sent, "connected", "CAN_H", false).unwrap();
    assert_eq!(shown(&sent), ["R2.2", "R3.1"], "the connected CAN_H folds its pin");
    assert_eq!((shown(&sent), rows(&sent)), (shown(&clicked), rows(&clicked)));

    click(&mut clicked, "Cross-sheet net CAN_H");
    fold(&mut sent, "across_sheets", "CAN_H", true).unwrap();
    click(&mut clicked, "Expand Net-0001");
    fold(&mut sent, "connected", "Net-0001", true).unwrap();
    click(&mut clicked, "Expand CAN_H");
    fold(&mut sent, "connected", "CAN_H", true).unwrap();
    assert_eq!(shown(&sent), ROWS, "the command expands every row again");
    assert_eq!((shown(&sent), rows(&sent)), (shown(&clicked), rows(&clicked)));
    assert_eq!(rows(&sent), listed);

    assert!(std::sync::Arc::ptr_eq(&project, &sent.state().session.snapshot().unwrap()));
    assert_eq!(document(&sent), before);
}

/// A search shows each net it matches open, and lists no other net. An arrow clicked then
/// changes the net's fold without changing the rows, and so does the command: `open` stays
/// true and `folded` tells the record. A net the search hides is refused. Clearing the search
/// shows the fold from either side, and a fold removed during a search shows the net open
/// after it.
#[test]
fn a_fold_set_during_a_search_shows_after_the_search_is_cleared() {
    let mut clicked = bus();
    let mut sent = bus();
    for h in [&mut clicked, &mut sent] {
        type_query(h, "R1.2");
        assert_eq!(shown(h), ["R1.2", "R2.1"], "the search lists the one net with that pin");
    }
    assert_eq!(rows(&sent), [row("connected", "Net-0001", true, false)], "inspection lists the rows the search shows");

    click(&mut clicked, "Collapse Net-0001");
    fold(&mut sent, "connected", "Net-0001", false).unwrap();
    assert_eq!(shown(&sent), ["R1.2", "R2.1"], "the search keeps the net open");
    assert_eq!(rows(&sent), [row("connected", "Net-0001", true, true)], "the fold is recorded");
    assert_eq!((shown(&sent), rows(&sent)), (shown(&clicked), rows(&clicked)));

    for (section, net) in [("connected", "Net-0002"), ("connected", "CAN_H"), ("across_sheets", "CAN_H")] {
        let refused = fold(&mut sent, section, net, false).unwrap_err();
        assert!(refused.contains("shows no folding row"), "the search hides {net}: {refused}");
    }

    for h in [&mut clicked, &mut sent] {
        clear_query(h);
    }
    assert_eq!(shown(&sent), ["R1.1", "R2.2", "R3.1", "1 · Main — global label", "3 · Radio — global label"], "the cleared search shows the fold");
    assert!(rows(&sent).contains(&row("connected", "Net-0001", false, true)));
    assert!(rows(&sent).contains(&row("connected", "Net-0002", true, false)), "the refused folds recorded nothing");
    assert_eq!((shown(&sent), rows(&sent)), (shown(&clicked), rows(&clicked)));

    for h in [&mut clicked, &mut sent] {
        type_query(h, "R1.2");
    }
    click(&mut clicked, "Collapse Net-0001");
    fold(&mut sent, "connected", "Net-0001", true).unwrap();
    assert_eq!(rows(&sent), [row("connected", "Net-0001", true, false)], "the fold is removed while the search shows the net open");
    assert_eq!(rows(&sent), rows(&clicked), "the arrow of a folded net removes its fold during a search too");
    for h in [&mut clicked, &mut sent] {
        clear_query(h);
    }
    assert_eq!(shown(&sent), ROWS, "the cleared search shows the net open");
    assert_eq!((shown(&sent), rows(&sent)), (shown(&clicked), rows(&clicked)));
}

/// The command is refused, with the rows and the document as they were, for a net the card
/// does not show: an unknown or stale name, a net of the other section and a name that differs
/// in case. It is also refused for a window that is not open, for parameters that do not fit,
/// while the card is folded to its header or closed, and while Home covers the window. A
/// closed, folded or covered card reports no rows and keeps its folds.
#[test]
fn a_refused_fold_changes_nothing() {
    let mut h = bus();
    fold(&mut h, "connected", "Net-0002", false).unwrap();
    let listed = rows(&h);
    let visible = shown(&h);
    let project = h.state().session.snapshot().unwrap();
    let before = document(&h);

    for (params, reason) in [
        (json!({"window": 0, "section": "connected", "net": "Net-0099", "open": false}), "shows no folding row"),
        (json!({"window": 0, "section": "across_sheets", "net": "Net-0001", "open": false}), "shows no folding row"),
        (json!({"window": 0, "section": "connected", "net": "net-0001", "open": false}), "shows no folding row"),
        (json!({"window": 0, "section": "connected", "net": "R1.1", "open": false}), "shows no folding row"),
        (json!({"window": 0, "section": "connected", "net": "Net\n0001", "open": false}), "\\n"),
        (json!({"window": 7, "section": "connected", "net": "Net-0001", "open": false}), "There is no open window 7"),
        (json!({"window": 0, "section": "unconnected", "net": "R3.2", "open": false}), "`section`"),
        (json!({"window": 0, "net": "Net-0001", "open": false}), "needs `section`"),
        (json!({"window": 0, "section": "connected", "open": false}), "needs `net`"),
        (json!({"window": 0, "section": "connected", "net": "Net-0001"}), "needs `open`"),
        (json!({"window": 0, "section": "connected", "net": "", "open": true}), "must be 1 to 4096 characters"),
        (json!({"window": 0, "section": "connected", "net": "N".repeat(4097), "open": true}), "must be 1 to 4096 characters"),
        (json!({"window": 0, "section": "connected", "net": "Net-0001", "open": "no"}), "must be true or false"),
        (json!({"window": 0, "section": "connected", "net": "Net-0001", "open": false, "view": 1}), "has no parameter `view`"),
    ] {
        let refused = live(&mut h, COMMAND, params.clone()).unwrap_err();
        assert!(refused.contains(reason), "{params}: {refused}");
        assert!(refused.len() < 400, "a refusal stays short: {refused}");
        assert_eq!((rows(&h), shown(&h)), (listed.clone(), visible.clone()), "{params} changed the card");
    }
    let refused = fold(&mut h, "connected", &"N".repeat(200), false).unwrap_err();
    assert!(refused.contains("shows no folding row") && refused.len() < 600, "the longest authored name is refused briefly: {refused}");
    let refused = fold(&mut h, "connected", &"N".repeat(4096), false).unwrap_err();
    assert!(refused.contains("shows no folding row") && refused.len() < 600, "the longest name is refused briefly: {refused}");
    assert_eq!((rows(&h), shown(&h)), (listed.clone(), visible.clone()), "a long unknown name changed the card");

    click(&mut h, "Collapse Net Inspector");
    let refused = fold(&mut h, "connected", "Net-0001", false).unwrap_err();
    assert!(refused.contains("Expand the Net Inspector"), "{refused}");
    assert!(rows(&h).is_empty(), "a card folded to its header shows no rows");
    click(&mut h, "Expand Net Inspector");
    live(&mut h, "window.set_panel", json!({"window": 0, "panel": "nets", "open": false})).unwrap();
    let refused = fold(&mut h, "connected", "Net-0001", false).unwrap_err();
    assert!(refused.contains("Open the Net Inspector"), "{refused}");
    assert!(rows(&h).is_empty(), "a closed card shows no rows");

    live(&mut h, "window.set_panel", json!({"window": 0, "panel": "nets", "open": true})).unwrap();
    live(&mut h, "app.set_home", json!({"shown": true})).unwrap();
    let refused = fold(&mut h, "connected", "Net-0001", false).unwrap_err();
    assert!(refused.contains("Home is showing"), "{refused}");
    assert!(rows(&h).is_empty(), "Home covers the card");
    live(&mut h, "app.set_home", json!({"shown": false})).unwrap();
    assert_eq!((rows(&h), shown(&h)), (listed, visible), "the reopened card shows its rows folded as before");
    assert!(std::sync::Arc::ptr_eq(&project, &h.state().session.snapshot().unwrap()));
    assert_eq!(document(&h), before);
}

/// An edit that changes the nets is followed by the rows the card then shows: a net that a
/// deleted wire removed is refused as any other net the card does not show.
#[test]
fn a_net_removed_by_an_edit_is_refused() {
    let mut h = bus();
    let before = rows(&h);
    for _ in 0..4 {
        click(&mut h, "Undo");
    }
    let listed = rows(&h);
    assert_eq!(listed.len(), 1, "the undone labels and wire leave one connected net: {listed:?}");
    assert!(listed[0].0 == "connected" && before.contains(&listed[0]), "{listed:?}");
    for gone in before.iter().filter(|row| !listed.contains(row)) {
        let refused = fold(&mut h, &gone.0, &gone.1, false).unwrap_err();
        assert!(refused.contains("shows no folding row"), "{gone:?}: {refused}");
    }
    assert_eq!(rows(&h), listed);
    click(&mut h, "Redo");
    let back = rows(&h).into_iter().find(|row| !listed.contains(row)).expect("the redone wire brings its net back");
    fold(&mut h, &back.0, &back.1, false).unwrap();
    assert!(rows(&h).contains(&row(&back.0, &back.1, false, true)), "the command reaches the net again");
}

/// The command and `inspect_editor` answer for the project as it is now, also when the card has
/// not drawn since an edit. A net the edit added is listed and folds before the card draws it,
/// the connected folds of the earlier nets are dropped as the draw drops them, two folds
/// without a draw between them both hold, and the draw that follows keeps them. After another
/// project replaces this one, no row of the earlier project is listed or folded.
#[test]
fn an_edit_the_card_has_not_drawn_is_read_before_rows_are_listed_or_folded() {
    let mut h = bus();
    fold(&mut h, "connected", "Net-0001", false).unwrap();
    fold(&mut h, "across_sheets", "CAN_H", false).unwrap();
    let drawn = rows(&h);
    assert!(drawn.contains(&row("connected", "Net-0001", false, true)), "{drawn:?}");

    let app = h.state_mut();
    let sheet = app.session.project().unwrap().page_order()[0].id();
    let revision = app.session.revision();
    app.session
        .execute(pcbcraft_engine::PLACE_RESISTOR, &json!({"sheet": sheet, "x_nm": 60_000_000, "y_nm": 0, "expected_revision": revision}))
        .unwrap();
    let symbols = symbol_ids(app);
    let revision = app.session.revision();
    let wire = json!({"sheet": sheet, "from": {"symbol": symbols[2], "terminal": "2"}, "to": {"symbol": symbols[3], "terminal": "1"}, "expected_revision": revision});
    app.session.execute(pcbcraft_engine::CONNECT_PINS, &wire).unwrap();

    let listed = rows(&h);
    let added: Vec<_> = listed.iter().filter(|new| !drawn.iter().any(|old| old.0 == new.0 && old.1 == new.1)).cloned().collect();
    assert_eq!(added.len(), 1, "the new wire's net is listed before the card draws it: {listed:?}");
    assert_eq!(added[0], row("connected", &added[0].1, true, false));
    assert!(listed.contains(&row("connected", "Net-0001", true, false)), "the changed connections drop the connected folds: {listed:?}");
    assert!(listed.contains(&row("across_sheets", "CAN_H", false, true)), "the cross-sheet fold stays: {listed:?}");

    live_undrawn(&mut h, COMMAND, json!({"window": 0, "section": "connected", "net": added[0].1, "open": false})).unwrap();
    live_undrawn(&mut h, COMMAND, json!({"window": 0, "section": "connected", "net": "Net-0002", "open": false})).unwrap();
    let folded = rows(&h);
    assert!(
        folded.contains(&row("connected", &added[0].1, false, true)) && folded.contains(&row("connected", "Net-0002", false, true)),
        "{folded:?}"
    );
    h.run();
    assert_eq!(rows(&h), folded, "the draw keeps the folds the command set");
    assert!(h.query_all_by_label(&format!("Expand {}", added[0].1)).next().is_some(), "the card shows the new net folded");

    h.state_mut().session.execute("project.new", &json!({"name": "other"})).unwrap();
    assert!(rows(&h).is_empty(), "no row of the replaced project is listed");
    for (section, net) in [("connected", "Net-0002"), ("across_sheets", "CAN_H")] {
        live_undrawn(&mut h, COMMAND, json!({"window": 0, "section": section, "net": net, "open": true})).unwrap_err();
    }
    assert!(rows(&h).is_empty(), "and none is folded or expanded");
}

/// The card shows a displayed name. Two sheets that each give a local label the same name make
/// two nets, and each shows with its sheet path in front, so a 200-character name shows longer
/// than 200 characters. The command takes that name whole and folds its row.
#[test]
fn a_displayed_name_longer_than_an_authored_name_folds() {
    use pcbcraft_engine::{net_labels, sheets};
    let name = "N".repeat(200);
    let mut app = PcbApp::default();
    app.session.execute("project.new", &json!({"name": "long"})).unwrap();
    let revision = app.session.revision();
    app.session.execute(sheets::CREATE_SHEET, &json!({"name": "Radio", "expected_revision": revision})).unwrap();
    chain(&mut app, 2);
    let pages = app.session.project().unwrap().page_order();
    let revision = app.session.revision();
    app.session
        .execute(pcbcraft_engine::PLACE_RESISTOR, &json!({"sheet": pages[1].id(), "x_nm": 0, "y_nm": 0, "expected_revision": revision}))
        .unwrap();
    for sheet in [pages[0], pages[1]] {
        let projection = app.session.project().unwrap().for_sheet(sheet).unwrap();
        let at = projection.terminal_position(projection.symbols()[0].terminals()[0]).unwrap();
        let revision = app.session.revision();
        let label = json!({"sheet": sheet.id(), "name": name, "style": "local", "x_nm": at.x_nm, "y_nm": at.y_nm, "expected_revision": revision});
        app.session.execute(net_labels::ADD, &label).unwrap();
    }
    let mut h = opened(app);
    let listed = rows(&h);
    let long = listed.iter().find(|row| row.1.ends_with(&name)).expect("the labelled net is listed").clone();
    assert!(long.0 == "connected" && long.1.chars().count() > 200, "the card shows the name with its sheet path: {}", long.1);

    fold(&mut h, "connected", &long.1, false).unwrap();
    assert!(rows(&h).contains(&row("connected", &long.1, false, true)), "the row of the long name folds");
    assert!(h.query_all_by_label(&format!("Expand {}", long.1)).next().is_some(), "the card shows it folded");
}

/// The search text that `window.set_net_inspector_query` sets decides the folding rows as typed
/// text does, also before the card draws it: `inspect_editor` lists only the net the search
/// matches and shows it open, the fold command refuses a net the search hides and folds the
/// listed one, and that fold shows once the command clears the search.
#[test]
fn the_search_command_decides_the_rows_the_fold_command_reaches() {
    const SEARCH: &str = "window.set_net_inspector_query";
    let mut h = bus();
    live_undrawn(&mut h, SEARCH, json!({"window": 0, "query": "r3.1"})).unwrap();
    let listed = rows(&h);
    assert_eq!(listed.len(), 1, "the search lists the one net with R3.1 before the card draws it: {listed:?}");
    let net = listed[0].1.clone();
    assert_eq!(listed[0], row("connected", &net, true, false));

    let refused = live_undrawn(&mut h, COMMAND, json!({"window": 0, "section": "connected", "net": "CAN_H", "open": false})).unwrap_err();
    assert!(refused.contains("shows no folding row"), "the search hides CAN_H: {refused}");
    live_undrawn(&mut h, COMMAND, json!({"window": 0, "section": "connected", "net": net, "open": false})).unwrap();
    assert_eq!(rows(&h), [row("connected", &net, true, true)], "a search shows the folded net open");

    live(&mut h, SEARCH, json!({"window": 0, "query": ""})).unwrap();
    let cleared = rows(&h);
    assert!(cleared.contains(&row("connected", &net, false, true)) && cleared.contains(&row("connected", "CAN_H", true, false)), "{cleared:?}");
    assert!(h.query_all_by_label(&format!("Expand {net}")).next().is_some(), "the card shows the net folded");
}

/// The listed rows are bounded by the bytes the reply encodes for them, escapes and the
/// separating comma included, not by the length of the names. A row that the bytes left do
/// not cover is counted as omitted, and so is every row after it, also a short one, so the
/// list stays the top of the card. The 64-row limit of a window holds with bytes to spare.
#[test]
fn listed_rows_are_bounded_by_their_encoded_bytes() {
    use crate::net_inspector::{Row, Section};
    use crate::window_commands::net_inspector_row_entries;
    let named = |net| Row { section: Section::Connected, net, open: true, folded: false };
    let escaped = "A\"B\\C\u{1}";
    let entry = json!({"section": "connected", "net": escaped, "open": true, "folded": false});
    let bytes = entry.to_string().len() + 1;
    assert!(entry.to_string().contains(r#"A\"B\\C\u0001"#), "the reply escapes the name: {entry}");
    assert!(bytes > json!({"section": "connected", "net": "A_B_C_", "open": true, "folded": false}).to_string().len() + 1);

    let mut budget = bytes;
    let (listed, omitted) = net_inspector_row_entries(&mut [named(escaped), named("B")].into_iter(), &mut budget);
    assert_eq!((listed, omitted, budget), (vec![entry], 1, 0), "the bytes cover the escaped row and nothing after it");

    let mut budget = bytes - 1;
    let (listed, omitted) = net_inspector_row_entries(&mut [named(escaped), named("B"), named("C")].into_iter(), &mut budget);
    assert_eq!((listed, omitted, budget), (Vec::new(), 3, bytes - 1), "a row left out leaves out the short rows after it too");

    let mut budget = usize::MAX;
    let (listed, omitted) = net_inspector_row_entries(&mut std::iter::repeat_n(named("N"), 70), &mut budget);
    assert_eq!((listed.len(), omitted), (64, 6));
}

/// Inspection lists at most 64 folding rows of a window and counts the rest, so a sheet with
/// many nets cannot make the reply grow without bound. The command still reaches a shown row
/// past that limit.
#[test]
fn inspection_bounds_the_listed_rows_and_the_command_reaches_the_rest() {
    let mut app = PcbApp::default();
    app.session.execute("project.new", &json!({"name": "chain"})).unwrap();
    chain(&mut app, 70);
    let mut h = opened(app);
    let revision = h.state().session.revision();
    let nets = net_names(&h);
    assert_eq!(nets.len(), 69, "seventy resistors in a chain make 69 nets");

    let window = crate::window_commands::inspect_editor(h.state())["windows"][0].clone();
    let listed: Vec<&str> = window["net_inspector_rows"].as_array().unwrap().iter().map(|row| row["net"].as_str().unwrap()).collect();
    assert_eq!(listed, nets[..64], "inspection lists the first 64 folding rows in the card's order");
    assert_eq!(window["net_inspector_rows_omitted"], 5, "and counts the rows it left out");

    let last = nets[68].as_str();
    fold(&mut h, "connected", last, false).unwrap();
    type_query(&mut h, last);
    assert_eq!(rows(&h), [row("connected", last, true, true)], "a search for its name lists the last net with its fold recorded");
    assert_eq!(h.state().session.revision(), revision);
}

/// The PCB Layout form of the card lists board nets that do not fold. There the command is
/// refused and inspection reports no rows; the schematic card shows its rows again afterwards.
#[test]
fn the_board_form_has_no_folding_rows() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    resistor_with_board_at_origin(&mut h);
    let revision = h.state().session.revision();
    h.state_mut().session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":20_000_000,"y_nm":0,"expected_revision":revision})).unwrap();
    let symbols = symbol_ids(h.state());
    let revision = h.state().session.revision();
    let wire = json!({"from": {"symbol": symbols[0], "terminal": "2"}, "to": {"symbol": symbols[1], "terminal": "1"}, "expected_revision": revision});
    h.state_mut().session.apply(pcbcraft_engine::CONNECT_PINS, &wire).unwrap();
    h.run();
    live(&mut h, "window.set_panel", json!({"window": 0, "panel": "nets", "open": true})).unwrap();
    let listed = rows(&h);
    assert_eq!(listed.len(), 1, "the schematic card lists the wired net: {listed:?}");
    let net = listed[0].1.clone();
    let revision = h.state().session.revision();

    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    let refused = fold(&mut h, "connected", &net, false).unwrap_err();
    assert!(refused.contains("folds rows in a schematic view"), "{refused}");
    assert!(rows(&h).is_empty(), "the board form reports no folding rows");

    let view = crate::window_commands::inspect_editor(h.state())["views"][0]["id"].clone();
    live(&mut h, "view.set_workspace", json!({"view": view, "workspace": "schematic"})).unwrap();
    assert_eq!(rows(&h), listed, "the schematic card shows its row again, not folded");
    assert_eq!(h.state().session.revision(), revision);
}

/// The command is listed with the other window commands and takes the window, the section, the
/// net's name and the wanted state.
#[test]
fn the_net_inspector_row_command_is_in_the_window_catalog() {
    let catalog = crate::window_commands::window_catalog();
    let command = catalog.iter().find(|command| command["id"] == COMMAND).expect("window.set_net_inspector_row is listed");
    assert_eq!(command["params"]["required"], json!(["window", "section", "net", "open"]));
    assert_eq!(command["params"]["properties"].as_object().unwrap().len(), 4);
    assert_eq!(command["params"]["properties"]["section"]["enum"], json!(["connected", "across_sheets"]));
    assert_eq!(command["params"]["properties"]["net"]["maxLength"], 4096);
}
