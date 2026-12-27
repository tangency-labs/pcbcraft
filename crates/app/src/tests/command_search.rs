//! Command search (Ctrl+K): every command the live MCP connection offers, found by name from one
//! field that expands in place from the ribbon's Search commands control, chosen with the arrow
//! keys and run with Enter through the same dispatcher.

use egui::accesskit::Role;

use super::*;

/// The open search field, when command search is open.
fn field<'h>(h: &'h Harness<'_, PcbApp>) -> Option<egui_kittest::Node<'h>> {
    h.query_by_role_and_label(Role::TextInput, "Search commands")
}

/// The ribbon's closed Search commands control.
fn control<'h>(h: &'h Harness<'_, PcbApp>) -> Option<egui_kittest::Node<'h>> {
    h.query_by_role_and_label(Role::Button, "Search commands")
}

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
    assert!(field(&h).is_some());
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
/// fragment lists Undo before Redo (Undo is used more), so the keys end back on Undo.
#[test]
fn arrow_keys_choose_the_match_that_enter_runs() {
    let mut h = harness();
    let before = second_resistor(&mut h);
    search(&mut h, "edit.");
    h.key_press(Key::ArrowDown);
    h.key_press(Key::ArrowDown);
    h.key_press(Key::ArrowUp);
    h.key_press(Key::ArrowUp);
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
    assert!(field(&h).is_none(), "Escape closes the box");
    assert!(control(&h).is_some(), "the ribbon control is back in its place");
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
/// the field and the first match keep their places in all three states.
#[test]
fn command_search_box_does_not_move_when_a_hint_or_reason_appears() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    let places = |h: &Harness<'_, PcbApp>| (field(h).unwrap().rect(), h.get_by_label("Rename Project").rect());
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
    assert_eq!((selected(&h, "Redo"), selected(&h, "Undo")), (Some(false), Some(true)));
    h.key_press(Key::ArrowDown);
    h.run();
    assert_eq!((selected(&h, "Redo"), selected(&h, "Undo")), (Some(true), Some(false)));
    assert!(field(&h).unwrap().accesskit_node().is_focused(), "the field keeps keyboard focus");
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
    let field = field(&h).unwrap().rect();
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
    assert!(field(&h).is_some());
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

/// The ribbon advertises Ctrl+K in Manufacturing and the 3D render workspace too, so it opens
/// command search there.
#[test]
fn ctrl_k_opens_command_search_in_manufacturing_and_the_3d_render() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    let ctx = h.ctx.clone();
    h.state_mut().place_manufacturing(&ctx, pcbcraft_chrome::workspace::Placement::Here).unwrap();
    h.run();
    assert!(h.state().views.active.manufacturing.is_some());
    h.key_press_modifiers(Modifiers::COMMAND, Key::K);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::CommandSearch(_)), "Manufacturing");
    h.key_press(Key::Escape);
    h.run();
    h.state_mut().place_render(&ctx, pcbcraft_chrome::workspace::Placement::Here).unwrap();
    h.run();
    assert!(h.state().views.active.render.is_some());
    h.key_press_modifiers(Modifiers::COMMAND, Key::K);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::CommandSearch(_)), "3D render");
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

/// The compact Search commands control sits at the right end of the ribbon. A click on it, like
/// Ctrl+K, expands the field in place: focused, over the control's place and growing to the
/// left, with the matches directly below it. Escape folds it back into the control.
#[test]
fn the_ribbon_control_expands_in_place_with_the_results_below() {
    for open in ["click", "Ctrl+K"] {
        let mut h = harness();
        resistor_at_origin(&mut h);
        let closed = control(&h).expect("the ribbon has a Search commands control").rect();
        let ribbon = h.get_by_label("Choose workspace").rect();
        assert!(closed.min.y < ribbon.max.y && closed.max.y > ribbon.min.y - 120.0, "{open}: the control is in the ribbon at {closed:?}");
        let tabs = h.get_by_label("Libraries").rect();
        assert!(closed.min.x > tabs.max.x, "{open}: the control is right of the tabs");
        let fit = h.get_by_label("Fit schematic").rect();
        assert!(closed.min.x > fit.max.x, "{open}: Search commands is the last control on the row, after Fit");
        if open == "click" {
            control(&h).unwrap().click();
        } else {
            h.key_press_modifiers(Modifiers::COMMAND, Key::K);
        }
        h.run();
        let open_field = field(&h).unwrap_or_else(|| panic!("{open} opens command search"));
        assert!(open_field.accesskit_node().is_focused(), "{open}: the field takes keyboard focus");
        let at = open_field.rect();
        assert!(control(&h).is_none(), "{open}: the field takes the control's place");
        // The text area ends before the field's Esc keycap, at the control's right end.
        assert!(at.max.x <= closed.max.x && at.max.x > closed.max.x - 80.0, "{open}: the field {at:?} grows left from the control {closed:?}");
        assert!(at.width() > closed.width() * 2.0 && at.contains(closed.center()), "{open}: {at:?} expands over {closed:?}");
        let Dialog::CommandSearch(search) = &h.state().dialog else { panic!("{open} opens command search") };
        let first = search.highlighted().expect("an empty query lists every command").to_owned();
        let row = h.get_by_label(&first).rect();
        assert!(row.min.y >= at.max.y && row.min.y - at.max.y < 60.0, "{open}: the first match {row:?} is directly below the field {at:?}");
        assert!(row.min.x >= at.min.x - 60.0 && row.max.x <= closed.max.x + 1.0, "{open}: results {row:?} line up under the field {at:?}");
        h.key_press(Key::Escape);
        h.run();
        assert!(field(&h).is_none() && control(&h).is_some(), "{open}: Escape folds the field back into the control");
    }
}

/// Dismissal wins over running: Escape and Enter in the same frame close the box and run
/// nothing, so a highlighted Undo stays unrun.
#[test]
fn escape_and_enter_in_one_frame_close_without_running() {
    let mut h = harness();
    second_resistor(&mut h);
    let edited = h.state().session.snapshot().unwrap();
    search(&mut h, "undo");
    for key in [Key::Escape, Key::Enter] {
        h.input_mut().events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    }
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None), "the box closed");
    assert_same_content(&edited, &h.state().session.snapshot().unwrap());
}

/// A click outside the open box closes it without running the highlighted command.
#[test]
fn a_click_outside_closes_command_search_without_running() {
    let mut h = harness();
    second_resistor(&mut h);
    let edited = h.state().session.snapshot().unwrap();
    search(&mut h, "undo");
    let canvas = h.get_by_label("Schematic canvas").rect();
    same_frame_click(&mut h, canvas.left_bottom() + egui::vec2(40.0, -40.0));
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None), "the click outside closed the box");
    assert_same_content(&edited, &h.state().session.snapshot().unwrap());
}

/// Tab fills in the highlighted command's id, ready for its values; Shift+Enter runs a command
/// and keeps the box open for the next one.
#[test]
fn tab_fills_the_id_and_shift_enter_keeps_the_box_open() {
    let mut h = harness();
    let before = second_resistor(&mut h);
    search(&mut h, "undo");
    h.key_press(Key::Tab);
    h.run();
    let Dialog::CommandSearch(search) = &h.state().dialog else { panic!("Tab keeps the box open") };
    assert_eq!(search.query(), "edit.undo {}");
    h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
    h.run();
    assert_same_content(&before, &h.state().session.snapshot().unwrap());
    assert!(field(&h).is_some_and(|field| field.accesskit_node().is_focused()), "Shift+Enter keeps the box open and focused");
}

/// A retry that succeeds with Shift+Enter keeps the box open without the earlier refusal, as
/// after a command refused while a file job ran.
#[test]
fn a_successful_shift_enter_retry_clears_the_earlier_refusal() {
    let mut h = harness();
    let before = second_resistor(&mut h);
    search(&mut h, "undo");
    let Dialog::CommandSearch(search) = &mut h.state_mut().dialog else { panic!("the box is open") };
    *search.error() = Some("A file job is running".to_owned());
    h.run();
    assert!(h.query_by_label_contains("A file job is running").is_some(), "the refusal is shown");
    h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
    h.run();
    assert_same_content(&before, &h.state().session.snapshot().unwrap());
    let Dialog::CommandSearch(search) = &mut h.state_mut().dialog else { panic!("Shift+Enter keeps the box open") };
    assert_eq!(*search.error(), None, "the success clears the refusal");
    assert!(h.query_by_label_contains("A file job is running").is_none());
}

/// Fit stays one click away beside Search commands at a narrow window width too, in both
/// editors, including on the View tab. It fits the focused view without scrolling the ribbon.
#[test]
fn fit_and_search_stay_visible_at_narrow_widths() {
    for workspace in [Workspace::Schematic, Workspace::Board] {
        let sizes = [1400.0, 420.0, crate::MAIN_WINDOW_MIN_SIZE[0], crate::editor_windows::DETACHED_WINDOW_MIN_SIZE[0]];
        for (width, view_tab) in sizes.into_iter().flat_map(|width| [(width, false), (width, true)]) {
            let mut app = PcbApp::default();
            app.start_new_project_in(workspace);
            if view_tab {
                app.ribbon_tab = crate::VIEW_TAB;
            }
            let mut h = Harness::builder().with_size(egui::vec2(width, 850.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
            h.run();
            assert_eq!(h.state().ribbon_tab == crate::VIEW_TAB, view_tab);
            let fit = if workspace == Workspace::Schematic { "Fit schematic" } else { "Fit board" };
            let screen = h.ctx.content_rect();
            let (button, search) = (h.get_by_label(fit).rect(), control(&h).expect("Search commands is shown").rect());
            assert!(
                screen.contains_rect(button) && screen.contains_rect(search),
                "{workspace:?} {width}, View tab={view_tab}: {button:?} {search:?} in {screen:?}"
            );
            assert!(!button.intersects(search), "{workspace:?} {width}, View tab={view_tab}: Fit and Search commands do not overlap");
            let view = h.state().views.active.id();
            let zoom = h.state().views.active.camera.zoom() * 4.0;
            h.state_mut().views.active.camera.set_zoom(zoom);
            let zoomed = h.state().views.active.camera.zoom();
            h.get_by_label(fit).click();
            h.run();
            assert_eq!(h.state().views.active.id(), view);
            assert_ne!(h.state().views.active.camera.zoom(), zoomed, "{workspace:?} {width}, View tab={view_tab}: Fit fits the focused view");
        }
    }
}

/// The desktop command palette shares the engine's ranked keyword and EDA-synonym search core
/// with MCP `list_commands`, returning identical match order across Altium/KiCad terminology
/// while preserving the `id {json}` typed-argument fast path.
#[test]
fn command_search_matches_engine_ranking_and_eda_synonyms() {
    use pcbcraft_engine::command_search::search_descriptors;

    let live_descriptors: Vec<serde_json::Value> = pcbcraft_engine::catalog()
        .iter()
        .filter(|command| !pcbcraft_engine::headless_only(command.id))
        .map(pcbcraft_engine::Command::to_json)
        .chain(window_commands::window_catalog())
        .chain(crate::ui_automation::catalog())
        .collect();

    let mut h = harness();
    resistor_at_origin(&mut h);

    for query in ["trace", "copper pour", "polygon", "ratnest", "airwire", "drc", "gerber", "overlay", "designator", "schematic", "edit.", "undo"] {
        search(&mut h, query);
        let Dialog::CommandSearch(box_state) = &h.state().dialog else {
            panic!("Ctrl+K opens command search for `{query}`");
        };
        let expected: Vec<&str> =
            search_descriptors(&live_descriptors, query).into_iter().map(|hit| live_descriptors[hit.index]["id"].as_str().unwrap()).collect();
        let actual = box_state.matched_ids();
        assert_eq!(actual, expected, "GUI palette ranking diverged from engine search core for `{query}`");
        assert!(!actual.is_empty(), "expected matches for `{query}`");
        h.key_press(Key::Escape);
        h.run();
    }

    // Spot-check key Altium/KiCad synonym results in the live palette (including window commands).
    search(&mut h, "trace");
    let Dialog::CommandSearch(box_state) = &h.state().dialog else { panic!("trace search open") };
    assert_eq!(box_state.matched_ids().first().copied(), Some("pcb.add_tracks"));
    h.key_press(Key::Escape);
    h.run();

    search(&mut h, "airwire");
    let Dialog::CommandSearch(box_state) = &h.state().dialog else { panic!("airwire search open") };
    let airwire = box_state.matched_ids();
    // Four dedicated ratsnest view commands (visibility, net, class, class color) plus placement report.
    assert!(airwire.iter().take(5).any(|&id| id == "view.set_ratsnest_visibility"), "expected ratsnest toggle in top 5: {airwire:?}");
    assert!(airwire.iter().take(5).any(|&id| id == "view.set_ratsnest_class"), "expected ratsnest class visibility in top 5: {airwire:?}");
    assert!(airwire.iter().take(5).any(|&id| id == "view.set_ratsnest_class_color"), "expected ratsnest class color in top 5: {airwire:?}");
    assert!(airwire.iter().take(5).any(|&id| id == "pcb.placement_report"), "expected placement report in top 5: {airwire:?}");
    h.key_press(Key::Escape);
    h.run();

    // Typed `id {json}` fast path bypasses fuzzy/synonym ranking and matches only the exact ID.
    search(&mut h, "pcb.add_tracks {}");
    let Dialog::CommandSearch(box_state) = &h.state().dialog else { panic!("typed line search open") };
    assert_eq!(box_state.matched_ids(), vec!["pcb.add_tracks"]);
}

/// Command search needs no local MCP connection: with none enabled, a reversible edit runs from
/// its name through the in-process dispatcher, the box closes, no text field keeps the keyboard,
/// and Ctrl+Z on the canvas at once undoes the edit through the shared history.
#[test]
fn an_edit_run_without_a_connection_returns_the_keyboard_to_the_canvas_for_undo() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    assert!(h.state().live_control.is_none(), "the editor has no local connection");
    let before = h.state().session.snapshot().unwrap();
    search(&mut h, "create board");
    h.key_press(Key::Enter);
    h.run();
    assert!(h.state().session.project().unwrap().board_target().is_some(), "{:?}", h.state().message);
    assert!(matches!(h.state().dialog, Dialog::None), "the box closes after the run");
    assert!(!h.ctx.egui_wants_keyboard_input(), "no field keeps keyboard focus after the run");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_same_content(&before, &h.state().session.snapshot().unwrap());
}

/// A command whose values the window cannot fill in does not run from its name: Enter only
/// fills in its id, the box keeps the keyboard and names the values it needs, and the project
/// is unchanged.
#[test]
fn a_command_that_needs_values_does_not_run_from_its_name() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    let before = h.state().session.snapshot().unwrap();
    search(&mut h, "rename project");
    h.key_press(Key::Enter);
    h.run();
    let Dialog::CommandSearch(search) = &h.state().dialog else { panic!("the box stays open") };
    assert_eq!(search.query(), "project.rename {");
    assert!(h.query_by_label_contains("Rename Project needs name").is_some(), "the box names the missing values");
    assert!(h.ctx.egui_wants_keyboard_input(), "the field keeps the keyboard for the values");
    assert_same_content(&before, &h.state().session.snapshot().unwrap());
}

/// Run the actual search field so that both dispatcher results and dialog state are exercised.
fn run_export(h: &mut Harness<'_, PcbApp>, id: &str, params: &Value) {
    search(h, &format!("{id} {params}"));
    h.key_press(Key::Enter);
    h.run();
}

#[test]
fn command_search_delivers_schematic_pdf_and_keeps_a_busy_save_intact() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    let id = pcbcraft_engine::schematic_pdf::EXPORT_PDF;
    run_export(&mut h, id, &json!({}));
    assert!(field(&h).is_none());
    let (name, bytes) = h.state().fabrication_exports.captured_file.clone().unwrap();
    assert!(name.ends_with(".pdf"));
    assert!(bytes.starts_with(b"%PDF"));
    run_export(&mut h, id, &json!({"style":"color"}));
    assert!(field(&h).is_some());
    assert!(h.query_by_label_contains("Finish the current schematic PDF export first").is_some());
    assert_eq!(h.state().fabrication_exports.captured_file.as_ref(), Some(&(name, bytes)));
}

#[test]
fn command_search_saves_drawing_and_bom_bytes_with_the_requested_options() {
    use base64::Engine as _;
    for (id, format) in [
        (pcbcraft_engine::board::assembly::drawing::EXPORT_ASSEMBLY_DRAWING, None),
        (pcbcraft_engine::EXPORT_BOM, Some("csv")),
        (pcbcraft_engine::EXPORT_BOM, Some("xlsx")),
    ] {
        let mut h = super::board_views::board_harness();
        let notes = super::manufacturing::assembly_drawing_board(&mut h, true);
        let params = match format {
            Some(format) => json!({"format":format}),
            None => json!({"notes_layer":notes}),
        };
        let reply = h.state_mut().session.execute(id, &params).unwrap();
        let file = &reply["file"];
        let contents = file["contents"].as_str().unwrap();
        let expected =
            if format == Some("csv") { contents.as_bytes().to_vec() } else { base64::engine::general_purpose::STANDARD.decode(contents).unwrap() };
        run_export(&mut h, id, &params);
        let (name, bytes) = h.state().fabrication_exports.captured_file.as_ref().unwrap();
        assert_eq!(name, file["name"].as_str().unwrap());
        assert_eq!(bytes, &expected);
    }
}

/// Command search runs `pcb.export_print_set` for a saved set and saves the command's PDF.
#[test]
fn command_search_saves_the_print_set_pdf() {
    use base64::Engine as _;
    let mut h = super::board_views::board_harness();
    super::manufacturing::assembly_drawing_board(&mut h, true);
    let set = super::manufacturing::save_print_set(&mut h, None);
    let params = json!({"print_set":set});
    let id = pcbcraft_engine::EXPORT_PRINT_SET;
    let reply = h.state_mut().session.execute(id, &params).unwrap();
    let expected = base64::engine::general_purpose::STANDARD.decode(reply["file"]["contents"].as_str().unwrap()).unwrap();
    let revision = h.state().session.revision();
    run_export(&mut h, id, &params);
    let (name, bytes) = h.state().fabrication_exports.captured_file.as_ref().unwrap();
    assert_eq!(name, reply["file"]["name"].as_str().unwrap());
    assert_eq!(bytes, &expected);
    assert_eq!(h.state().session.revision(), revision);
}

#[test]
fn command_search_saves_board_archives_without_editing() {
    for id in [pcbcraft_engine::EXPORT_FABRICATION, pcbcraft_engine::EXPORT_ASSEMBLY] {
        let mut h = super::board_views::board_harness();
        super::manufacturing::assembly_drawing_board(&mut h, true);
        let session = &h.state().session;
        let before = session.revision();
        let expected = if id == pcbcraft_engine::EXPORT_FABRICATION {
            session.export_fabrication_archive(&json!({}))
        } else {
            session.export_assembly_archive(&json!({}))
        }
        .unwrap();
        run_export(&mut h, id, &json!({}));
        let (name, archive) = h.state().fabrication_exports.captured.as_ref().unwrap();
        assert!(name.ends_with(".zip"));
        assert_eq!(archive.bytes(), expected.bytes());
        assert_eq!(before, h.state().session.revision());
    }
}

#[test]
fn command_search_refuses_unknown_archive_options_before_saving() {
    let mut h = super::board_views::board_harness();
    super::manufacturing::assembly_drawing_board(&mut h, true);
    run_export(&mut h, pcbcraft_engine::EXPORT_FABRICATION, &json!({"typo":true}));
    assert!(field(&h).is_some());
    assert!(h.state().fabrication_exports.captured.is_none());
}

/// Plot Test Points saves the engine's PDF for a board of any size: a plot that live MCP refuses
/// with `cap_exceeded` is still saved here, which is what that refusal tells the user to do. An
/// open dialog and a running export still refuse it, and nothing edits the project.
#[test]
fn command_search_saves_a_test_point_plot_above_the_live_reply_limit() {
    use base64::Engine as _;
    use pcbcraft_mcp::live::{MAX_REPLY_BYTES, call_editor};

    let id = pcbcraft_engine::EXPORT_TEST_POINT_PLOT;
    let mut h = super::board_test_points::open_board();
    let (board, footprint) = {
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        (board.target.board, board.footprints().next().unwrap().id)
    };
    super::board_test_points::set_mark(&mut h, &json!({"kind":"pad","footprint":footprint,"pad":"2"}), json!("both"));
    let params = json!({"board":board,"purpose":"assembly"});

    // Pick the command as Enter does, without a frame that would lay out the long name below.
    search(&mut h, &format!("{id} {params}"));
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let Dialog::CommandSearch(picked) = std::mem::replace(&mut app.dialog, Dialog::None) else { panic!("the box is open") };

    // Each page prints the project name as two hexadecimal digits per character, so a saved name
    // this long makes a PDF over the limit from a small board.
    let before = app.session.snapshot().unwrap();
    let mut long = pcbcraft_engine::Project::clone(&before);
    long.name = "A".repeat(3_300_000);
    assert!(app.session.adopt_saved_name(&before, &Arc::new(long)));
    let before = app.session.snapshot().unwrap();
    let revision = app.session.revision();

    let request = json!({"method":"engine.execute","params":{"command":id,"params":params}});
    let refused = call_editor(&mut crate::live_editor::LiveEditor { app: &mut *app, ctx: &ctx }, &request).unwrap_err();
    assert_eq!(refused.code(), "cap_exceeded");
    assert!(refused.message().contains("Plot Test Points in the desktop editor"), "{refused}");

    // An open dialog holds the command, as it does for live MCP.
    app.dialog = Dialog::About;
    app.pick_command(&ctx, picked, 0, false);
    assert!(app.message.as_ref().is_some_and(|reason| reason.contains(id)), "{:?}", app.message);
    assert!(app.fabrication_exports.captured_file.is_none());

    app.dialog = Dialog::None;
    app.open_command_search(&ctx);
    let Dialog::CommandSearch(mut picked) = std::mem::replace(&mut app.dialog, Dialog::None) else { panic!("the box is open") };
    picked.set_query(format!("{id} {params}"));
    app.pick_command(&ctx, picked, 0, false);
    assert!(matches!(app.dialog, Dialog::None), "the save closes the box");
    assert_eq!(app.message, None);
    let reply = app.session.execute(id, &params).unwrap();
    let contents = reply["file"]["contents"].as_str().unwrap();
    assert!(contents.len() > MAX_REPLY_BYTES);
    let (name, bytes) = app.fabrication_exports.captured_file.take().unwrap();
    assert_eq!(name, reply["file"]["name"].as_str().unwrap());
    assert!(bytes == base64::engine::general_purpose::STANDARD.decode(contents).unwrap(), "the saved file is the engine's PDF");

    // The save above still holds the export slot, so a second one is refused with the reason.
    app.open_command_search(&ctx);
    let Dialog::CommandSearch(mut picked) = std::mem::replace(&mut app.dialog, Dialog::None) else { panic!("the box is open") };
    picked.set_query(format!("{id} {params}"));
    app.pick_command(&ctx, picked, 0, false);
    let Dialog::CommandSearch(kept) = &mut app.dialog else { panic!("a refusal keeps the box open") };
    assert_eq!(kept.error().as_deref(), Some("Finish the current test-point plot export first."));
    assert!(app.fabrication_exports.captured_file.is_none());
    assert_eq!(app.session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
}
