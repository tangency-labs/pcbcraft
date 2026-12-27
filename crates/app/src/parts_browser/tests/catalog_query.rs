//! The Parts Catalog search text over live MCP (#61): `window.set_catalog_query` edits what the
//! **Search parts** field edits, and `inspect_editor` reports it for each window as
//! `catalog_query`. Neither touches the project, its unsaved mark or its history.
use super::*;
use egui_kittest::Harness;
use serde_json::Value;

/// Send one command through the production live dispatcher, as an attached client does, then
/// paint so the catalog settles as it does after typing.
fn live(h: &mut Harness<'_, PcbApp>, id: &str, params: Value) -> Result<Value, String> {
    let ctx = h.ctx.clone();
    let result = pcbcraft_mcp::live::call_editor(
        &mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx },
        &json!({"method":"engine.execute","params":{"command":id,"params":params}}),
    );
    h.run();
    result.map_err(|failure| failure.to_string())
}

/// What `inspect_editor` reports as the main window's catalog search text.
fn inspected(h: &Harness<'_, PcbApp>) -> Value {
    crate::window_commands::inspect_editor(h.state())["windows"][0]["catalog_query"].clone()
}

/// Everything a search may change in the catalog and everything it must keep: the text, the
/// selected row, the library and category, the presentation and what the window saves.
fn browsing(h: &Harness<'_, PcbApp>) -> String {
    let parts = &h.state().parts;
    format!(
        "{:?} {:?} {:?} {:?} {:?} open {} {:?}",
        parts.query,
        parts.selected,
        parts.collection,
        parts.category,
        parts.mode,
        parts.open,
        parts.saved_state()
    )
}

/// The project's revision, unsaved mark and history.
fn document(h: &Harness<'_, PcbApp>) -> (u64, bool, Value, Value) {
    let app = h.state();
    let inspected = app.session.inspect();
    (app.session.revision(), app.files.dirty(&app.session), inspected["can_undo"].clone(), inspected["can_redo"].clone())
}

/// A new project with the catalog open as the expanded chooser or the compact dock.
fn catalog(compact: bool) -> Harness<'static, PcbApp> {
    let mut h = editor(1400.);
    if compact {
        click(&mut h, "Dock Parts Catalog");
    }
    assert_eq!(h.state().parts.is_modal(), !compact);
    h
}

/// Type into **Search parts** as a person does.
fn type_query(h: &mut Harness<'_, PcbApp>, text: &str) {
    click(h, "Search parts");
    h.get_by_label("Search parts").type_text(text);
    h.run();
}

/// Select the whole search text and delete it, which is how a person clears the field.
fn clear_query(h: &mut Harness<'_, PcbApp>) {
    click(h, "Search parts");
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    h.key_press(Key::Backspace);
    h.run();
}

/// The command is listed with the other window commands and takes the window and the text.
#[test]
fn the_catalog_query_command_is_in_the_window_catalog() {
    let catalog = crate::window_commands::window_catalog();
    let command = catalog.iter().find(|command| command["id"] == "window.set_catalog_query").expect("window.set_catalog_query is listed");
    assert_eq!(command["params"]["required"], json!(["window", "query"]));
    assert_eq!(command["params"]["properties"].as_object().unwrap().len(), 2);
    let query = &command["params"]["properties"]["query"];
    assert!(
        query["description"].as_str().unwrap().contains("at most 512 UTF-8 bytes"),
        "the limit is in bytes, which `maxLength` cannot say: {query}"
    );
}

/// In the expanded chooser and in the compact dock, the command leaves the catalog as typing
/// the same text does, and an empty text leaves it as clearing the field does: the same text,
/// selected row, library, category and presentation. `inspect_editor` reports the text either
/// way. The project, its revision, its unsaved mark and its history stay as they were.
#[test]
fn the_command_leaves_the_catalog_as_typing_and_clearing_do() {
    for compact in [false, true] {
        let mut typed = catalog(compact);
        assert_eq!(inspected(&typed), "", "compact {compact}: a new catalog has no search text");
        type_query(&mut typed, "cap");
        assert!(typed.get_all_by_label("Capacitor").next().is_some());
        assert_eq!(inspected(&typed), "cap", "compact {compact}: inspection reports what was typed");

        let mut sent = catalog(compact);
        let project = sent.state().session.snapshot().unwrap();
        let before = document(&sent);
        live(&mut sent, "window.set_catalog_query", json!({"window": 0, "query": "cap"})).unwrap();
        assert_eq!(sent.get_by_label("Search parts").value().as_deref(), Some("cap"), "compact {compact}: the field shows the text");
        assert!(sent.get_all_by_label("Capacitor").next().is_some());
        assert_eq!(inspected(&sent), "cap");
        assert_eq!(browsing(&sent), browsing(&typed), "compact {compact}: the command and typing leave the same catalog");

        clear_query(&mut typed);
        assert_eq!(inspected(&typed), "", "compact {compact}: inspection reports the cleared field");
        live(&mut sent, "window.set_catalog_query", json!({"window": 0, "query": ""})).unwrap();
        assert_eq!(sent.get_by_label("Search parts").value().as_deref(), Some(""));
        assert_eq!(inspected(&sent), "");
        assert_eq!(browsing(&sent), browsing(&typed), "compact {compact}: an empty text and clearing leave the same catalog");

        assert!(std::sync::Arc::ptr_eq(&project, &sent.state().session.snapshot().unwrap()));
        assert_eq!(document(&sent), before);
        assert!(sent.state().views.active.schematic.tool.is_none(), "compact {compact}: no placement starts");
    }
}

/// Typing and the command edit one text: each reads what the other wrote. Sending the text the
/// field already holds changes nothing, so a row the person picked stays selected.
#[test]
fn the_command_and_the_field_share_one_text() {
    let mut h = catalog(false);
    type_query(&mut h, "res");
    assert_eq!(inspected(&h), "res");
    live(&mut h, "window.set_catalog_query", json!({"window": 0, "query": "cap"})).unwrap();
    assert_eq!(h.get_by_label("Search parts").value().as_deref(), Some("cap"));
    clear_query(&mut h);
    type_query(&mut h, "c");
    assert_eq!(inspected(&h), "c", "typing replaces what the command wrote");

    live(&mut h, "window.set_catalog_query", json!({"window": 0, "query": ""})).unwrap();
    let first = h.state().parts.selected.clone();
    h.get_by_label("Capacitor").scroll_to_me();
    h.run();
    click(&mut h, "Capacitor");
    let picked = h.state().parts.selected.clone();
    assert!(picked.is_some() && picked != first, "the person picked another row than the first");
    live(&mut h, "window.set_catalog_query", json!({"window": 0, "query": ""})).unwrap();
    assert_eq!(h.state().parts.selected, picked, "the same text keeps the picked row");
    live(&mut h, "window.set_catalog_query", json!({"window": 0, "query": "res"})).unwrap();
    assert_ne!(h.state().parts.selected, picked, "a new text selects among its own results");
}

/// The expanded chooser holds other live commands while it is open, as it holds the editor's
/// own controls behind it. Its search text is one of its own controls, so the command runs.
#[test]
fn the_expanded_chooser_takes_the_command_and_still_holds_others() {
    let mut h = catalog(false);
    let held = live(&mut h, "view.fit", json!({"view": 0})).unwrap_err();
    assert!(held.contains("Close the Parts Catalog or switch it to compact mode"), "{held}");
    live(&mut h, "window.set_catalog_query", json!({"window": 0, "query": "cap"})).unwrap();
    assert!(h.state().parts.is_modal(), "the chooser stays open and expanded");
    assert_eq!(inspected(&h), "cap");
}

/// A refused call changes nothing: a window that is not open, a text that is missing, not text,
/// not one line or too long, an unknown parameter, a catalog that is not showing, and a window
/// whose focused view is not a schematic.
#[test]
fn a_refused_query_changes_nothing() {
    let mut h = catalog(true);
    live(&mut h, "window.set_catalog_query", json!({"window": 0, "query": "cap"})).unwrap();
    let (kept, before) = (browsing(&h), document(&h));
    let long = "r".repeat(513);
    let accented = "é".repeat(257);
    for (params, reason) in [
        (json!({"window": 999, "query": "res"}), "There is no open window 999"),
        (json!({"window": 0}), "query"),
        (json!({"query": "res"}), "window"),
        (json!({"window": 0, "query": 7}), "`query` must be library search text of at most 512 bytes"),
        (json!({"window": 0, "query": long}), "`query` must be library search text of at most 512 bytes"),
        (json!({"window": 0, "query": accented}), "`query` must be library search text of at most 512 bytes"),
        (json!({"window": 0, "query": "res\nistor"}), "`query` must be one line"),
        (json!({"window": 0, "query": "res", "collection": "power"}), "collection"),
    ] {
        let refused = live(&mut h, "window.set_catalog_query", params.clone()).unwrap_err();
        assert!(refused.contains(reason), "{params}: {refused}");
        assert_eq!((browsing(&h), document(&h)), (kept.clone(), before.clone()), "{params}");
    }

    click(&mut h, "Close Parts Catalog");
    let (closed, before) = (browsing(&h), document(&h));
    let refused = live(&mut h, "window.set_catalog_query", json!({"window": 0, "query": "res"})).unwrap_err();
    assert!(refused.contains("Open the Parts Catalog"), "{refused}");
    assert_eq!((browsing(&h), document(&h)), (closed.clone(), before.clone()));
    assert_eq!(inspected(&h), "cap", "a closed catalog still reports the text it keeps");

    live(&mut h, "app.set_workspace", json!({"workspace": "board"})).unwrap();
    let before = document(&h);
    let refused = live(&mut h, "window.set_catalog_query", json!({"window": 0, "query": "res"})).unwrap_err();
    assert!(refused.contains("The Parts Catalog is available in a schematic view"), "{refused}");
    assert_eq!((browsing(&h), document(&h)), (closed, before));
}

/// The limit counts UTF-8 bytes, not characters: 256 two-byte letters fit and one more does not.
#[test]
fn the_text_limit_counts_bytes() {
    let mut h = catalog(true);
    let fits = "é".repeat(256);
    live(&mut h, "window.set_catalog_query", json!({"window": 0, "query": fits})).unwrap();
    assert_eq!(inspected(&h), fits.as_str());
}

/// A text that matches no part leaves no part behind it, typed or sent: nothing is selected
/// and the compact dock holds no manufacturer part or package of the row the earlier text
/// selected. The next matching text selects among its own results again. The rows come from a
/// loaded part library, as the starter symbols carry no part.
#[test]
fn a_text_with_no_match_drops_the_earlier_part() {
    for sent in [false, true] {
        let mut h = catalog(true);
        h.state_mut().session.execute(library::sources::LOAD, &json!({"source":"native-parts","documents":native_documents()})).unwrap();
        h.run();
        type_query(&mut h, "Generic resistor");
        assert!(h.state().parts.selected.is_some() && h.state().parts.part.is_some(), "sent {sent}: a matching text selects a part");
        if sent {
            live(&mut h, "window.set_catalog_query", json!({"window": 0, "query": "no such part"})).unwrap();
        } else {
            clear_query(&mut h);
            type_query(&mut h, "no such part");
        }
        assert!(h.state().parts.selected.is_none(), "sent {sent}: nothing matches");
        assert!(h.state().parts.part.is_none(), "sent {sent}: the earlier part is dropped");
        live(&mut h, "window.set_catalog_query", json!({"window": 0, "query": "Generic resistor"})).unwrap();
        assert!(h.state().parts.selected.is_some() && h.state().parts.part.is_some(), "sent {sent}: a matching text selects again");
    }
}

/// A Parts Library pane taken over a schematic view hides that window's catalog though the
/// catalog stays open behind it, so the search text is refused there and nothing changes.
#[test]
fn a_service_pane_over_the_schematic_refuses_the_query() {
    let mut h = catalog(true);
    live(&mut h, "window.set_catalog_query", json!({"window": 0, "query": "cap"})).unwrap();
    live(&mut h, "app.set_workspace", json!({"workspace": "library"})).unwrap();
    assert!(h.state().parts.open, "the catalog stays open behind the pane");
    assert!(h.query_by_label("Search parts").is_none(), "the pane hides the search field");
    let (kept, before) = (browsing(&h), document(&h));
    let refused = live(&mut h, "window.set_catalog_query", json!({"window": 0, "query": "res"})).unwrap_err();
    assert!(refused.contains("The Parts Catalog is available in a schematic view"), "{refused}");
    assert_eq!((browsing(&h), document(&h)), (kept, before));
    assert_eq!(inspected(&h), "cap");
}

/// Home takes the place of the main window's workspace and hides its catalog though the catalog
/// stays open behind it, so the search text is refused there and nothing changes. Back in the
/// workspace the field is on screen again and takes the text.
#[test]
fn home_over_the_workspace_refuses_the_query() {
    let mut h = catalog(true);
    live(&mut h, "window.set_catalog_query", json!({"window": 0, "query": "cap"})).unwrap();
    live(&mut h, "app.set_home", json!({"shown": true})).unwrap();
    assert!(h.state().parts.open, "the catalog stays open behind Home");
    assert!(h.query_by_label("Search parts").is_none(), "Home hides the search field");
    let (kept, before) = (browsing(&h), document(&h));
    let refused = live(&mut h, "window.set_catalog_query", json!({"window": 0, "query": "res"})).unwrap_err();
    assert!(refused.contains("Home is showing"), "{refused}");
    assert_eq!((browsing(&h), document(&h)), (kept, before));
    assert_eq!(inspected(&h), "cap");

    live(&mut h, "app.set_home", json!({"shown": false})).unwrap();
    live(&mut h, "window.set_catalog_query", json!({"window": 0, "query": "res"})).unwrap();
    assert_eq!(h.get_by_label("Search parts").value().as_deref(), Some("res"));
}

/// A compact dock collapsed to its header hides the search field though the catalog stays open,
/// so the search text is refused and nothing changes. `window.set_catalog_mode` shows the whole
/// dock again, and then the field takes the text.
#[test]
fn a_dock_collapsed_to_its_header_refuses_the_query() {
    let mut h = catalog(true);
    live(&mut h, "window.set_catalog_query", json!({"window": 0, "query": "cap"})).unwrap();
    click(&mut h, "Collapse catalog panel");
    assert!(h.state().parts.open, "the collapsed dock is still open");
    assert!(h.query_by_label("Search parts").is_none(), "the header shows no search field");
    let (kept, before) = (browsing(&h), document(&h));
    let refused = live(&mut h, "window.set_catalog_query", json!({"window": 0, "query": "res"})).unwrap_err();
    assert!(refused.contains("collapsed to its header"), "{refused}");
    assert_eq!((browsing(&h), document(&h)), (kept, before));
    assert_eq!(inspected(&h), "cap");

    live(&mut h, "window.set_catalog_mode", json!({"window": 0, "mode": "compact"})).unwrap();
    live(&mut h, "window.set_catalog_query", json!({"window": 0, "query": "res"})).unwrap();
    assert_eq!(h.get_by_label("Search parts").value().as_deref(), Some("res"));
}
