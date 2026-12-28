//! The Parts Catalog library choice over live MCP (#61): `window.set_catalog_collection` chooses
//! what a **Libraries** row or the **Library** list chooses, and `inspect_editor` reports it for
//! each window as `catalog_collection`. Neither touches the project, its unsaved mark or its history.
use super::*;
use egui_kittest::Harness;
use serde_json::Value;

/// The command under test.
const COMMAND: &str = "window.set_catalog_collection";
/// The starter library's choice, as inspection reports it.
const BASIC: &str = "library:basic-components";
/// The built-in power library's choice.
const POWER: &str = "library:power";

/// Send one command through the production live dispatcher, as an attached client does, then
/// paint so the catalog settles as it does after a click.
fn live(h: &mut Harness<'_, PcbApp>, id: &str, params: Value) -> Result<Value, String> {
    let ctx = h.ctx.clone();
    let result = pcbcraft_mcp::live::call_editor(
        &mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx },
        &json!({"method":"engine.execute","params":{"command":id,"params":params}}),
    );
    h.run();
    result.map_err(|failure| failure.to_string())
}

/// Choose `collection` in the main window through the command.
fn send(h: &mut Harness<'_, PcbApp>, collection: &str) -> Result<Value, String> {
    live(h, COMMAND, json!({"window": 0, "collection": collection}))
}

/// What `inspect_editor` reports as the main window's catalog library choice.
fn inspected(h: &Harness<'_, PcbApp>) -> Value {
    crate::window_commands::inspect_editor(h.state())["windows"][0]["catalog_collection"].clone()
}

/// Everything a library choice may change in the catalog and everything it must keep: the
/// library, the selected row and its part, the search text and category, the presentation and
/// what the window saves.
fn browsing(h: &Harness<'_, PcbApp>) -> String {
    let parts = &h.state().parts;
    format!(
        "{:?} {:?} part {} {:?} {:?} {:?} open {} {:?}",
        parts.collection,
        parts.selected,
        parts.part.is_some(),
        parts.query,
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

/// A new project with the catalog open as the wide expanded chooser or the compact dock.
fn catalog(compact: bool) -> Harness<'static, PcbApp> {
    let mut h = editor(1400.);
    if compact {
        click(&mut h, "Dock Parts Catalog");
    }
    assert_eq!(h.state().parts.is_modal(), !compact);
    h
}

/// Choose a library as a person does: its **Libraries** row in the wide expanded chooser, or
/// an entry of the **Library** list in the compact dock.
fn choose(h: &mut Harness<'_, PcbApp>, compact: bool, name: &str) {
    if compact {
        click(h, "Library");
    }
    click(h, name);
}

/// The command is listed with the other window commands and takes the window and the choice.
#[test]
fn the_catalog_collection_command_is_in_the_window_catalog() {
    let catalog = crate::window_commands::window_catalog();
    let command = catalog.iter().find(|command| command["id"] == COMMAND).expect("window.set_catalog_collection is listed");
    assert_eq!(command["params"]["required"], json!(["window", "collection"]));
    assert_eq!(command["params"]["properties"].as_object().unwrap().len(), 2);
    let collection = &command["params"]["properties"]["collection"];
    assert!(collection["description"].as_str().unwrap().contains("`all` or `library:<ID>`"), "the two forms are named: {collection}");
}

/// In the expanded chooser and in the compact dock, the command leaves the catalog as choosing
/// the same library there does, and `all` leaves it as choosing **All libraries** does: the same
/// library, selected row, search text, category and presentation. `inspect_editor` reports the
/// choice either way. The project, its revision, its unsaved mark and its history stay as they
/// were, and no placement starts.
#[test]
fn the_command_leaves_the_catalog_as_choosing_a_library_does() {
    for compact in [false, true] {
        let mut chosen = catalog(compact);
        assert_eq!(inspected(&chosen), "all", "compact {compact}: a new catalog shows all libraries");
        choose(&mut chosen, compact, "Basic components");
        assert_eq!(chosen.state().parts.collection, Collection::Library("basic-components".into()));
        assert_eq!(inspected(&chosen), BASIC, "compact {compact}: inspection reports what was chosen");

        let mut sent = catalog(compact);
        let project = sent.state().session.snapshot().unwrap();
        let before = document(&sent);
        send(&mut sent, BASIC).unwrap();
        assert_eq!(sent.state().parts.collection, Collection::Library("basic-components".into()), "compact {compact}: the catalog shows the library");
        assert_eq!(inspected(&sent), BASIC);
        assert_eq!(browsing(&sent), browsing(&chosen), "compact {compact}: the command and the control leave the same catalog");

        choose(&mut chosen, compact, "All libraries");
        assert_eq!(inspected(&chosen), "all", "compact {compact}: inspection reports All libraries");
        send(&mut sent, "all").unwrap();
        assert_eq!(inspected(&sent), "all");
        assert_eq!(browsing(&sent), browsing(&chosen), "compact {compact}: `all` and All libraries leave the same catalog");

        assert!(std::sync::Arc::ptr_eq(&project, &sent.state().session.snapshot().unwrap()));
        assert_eq!(document(&sent), before);
        assert!(sent.state().views.active.schematic.tool.is_none(), "compact {compact}: no placement starts");
    }
}

/// The controls and the command edit one choice: each reads what the other chose. Sending the
/// library the catalog already shows, or clicking its **Libraries** row, changes nothing, so a
/// row the person picked stays selected; another library selects among its own parts.
#[test]
fn the_command_and_the_library_controls_share_one_choice() {
    let mut h = catalog(false);
    choose(&mut h, false, "Basic components");
    assert_eq!(inspected(&h), BASIC);
    send(&mut h, "all").unwrap();
    assert_eq!(h.state().parts.collection, Collection::All, "the command replaces what the row chose");
    choose(&mut h, false, "Basic components");
    assert_eq!(inspected(&h), BASIC, "the row replaces what the command chose");

    let first = h.state().parts.selected.clone();
    h.get_by_label("Resistor").scroll_to_me();
    h.run();
    click(&mut h, "Resistor");
    let picked = h.state().parts.selected.clone();
    assert!(picked.is_some() && picked != first, "the person picked another row than the first");
    send(&mut h, BASIC).unwrap();
    assert_eq!(h.state().parts.selected, picked, "the same library keeps the picked row");
    let kept = browsing(&h);
    choose(&mut h, false, "Basic components");
    assert_eq!(h.state().parts.selected, picked, "the row of the library already shown keeps the picked row");
    assert_eq!(browsing(&h), kept, "and everything else the catalog shows");
    send(&mut h, POWER).unwrap();
    assert_eq!(inspected(&h), POWER);
    assert!(h.state().parts.selected.is_some() && h.state().parts.selected != picked, "another library selects among its own parts");
}

/// The expanded chooser holds other live commands while it is open, as it holds the editor's
/// own controls behind it. Its library list is one of its own controls, so the command runs.
#[test]
fn the_expanded_chooser_takes_the_command_and_still_holds_others() {
    let mut h = catalog(false);
    let held = live(&mut h, "view.fit", json!({"view": 0})).unwrap_err();
    assert!(held.contains("Close the Parts Catalog or switch it to compact mode"), "{held}");
    send(&mut h, BASIC).unwrap();
    assert!(h.state().parts.is_modal(), "the chooser stays open and expanded");
    assert_eq!(inspected(&h), BASIC);
}

/// A refused call changes nothing: a window that is not open, a choice that is missing, not
/// text, empty, not a listed library or a bare library ID, an unknown parameter, a catalog that
/// is not showing, and a window whose focused view is not a schematic.
#[test]
fn a_refused_collection_changes_nothing() {
    let mut h = catalog(true);
    send(&mut h, BASIC).unwrap();
    let (kept, before) = (browsing(&h), document(&h));
    for (params, reason) in [
        (json!({"window": 999, "collection": "all"}), "There is no open window 999"),
        (json!({"window": 0}), "collection"),
        (json!({"collection": "all"}), "window"),
        (json!({"window": 0, "collection": 7}), "`collection` must be"),
        (json!({"window": 0, "collection": ""}), "`collection` must be"),
        (json!({"window": 0, "collection": "library:no-such-library"}), "of a library the Parts Catalog lists"),
        (json!({"window": 0, "collection": "power"}), "of a library the Parts Catalog lists"),
        (json!({"window": 0, "collection": "all", "query": "res"}), "query"),
    ] {
        let refused = live(&mut h, COMMAND, params.clone()).unwrap_err();
        assert!(refused.contains(reason), "{params}: {refused}");
        assert_eq!((browsing(&h), document(&h)), (kept.clone(), before.clone()), "{params}");
    }

    click(&mut h, "Close Parts Catalog");
    let (closed, before) = (browsing(&h), document(&h));
    let refused = send(&mut h, POWER).unwrap_err();
    assert!(refused.contains("Open the Parts Catalog"), "{refused}");
    assert_eq!((browsing(&h), document(&h)), (closed.clone(), before.clone()));
    assert_eq!(inspected(&h), BASIC, "a closed catalog still reports the library it keeps");

    live(&mut h, "app.set_workspace", json!({"workspace": "board"})).unwrap();
    let before = document(&h);
    let refused = send(&mut h, POWER).unwrap_err();
    assert!(refused.contains("The Parts Catalog is available in a schematic view"), "{refused}");
    assert_eq!((browsing(&h), document(&h)), (closed, before));
}

/// A library that holds no part for the search text leaves no part behind it, chosen or sent:
/// nothing is selected and the compact dock holds no manufacturer part or package of the row
/// the earlier library selected. Back in all libraries the text selects among its results
/// again. The rows come from a loaded part library, as the starter symbols carry no part.
#[test]
fn a_library_with_no_match_drops_the_earlier_part() {
    for sent in [false, true] {
        let mut h = catalog(true);
        h.state_mut().session.execute(library::sources::LOAD, &json!({"source":"native-parts","documents":native_documents()})).unwrap();
        h.run();
        click(&mut h, "Search parts");
        h.get_by_label("Search parts").type_text("Generic resistor");
        h.run();
        assert!(h.state().parts.selected.is_some() && h.state().parts.part.is_some(), "sent {sent}: the text selects a part");
        if sent {
            send(&mut h, BASIC).unwrap();
        } else {
            choose(&mut h, true, "Basic components");
        }
        assert_eq!(inspected(&h), BASIC);
        assert!(h.state().parts.selected.is_none(), "sent {sent}: the starter library has no such part");
        assert!(h.state().parts.part.is_none(), "sent {sent}: the earlier part is dropped");
        send(&mut h, "all").unwrap();
        assert!(h.state().parts.selected.is_some() && h.state().parts.part.is_some(), "sent {sent}: all libraries select again");
    }
}

/// A library whose source was removed stays the catalog's choice until another is chosen, as
/// the **Library** list keeps it marked unavailable. Inspection still reports it and sending
/// it again changes nothing; once another library is chosen it is no longer offered.
#[test]
fn a_removed_library_stays_chosen_until_another_is_chosen() {
    let mut h = catalog(true);
    h.state_mut().session.execute(library::sources::LOAD, &json!({"source":"native-parts","documents":native_documents()})).unwrap();
    h.run();
    send(&mut h, "library:parts-demo").unwrap();
    assert_eq!(inspected(&h), "library:parts-demo");
    h.state_mut().session.apply(library::sources::REMOVE, &json!({"source":"native-parts"})).unwrap();
    h.run();
    assert_eq!(inspected(&h), "library:parts-demo", "the removed library is still the choice");
    let kept = browsing(&h);
    send(&mut h, "library:parts-demo").unwrap();
    assert_eq!(browsing(&h), kept, "the choice the catalog already shows changes nothing");
    send(&mut h, "all").unwrap();
    let refused = send(&mut h, "library:parts-demo").unwrap_err();
    assert!(refused.contains("of a library the Parts Catalog lists"), "{refused}");
    assert_eq!(inspected(&h), "all");
}

/// A Parts Library pane taken over a schematic view hides that window's catalog though the
/// catalog stays open behind it, so the library choice is refused there and nothing changes.
#[test]
fn a_service_pane_over_the_schematic_refuses_the_collection() {
    let mut h = catalog(true);
    send(&mut h, BASIC).unwrap();
    live(&mut h, "app.set_workspace", json!({"workspace": "library"})).unwrap();
    assert!(h.state().parts.open, "the catalog stays open behind the pane");
    assert!(h.query_by_label("Search parts").is_none(), "the pane hides the catalog");
    let (kept, before) = (browsing(&h), document(&h));
    let refused = send(&mut h, POWER).unwrap_err();
    assert!(refused.contains("The Parts Catalog is available in a schematic view"), "{refused}");
    assert_eq!((browsing(&h), document(&h)), (kept, before));
    assert_eq!(inspected(&h), BASIC);
}

/// Home takes the place of the main window's workspace and hides its catalog though the catalog
/// stays open behind it, so the library choice is refused there and nothing changes. Back in
/// the workspace the list is on screen again and takes the choice.
#[test]
fn home_over_the_workspace_refuses_the_collection() {
    let mut h = catalog(true);
    send(&mut h, BASIC).unwrap();
    live(&mut h, "app.set_home", json!({"shown": true})).unwrap();
    assert!(h.state().parts.open, "the catalog stays open behind Home");
    assert!(h.query_by_label("Search parts").is_none(), "Home hides the catalog");
    let (kept, before) = (browsing(&h), document(&h));
    let refused = send(&mut h, POWER).unwrap_err();
    assert!(refused.contains("Home is showing"), "{refused}");
    assert_eq!((browsing(&h), document(&h)), (kept, before));
    assert_eq!(inspected(&h), BASIC);

    live(&mut h, "app.set_home", json!({"shown": false})).unwrap();
    send(&mut h, POWER).unwrap();
    assert_eq!(inspected(&h), POWER);
}

/// A compact dock collapsed to its header hides the **Library** list though the catalog stays
/// open, so the library choice is refused and nothing changes. `window.set_catalog_mode` shows
/// the whole dock again, and then the list takes the choice.
#[test]
fn a_dock_collapsed_to_its_header_refuses_the_collection() {
    let mut h = catalog(true);
    send(&mut h, BASIC).unwrap();
    click(&mut h, "Collapse catalog panel");
    assert!(h.state().parts.open, "the collapsed dock is still open");
    assert!(h.query_by_label("Library").is_none(), "the header shows no Library list");
    let (kept, before) = (browsing(&h), document(&h));
    let refused = send(&mut h, POWER).unwrap_err();
    assert!(refused.contains("collapsed to its header"), "{refused}");
    assert_eq!((browsing(&h), document(&h)), (kept, before));
    assert_eq!(inspected(&h), BASIC);

    live(&mut h, "window.set_catalog_mode", json!({"window": 0, "mode": "compact"})).unwrap();
    send(&mut h, POWER).unwrap();
    assert_eq!(inspected(&h), POWER);
    h.get_by_label("Library");
}
