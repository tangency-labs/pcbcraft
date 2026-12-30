//! The Net Inspector search text over live MCP (#61): `window.set_net_inspector_query` edits
//! what the **Search nets or pins** field edits, and `inspect_editor` reports it for each
//! window as `net_inspector_query`. Neither touches the project, its unsaved mark, its history,
//! the selection or the keyboard focus.
use super::*;

/// The rows the wired fixture can show: both nets and every pin.
const ROWS: [&str; 8] = ["Net Net-0001", "Net Net-0002", "R1.1", "R1.2", "R2.1", "R2.2", "R3.1", "R3.2"];

/// Send one command through the production live dispatcher, as an attached client does, then
/// paint so the card settles as it does after typing.
fn live(h: &mut Harness<'_, PcbApp>, id: &str, params: Value) -> Result<Value, String> {
    let ctx = h.ctx.clone();
    let result = pcbcraft_mcp::live::call_editor(
        &mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx },
        &json!({"method":"engine.execute","params":{"command":id,"params":params}}),
    );
    h.run();
    result.map_err(|failure| failure.to_string())
}

/// What `inspect_editor` reports as the main window's Net Inspector search text.
fn inspected(h: &Harness<'_, PcbApp>) -> Value {
    crate::window_commands::inspect_editor(h.state())["windows"][0]["net_inspector_query"].clone()
}

/// The net and pin rows the Net Inspector shows now.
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

/// Three resistors in a chain, R1.2 to R2.1 and R2.2 to R3.1, with R1 selected and the Net
/// Inspector open: two connected nets and two unconnected pins.
fn wired() -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.session.execute("project.new", &json!({"name": "chain"})).unwrap();
    for x in [0, 20_000_000, 40_000_000] {
        let revision = app.session.revision();
        app.session.execute(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm": x, "y_nm": 0, "expected_revision": revision})).unwrap();
    }
    let symbols: Vec<String> = app.session.inspect()["project"]["schematic"]["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .map(|symbol| symbol["id"].as_str().unwrap().to_owned())
        .collect();
    for pair in symbols.windows(2) {
        let revision = app.session.revision();
        let wire = json!({"from": {"symbol": pair[0], "terminal": "2"}, "to": {"symbol": pair[1], "terminal": "1"}, "expected_revision": revision});
        app.session.execute(pcbcraft_engine::CONNECT_PINS, &wire).unwrap();
    }
    let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(1000.0, 700.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.state_mut().select(Selection::one_symbol(symbols[0].clone()));
    toggle_net_inspector(&mut h);
    assert_eq!(shown(&h), ROWS, "the fixture lists both nets and every pin");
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

/// With one net folded, the command shows the rows typing the same text shows, and an empty
/// text shows the rows clearing the field shows: the folded net is folded again. The field and
/// `inspect_editor` hold the text either way. The command leaves keyboard focus where it was,
/// and the project, its revision, its unsaved mark, its history and the selection unchanged.
#[test]
fn the_command_filters_as_typing_and_clearing_restores_folded_rows() {
    let mut typed = wired();
    let mut sent = wired();
    for h in [&mut typed, &mut sent] {
        click(h, "Collapse Net-0001");
    }
    let folded = shown(&sent);
    assert_eq!(folded, ["Net Net-0001", "Net Net-0002", "R1.1", "R2.2", "R3.1", "R3.2"], "a folded net hides its pins");
    assert_eq!(shown(&typed), folded);

    type_query(&mut typed, "R1.2");
    assert_eq!(shown(&typed), ["Net Net-0001", "R1.2", "R2.1"], "a search opens the folded net it matches");

    let project = sent.state().session.snapshot().unwrap();
    let before = document(&sent);
    live(&mut sent, "window.set_net_inspector_query", json!({"window": 0, "query": "R1.2"})).unwrap();
    assert_eq!(shown(&sent), shown(&typed), "the command and typing show the same rows");
    assert_eq!(sent.get_by_label("Search nets or pins").value().as_deref(), Some("R1.2"), "the field shows the text");
    assert_eq!((inspected(&sent), inspected(&typed)), (json!("R1.2"), json!("R1.2")), "inspection reports the text from either side");
    assert!(typed.get_by_label("Search nets or pins").is_focused(), "typing needs the field's focus");
    assert!(!sent.get_by_label("Search nets or pins").is_focused(), "the command takes no keyboard focus");

    clear_query(&mut typed);
    live(&mut sent, "window.set_net_inspector_query", json!({"window": 0, "query": ""})).unwrap();
    assert_eq!(shown(&typed), folded, "clearing the field folds the net again");
    assert_eq!(shown(&sent), folded, "an empty text folds the net again");
    assert_eq!(sent.get_by_label("Search nets or pins").value().as_deref(), Some(""));
    assert_eq!((inspected(&sent), inspected(&typed)), (json!(""), json!("")));

    assert!(std::sync::Arc::ptr_eq(&project, &sent.state().session.snapshot().unwrap()));
    assert_eq!(document(&sent), before);
}

/// Typing and the command edit one text, which stays while the card is closed. The command is
/// refused, with nothing changed, for text of more than one line (a control character or a
/// Unicode line or paragraph separator) or over 512 bytes, for a
/// window that is not open and while the card is folded or closed: the field is not there to
/// type in.
#[test]
fn the_command_needs_the_search_field_on_screen() {
    let mut h = wired();
    let project = h.state().session.snapshot().unwrap();
    let before = document(&h);
    type_query(&mut h, "R3");
    assert_eq!(inspected(&h), "R3", "inspection reports what was typed");
    live(&mut h, "window.set_net_inspector_query", json!({"window": 0, "query": "R2.2"})).unwrap();
    assert_eq!(shown(&h), ["Net Net-0002", "R2.2", "R3.1"]);

    let refused = live(&mut h, "window.set_net_inspector_query", json!({"window": 0, "query": "R1\nR2"})).unwrap_err();
    assert!(refused.contains("one line"), "{refused}");
    for separator in ['\t', '\u{2028}', '\u{2029}'] {
        let query = format!("R1{separator}R2");
        let refused = live(&mut h, "window.set_net_inspector_query", json!({"window": 0, "query": query})).unwrap_err();
        assert!(refused.contains("one line"), "{separator:?} is refused: {refused}");
    }
    let refused = live(&mut h, "window.set_net_inspector_query", json!({"window": 0, "query": "n".repeat(513)})).unwrap_err();
    assert!(refused.contains("512"), "{refused}");
    let refused = live(&mut h, "window.set_net_inspector_query", json!({"window": 7, "query": "R1"})).unwrap_err();
    assert!(refused.contains("There is no open window 7"), "{refused}");

    click(&mut h, "Collapse Net Inspector");
    let refused = live(&mut h, "window.set_net_inspector_query", json!({"window": 0, "query": "R1"})).unwrap_err();
    assert!(refused.contains("Expand the Net Inspector"), "{refused}");
    click(&mut h, "Expand Net Inspector");
    live(&mut h, "window.set_panel", json!({"window": 0, "panel": "nets", "open": false})).unwrap();
    let refused = live(&mut h, "window.set_net_inspector_query", json!({"window": 0, "query": "R1"})).unwrap_err();
    assert!(refused.contains("Open the Net Inspector"), "{refused}");
    assert_eq!(inspected(&h), "R2.2", "a refusal changes nothing, and a closed card keeps its text");

    live(&mut h, "window.set_panel", json!({"window": 0, "panel": "nets", "open": true})).unwrap();
    assert_eq!(h.get_by_label("Search nets or pins").value().as_deref(), Some("R2.2"));
    assert_eq!(shown(&h), ["Net Net-0002", "R2.2", "R3.1"]);
    assert!(std::sync::Arc::ptr_eq(&project, &h.state().session.snapshot().unwrap()));
    assert_eq!(document(&h), before);
}

/// Home covers the main window's workspace, so its Net Inspector field is not on screen. The
/// command is refused there with nothing changed, and works again once the workspace is back.
#[test]
fn home_over_the_main_window_refuses_the_query() {
    let mut h = wired();
    live(&mut h, "window.set_net_inspector_query", json!({"window": 0, "query": "R3"})).unwrap();
    let before = document(&h);
    live(&mut h, "app.set_home", json!({"shown": true})).unwrap();
    assert!(h.query_by_label("Search nets or pins").is_none(), "Home covers the card");

    let refused = live(&mut h, "window.set_net_inspector_query", json!({"window": 0, "query": "R1"})).unwrap_err();
    assert!(refused.contains("Home is showing"), "{refused}");
    assert_eq!(inspected(&h), "R3", "a refusal changes nothing");

    live(&mut h, "app.set_home", json!({"shown": false})).unwrap();
    assert_eq!(h.get_by_label("Search nets or pins").value().as_deref(), Some("R3"));
    live(&mut h, "window.set_net_inspector_query", json!({"window": 0, "query": "R1"})).unwrap();
    assert_eq!(h.get_by_label("Search nets or pins").value().as_deref(), Some("R1"));
    assert_eq!(document(&h), before);
}

/// The search field keeps at most 512 bytes of typed text, cut at a whole character. So the
/// text `inspect_editor` reports for a window is bounded, and the command accepts it back.
#[test]
fn typed_text_is_kept_to_the_limit_the_command_accepts() {
    let mut h = wired();
    type_query(&mut h, &"é".repeat(300));
    let kept = "é".repeat(256);
    assert_eq!(inspected(&h), json!(kept), "512 bytes of two-byte letters stay");
    assert_eq!(h.get_by_label("Search nets or pins").value().as_deref(), Some(kept.as_str()));
    live(&mut h, "window.set_net_inspector_query", json!({"window": 0, "query": kept})).unwrap();

    clear_query(&mut h);
    type_query(&mut h, &format!("n{}", "é".repeat(300)));
    assert_eq!(inspected(&h), json!(format!("n{}", "é".repeat(255))), "a letter that would cross the limit is dropped whole");
}

/// The window's Net Inspector holds one text for both of its forms: set in PCB Layout, the
/// **Search nets** field shows it, and the schematic form shows the same text afterwards.
#[test]
fn the_board_form_shows_the_same_window_text() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    resistor_with_board_at_origin(&mut h);
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    live(&mut h, "window.set_panel", json!({"window": 0, "panel": "nets", "open": true})).unwrap();
    assert_eq!(h.get_by_label("Search nets").value().as_deref(), Some(""));
    let revision = h.state().session.revision();
    click(&mut h, "Search nets");
    h.get_by_label("Search nets").type_text(&"n".repeat(600));
    h.run();
    assert_eq!(inspected(&h), json!("n".repeat(512)), "the board form keeps the same limit");

    live(&mut h, "window.set_net_inspector_query", json!({"window": 0, "query": "GND"})).unwrap();
    assert_eq!(h.get_by_label("Search nets").value().as_deref(), Some("GND"));
    assert_eq!(inspected(&h), "GND");
    click(&mut h, "Choose workspace");
    click(&mut h, "Schematic");
    assert_eq!(h.get_by_label("Search nets or pins").value().as_deref(), Some("GND"));
    assert_eq!(h.state().session.revision(), revision);
}

/// The command is listed with the other window commands and takes the window and the text.
#[test]
fn the_net_inspector_query_command_is_in_the_window_catalog() {
    let catalog = crate::window_commands::window_catalog();
    let command = catalog.iter().find(|command| command["id"] == "window.set_net_inspector_query").expect("window.set_net_inspector_query is listed");
    assert_eq!(command["params"]["required"], json!(["window", "query"]));
    assert_eq!(command["params"]["properties"].as_object().unwrap().len(), 2);
    let query = &command["params"]["properties"]["query"];
    assert!(
        query["description"].as_str().unwrap().contains("at most 512 UTF-8 bytes"),
        "the limit is in bytes, which `maxLength` cannot say: {query}"
    );
}
