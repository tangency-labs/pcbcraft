//! Command search (Ctrl+K): every command the live MCP connection offers, found by name from one
//! box, chosen with the arrow keys and run with Enter through the same dispatcher.

use super::*;

/// Open command search with its shortcut and type `text` into the focused field.
fn search(h: &mut Harness<'_, PcbApp>, text: &str) {
    h.key_press_modifiers(Modifiers::COMMAND, Key::K);
    h.run();
    h.input_mut().events.push(egui::Event::Text(text.to_owned()));
    h.run();
}

/// Place a second resistor, so there is an edit to undo, and return the project before it.
fn second_resistor(h: &mut Harness<'_, PcbApp>) -> Arc<pcbcraft_engine::Project> {
    resistor_at_origin(h);
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session().revision();
    h.state_mut()
        .session
        .apply(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": 5_080_000, "y_nm": 0, "expected_revision": revision}))
        .unwrap();
    h.run();
    before
}

/// The box searches exactly what live MCP `list_commands` offers, in its order: the engine
/// catalog without headless-only commands, then the window and UI input commands.
#[test]
fn command_search_lists_every_command_live_mcp_offers() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    h.key_press_modifiers(Modifiers::COMMAND, Key::K);
    h.run();
    let Dialog::CommandSearch(search) = &h.state().dialog else { panic!("Ctrl+K opens command search") };
    let window = window_commands::window_catalog();
    let automation = crate::ui_automation::catalog();
    let expected: Vec<&str> = pcbcraft_engine::catalog()
        .iter()
        .map(|command| command.id)
        .filter(|id| !pcbcraft_engine::headless_only(id))
        .chain(window.iter().chain(&automation).filter_map(|command| command["id"].as_str()))
        .collect();
    assert_eq!(search.ids(), expected);
    assert!(h.query_by_label("Search commands").is_some());
}

/// Typing a command's name and pressing Enter runs the best match: Undo reverts the last edit.
#[test]
fn ctrl_k_finds_a_command_by_name_and_enter_runs_it() {
    let mut h = harness();
    let before = second_resistor(&mut h);
    search(&mut h, "undo");
    h.key_press(Key::Enter);
    h.run();
    assert_same_content(&before, &h.state().session.snapshot().unwrap());
}

/// The arrow keys move through the matches before Enter runs the highlighted one. Matching an id
/// fragment lists Redo before Undo (by title), so one Down step reaches Undo.
#[test]
fn arrow_keys_choose_the_match_that_enter_runs() {
    let mut h = harness();
    let before = second_resistor(&mut h);
    search(&mut h, "edit.");
    h.key_press(Key::ArrowDown);
    h.key_press(Key::ArrowDown);
    h.key_press(Key::ArrowUp);
    h.key_press(Key::ArrowDown);
    h.key_press(Key::Enter);
    h.run();
    assert_same_content(&before, &h.state().session.snapshot().unwrap());
}

/// Escape closes the box and runs nothing.
#[test]
fn escape_closes_command_search_without_running_a_command() {
    let mut h = harness();
    second_resistor(&mut h);
    let edited = h.state().session.snapshot().unwrap();
    search(&mut h, "undo");
    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label("Search commands").is_none(), "Escape closes the box");
    assert_same_content(&edited, &h.state().session.snapshot().unwrap());
    h.key_press(Key::Enter);
    h.run();
    assert_same_content(&edited, &h.state().session.snapshot().unwrap());
}

/// A command that needs values takes them as JSON after its id: Enter on Rename Project only
/// fills in its id, and the typed name then runs it. Invalid JSON keeps the box open with the
/// reason and changes nothing.
#[test]
fn values_are_typed_as_json_after_the_command_id() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    let name = |h: &Harness<'_, PcbApp>| h.state().session.project().unwrap().name.clone();
    let original = name(&h);
    search(&mut h, "rename project");
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(name(&h), original, "a command that needs values does not run without them");
    h.input_mut().events.push(egui::Event::Text("oops".into()));
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(name(&h), original);
    assert!(h.query_by_label_contains("not valid JSON").is_some(), "the box says why it did not run");
    for _ in 0.."oops".len() {
        h.key_press(Key::Backspace);
    }
    h.run();
    h.input_mut().events.push(egui::Event::Text("\"name\": \"Renamed\"}".into()));
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(name(&h), "Renamed");
}

/// The box stays where it is when the values hint or a refusal line appears under the list:
/// the title and the field keep their places in all three states.
#[test]
fn command_search_box_does_not_move_when_a_hint_or_reason_appears() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    let places = |h: &Harness<'_, PcbApp>| (h.get_by_label("Search commands").rect(), h.get_by_label("Search Commands").rect());
    search(&mut h, "rename project");
    let plain = places(&h);
    h.key_press(Key::Enter);
    h.run();
    assert!(h.query_by_label_contains("needs name").is_some(), "the values hint is shown");
    assert_eq!(places(&h), plain, "the values hint does not move the box");
    h.input_mut().events.push(egui::Event::Text("oops".into()));
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(h.query_by_label_contains("not valid JSON").is_some(), "the reason is shown");
    assert_eq!(places(&h), plain, "the reason does not move the box");
}

/// The accessibility tree says which match Enter runs: the highlighted row is selected, the
/// others are not, and moving the highlight keeps keyboard focus in the field.
#[test]
fn the_highlighted_match_is_selected_for_assistive_technology() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    search(&mut h, "edit.");
    // The app bar has its own Undo and Redo buttons; the match row is the node with a selection state.
    let selected = |h: &Harness<'_, PcbApp>, title: &str| h.query_all_by_label(title).find_map(|node| node.accesskit_node().is_selected());
    assert_eq!((selected(&h, "Redo"), selected(&h, "Undo")), (Some(true), Some(false)));
    h.key_press(Key::ArrowDown);
    h.run();
    assert_eq!((selected(&h, "Redo"), selected(&h, "Undo")), (Some(false), Some(true)));
    assert!(h.get_by_label("Search commands").accesskit_node().is_focused(), "the field keeps keyboard focus");
}

/// Typing after the list was scrolled down brings the new first match, which Enter would run,
/// back into view instead of leaving it above the visible part of the list.
#[test]
fn typing_after_scrolling_shows_the_match_enter_runs() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    search(&mut h, "");
    for _ in 0..40 {
        h.key_press(Key::ArrowDown);
    }
    h.run();
    h.input_mut().events.push(egui::Event::Text("e".into()));
    h.run();
    let Dialog::CommandSearch(search) = &h.state().dialog else { panic!("the box stays open") };
    let title = search.highlighted().expect("a command matches").to_owned();
    let field = h.get_by_label("Search commands").rect();
    let row = h.get_by_label(&title).rect();
    assert!(row.min.y >= field.max.y, "the highlighted {title} at {row:?} is above the list under the field at {field:?}");
}

/// Commands run with the live connection's refusals: New Project is refused while the open
/// project has unsaved changes, the box says why, and the project is kept.
#[test]
fn command_search_keeps_the_live_refusals_that_protect_unsaved_work() {
    let mut h = harness();
    second_resistor(&mut h);
    let edited = h.state().session.snapshot().unwrap();
    search(&mut h, "project.new {}");
    h.key_press(Key::Enter);
    h.run();
    assert_same_content(&edited, &h.state().session.snapshot().unwrap());
    assert!(h.query_by_label_contains("unsaved changes").is_some(), "the refusal is shown");
}

/// File > Search Commands… opens the same box, and a window command that addresses a view
/// runs on the focused one: Update PCB from Schematic opens its review from its name alone.
#[test]
fn file_menu_opens_command_search_and_window_commands_address_the_focused_view() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    choose(&mut h, "File", "Search Commands…");
    assert!(h.query_by_label("Search commands").is_some());
    h.input_mut().events.push(egui::Event::Text("update pcb from schematic".into()));
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::BoardUpdate(_)), "{:?}", h.state().message);
}

/// Ctrl+K opens the box wherever Ctrl+, opens Preferences: in the Symbol Editor and in the
/// Parts Library too.
#[test]
fn ctrl_k_opens_command_search_in_the_library_workspaces() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    h.state_mut().new_library_item(pcbcraft_engine::authoring::Kind::Symbol);
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::K);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::CommandSearch(_)), "Symbol Editor");
    h.key_press(Key::Escape);
    h.run();
    let ctx = h.ctx.clone();
    h.state_mut().open_library_workspace(&ctx);
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::K);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::CommandSearch(_)), "Parts Library");
}

/// The window fills in the current revision a project command checks, as its own controls do,
/// so Create Board runs from its name alone.
#[test]
fn command_search_runs_a_revision_checked_command_from_its_name() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    assert!(h.state().session.project().unwrap().board_target().is_none());
    search(&mut h, "create board");
    h.key_press(Key::Enter);
    h.run();
    assert!(h.state().session.project().unwrap().board_target().is_some(), "{:?}", h.state().message);
}
