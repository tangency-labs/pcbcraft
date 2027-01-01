//! Review, assignment and cursor placement share the engine command and approval boundaries.
use super::*;
use pcbcraft_engine::{
    ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT, PREVIEW_UPDATE,
    board::padstack::SET_PAD_PROPERTIES,
    persistence::{decode_documents, encode_documents},
};

/// Apply an ordinary revision-bound fixture command through the application's shared dispatcher.
fn edit(h: &mut Harness<'_, PcbApp>, command: &str, mut params: Value) {
    if !matches!(command, "edit.undo" | "edit.redo") {
        params["expected_revision"] = json!(h.state().session.revision());
    }
    h.state_mut().run(command, &params);
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.run();
}

/// One original captured component and optional pinned package keep tests independent of libraries on disk.
fn fixture(assigned: bool) -> Harness<'static, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400.0, 900.0));
    resistor_with_board_at_origin(&mut h);
    if assigned {
        assign(&mut h, "resistor-0402", json!({"1":"1","2":"2"}));
    }
    h
}

/// Resolve a supported pinned package from the engine catalog, then assign explicit terminal identities.
fn assign(h: &mut Harness<'_, PcbApp>, definition: &str, mapping: Value) {
    let package = h.state().session.project().unwrap().footprint_catalog().into_iter().find(|package| package.id == definition).unwrap();
    let component = h.state().session.project().unwrap().components().next().unwrap().id();
    edit(
        h,
        ASSIGN_FOOTPRINT,
        json!({"component":component,"library":package.library,"definition":package.id,"definition_revision":package.revision,"mapping":mapping}),
    );
}

/// Place the fixture's actual canonical component rather than assuming allocator order.
fn place_first(h: &mut Harness<'_, PcbApp>, x: i64, y: i64) {
    let component = h.state().session.project().unwrap().components().next().unwrap().id();
    edit(h, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":x,"y_nm":y}));
}

/// Change a visible property through its current symbol while retaining its annotation.
fn change_value(h: &mut Harness<'_, PcbApp>) {
    let project = h.state().session.project().unwrap();
    let symbol = project.symbols().first().unwrap().id();
    let reference = project.components().next().unwrap().reference().to_owned();
    edit(h, pcbcraft_engine::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":reference,"value":"2k"}));
}

/// Open from the promoted Capture action, exercising normal availability and modal ownership.
fn open(h: &mut Harness<'_, PcbApp>) {
    h.remove_cursor();
    h.run();
    click(h, "Update PCB from schematic");
    assert!(matches!(h.state().dialog, Dialog::BoardUpdate(_)), "dialog {:?}; message {:?}", h.state().dialog, h.state().message);
}

/// Opening, Enter and dismissal never create a board. Explicit creation uses the primary
/// action as a separate undoable edit, with title close and Escape discarding the draft.
#[test]
fn no_board_review_cancel_and_explicit_creation_have_distinct_history() {
    let mut h = harness();
    h.state_mut().start_new_project();
    h.run();
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    open(&mut h);
    h.key_press(Key::Enter);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::BoardUpdate(_)));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    click(&mut h, "Close Update PCB from Schematic");
    assert_eq!(h.state().session.revision(), revision);
    assert!(h.state().session.project().unwrap().board_target().is_none());

    open(&mut h);
    h.key_press(Key::Escape);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    open(&mut h);
    click(&mut h, "Create board");
    let created = h.state().session.snapshot().unwrap();
    assert!(created.board_target().is_some());
    assert_eq!(h.state().session.revision(), revision + 1);
    assert!(h.get_by_label("Update PCB").accesskit_node().is_disabled());
    click(&mut h, "Close");
    assert!(Arc::ptr_eq(&created, &h.state().session.snapshot().unwrap()));
    edit(&mut h, "edit.undo", json!({}));
    assert!(h.state().session.project().unwrap().board_target().is_none());
}

/// Update accepts changes once, opens a disposable placement and resumes unplaced work after reopen.
#[test]
fn initial_update_apply_undo_reopen_and_noop_use_the_real_dialog() {
    let mut h = fixture(true);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    open(&mut h);
    let schematic = h.state().views.active.id();
    let board = h.state().session.project().unwrap().board_target().unwrap();
    let plan = h.state().session.cached_board_update().unwrap().plan_token;
    let symbol = h.state().session.project().unwrap().symbols()[0].id();
    click(&mut h, "Reveal affected parts");
    h.get_by_label_contains("Not placed on PCB");
    assert_eq!(
        h.get_by_label("Add footprint R1: basic-components / resistor-0402 · r4.").accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::True)
    );
    let app = h.state();
    assert_eq!(app.views.highlight_for(schematic, &app.session).single_symbol(), Some(symbol.as_str()));
    assert!(app.session.project().unwrap().board_view(board).unwrap().footprint_ids().len() == 0);
    assert!(app.views.active.schematic.selection.is_empty());
    assert!(matches!(app.dialog, Dialog::BoardUpdate(_)));
    assert_eq!(app.session.cached_board_update().unwrap().plan_token, plan);
    assert_eq!(app.session.revision(), revision);
    click(&mut h, "Update PCB");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().views.active.board.placement.is_some());
    assert_eq!(h.state().views.active.workspace, Workspace::Board);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().footprints().count(), 0);
    h.key_press(Key::Escape);
    h.run();
    assert!(h.state().views.active.board.placement.is_none());
    let accepted = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    edit(&mut h, "edit.undo", json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    edit(&mut h, "edit.redo", json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), accepted);
    h.state_mut().session.open_snapshot(decode_documents(&accepted).unwrap());
    h.run();
    open(&mut h);
    h.get_by_label("PCB is up to date.");
    assert!(h.get_by_label("Update PCB").accesskit_node().is_disabled());
    h.get_by_label("1 footprint ready to place");
    click(&mut h, "Place footprints");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), accepted);
    click(&mut h, "PCB canvas");
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().footprints().count(), 1);
    edit(&mut h, "edit.undo", json!({}));
    super::assert_same_content(&decode_documents(&accepted).unwrap(), &h.state().session.snapshot().unwrap());
}

/// Use the checkbox in the real dialog and confirm the unchecked part is still pending.
#[test]
fn selective_apply_checkbox_leaves_assignment_pending() {
    let mut h = fixture(true);
    add_assigned_resistor(&mut h);
    let before = h.state().session.revision();
    open(&mut h);
    click(&mut h, "Add footprint R2: basic-components / resistor-0603 · r4.");
    assert_eq!(h.state().session.revision(), before);
    click(&mut h, "Place new footprints after updating");
    click(&mut h, "Update PCB");
    assert_eq!(h.state().session.revision(), before + 1);
    let assignments = h.state().session.project().unwrap().footprint_assignments();
    assert_eq!(assignments[0]["pending_update"], false);
    assert_eq!(assignments[1]["pending_update"], true);
    let accepted = assignments[0]["component"].as_str().unwrap();
    let snapshot = h.state().session.snapshot().unwrap();
    h.get_by_label("1 footprint ready to place");
    h.get_by_label("1 remaining difference.");
    h.get_by_label("Add footprint R2: basic-components / resistor-0603 · r4.");
    assert!(h.query_by_label("Add footprint R1: basic-components / resistor-0402 · r4.").is_none());
    assert!(h.state().session.cached_board_update().is_none());
    click(&mut h, "Review again");
    assert_eq!(h.state().session.cached_board_update().unwrap().change_choices.len(), 1);
    h.get_by_label("Add footprint R2: basic-components / resistor-0603 · r4.");
    h.get_by_label("1 footprint ready to place");
    click(&mut h, "Place footprints");
    assert!(matches!(h.state().dialog, Dialog::None));
    let placement = h.state().views.active.board.placement.as_ref().unwrap();
    assert_eq!(placement.components, [accepted]);
    assert_eq!(h.state().session.revision(), before + 1);
    assert!(Arc::ptr_eq(&h.state().session.snapshot().unwrap(), &snapshot));
    assert_eq!(h.state().session.project().unwrap().footprint_assignments()[1]["pending_update"], true);
}

/// Before the first accepted baseline, unplaced additions cannot bypass Update PCB via Place footprints.
#[test]
fn unplaced_additions_cannot_resume_placement_before_first_acceptance() {
    let mut h = fixture(true);
    add_assigned_resistor(&mut h);
    let no_baseline =
        |h: &Harness<'_, PcbApp>| h.state().session.project().unwrap().footprint_assignments().iter().all(|a| a.get("pending_update").is_none());
    assert!(no_baseline(&h));
    let before = h.state().session.revision();
    open(&mut h);
    assert!(h.query_by_label("Place footprints").is_none());
    assert!(h.query_by_label("2 footprints ready to place").is_none());

    click(&mut h, "Add footprint R2: basic-components / resistor-0603 · r4.");
    assert!(h.query_by_label("Place footprints").is_none());
    assert!(h.query_by_label("1 footprint ready to place").is_none());

    click(&mut h, "Add footprint R1: basic-components / resistor-0402 · r4.");
    assert!(h.get_by_label("Update PCB").accesskit_node().is_disabled());
    assert!(h.query_by_label("Place footprints").is_none());
    assert_eq!(h.state().session.revision(), before);
    assert!(no_baseline(&h));
    assert!(h.state().views.active.board.placement.is_none());
}

/// Returning from a package correction cannot silently approve a previously unchecked change.
#[test]
fn package_correction_requires_fresh_selection_review() {
    let mut h = fixture(true);
    edit(&mut h, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":20_000_000,"y_nm":0}));
    open(&mut h);
    let add_first = "Add footprint R1: basic-components / resistor-0402 · r4.";
    click(&mut h, add_first);
    click(&mut h, "Assign footprint to R2");
    click(&mut h, "basic-components / Resistor 0402 (1005 metric) · r4");
    click(&mut h, "Assign");
    let after_assignment = h.state().session.revision();
    h.get_by_label("Previous unchecked choices cannot carry over. Review again and reselect changes before applying.");
    assert!(h.get_by_label("Update PCB").accesskit_node().is_disabled());
    assert!(h.state().session.cached_board_update().is_none());
    click(&mut h, "Review again");
    click(&mut h, add_first);
    click(&mut h, "Place new footprints after updating");
    click(&mut h, "Update PCB");
    assert_eq!(h.state().session.revision(), after_assignment + 1);
    let assignments = h.state().session.project().unwrap().footprint_assignments();
    assert_eq!(assignments[0]["pending_update"], true);
    assert_eq!(assignments[1]["pending_update"], false);
}

/// A board saved before display names were stored lists its generated net name as a rename, and
/// Apply accepts it in one step.
#[test]
fn a_legacy_net_name_is_reviewed_as_a_rename() {
    let mut h = super::board_tracks::routable();
    let mut documents = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let (format, name) = ("pcbcraft-board-baseline/4", "\"display_name\":\"Net-0001\",");
    let bytes = documents.values_mut().find(|bytes| String::from_utf8_lossy(bytes).contains(format)).unwrap();
    let text = String::from_utf8(bytes.clone()).unwrap();
    assert_eq!(text.matches(name).count(), 1, "{text}");
    *bytes = text.replace(format, "pcbcraft-board-baseline/3").replace(name, "").into_bytes();
    h.state_mut().session.open_snapshot(decode_documents(&documents).unwrap());
    h.run();
    let app = h.state_mut();
    app.begin_board_update(app.views.active.id()).unwrap();
    h.run();
    h.get_by_label("Rename net R1.1 → Net-0001 — R1.1, R2.1.");
    assert!(h.query_by_label_contains("previous connections").is_none());
    let revision = h.state().session.revision();
    click(&mut h, "Update PCB");
    assert_eq!((h.state().message.as_ref(), h.state().session.revision()), (None, revision + 1));
    h.get_by_label("0 remaining differences.");
    click(&mut h, "Review again");
    h.get_by_label("PCB is up to date.");
}

/// A package change lists all incompatible placed-pad overrides and disables Apply.
/// Resetting the overrides makes the same desired package available for review.
#[test]
fn pad_override_conflicts_block_apply_until_reset() {
    let mut h = fixture(true);
    place_first(&mut h, 0, 0);
    edit(&mut h, pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, json!({}));
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    let footprint = board.footprint_ids().next().unwrap();
    for pad in ["1", "2"] {
        let board = h.state().session.project().unwrap().boards().next().unwrap();
        let mut properties = board.pad_properties(&footprint, pad).unwrap().effective.clone();
        properties.width_nm += 20_000;
        edit(&mut h, SET_PAD_PROPERTIES, json!({"footprint":footprint,"pad":pad,"properties":properties}));
    }
    assign(&mut h, "resistor-0603", json!({"1":"1","2":"2"}));
    let before = h.state().session.snapshot().unwrap();
    open(&mut h);
    h.get_by_label("Resolve 2 errors to continue.");
    for pad in ["1", "2"] {
        h.get_by_label(&format!("Reset the board-local override on R1 ({footprint}) pad {pad} in Pad Properties."));
    }
    assert!(h.get_by_label("Update PCB").accesskit_node().is_disabled());
    h.key_press(Key::Enter);
    h.run();
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    click(&mut h, "Close");

    for pad in ["1", "2"] {
        edit(&mut h, SET_PAD_PROPERTIES, json!({"footprint":footprint,"pad":pad,"properties":null}));
    }
    open(&mut h);
    assert!(h.query_by_label("Resolve 2 errors to continue.").is_none());
    assert!(!h.get_by_label("Update PCB").accesskit_node().is_disabled());
}

/// Missing packages explain the blocker; assignment refreshes the review without extra confirmation.
#[test]
fn package_blocker_chooser_returns_to_review_without_partial_apply() {
    let mut h = fixture(false);
    let before = h.state().session.snapshot().unwrap();
    open(&mut h);
    h.get_by_label("Resolve 1 error to continue.");
    assert!(h.get_by_label("Update PCB").accesskit_node().is_disabled());
    click(&mut h, "Assign footprint to R1");
    click(&mut h, "basic-components / Resistor 0402 (1005 metric) · r4");
    // Equal numbers are preselected, but a manually invalid map must remain an atomic refusal.
    click(&mut h, "Terminal 1");
    click(&mut h, "Pad 2");
    click(&mut h, "Assign");
    assert!(matches!(h.state().dialog, Dialog::Footprint(_)));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    click(&mut h, "Match numbers");
    click(&mut h, "Assign");
    assert!(matches!(h.state().dialog, Dialog::BoardUpdate(_)));
    assert!(!h.get_by_label("Update PCB").accesskit_node().is_disabled());
    assert!(h.query_by_label("Review again").is_none());
    click(&mut h, "Update PCB");
    assert_eq!(h.state().views.active.workspace, Workspace::Board);
    click(&mut h, "PCB canvas");
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().footprints().count(), 1);
}

/// Same-revision token replacement and ordinary edits require re-review; reopen cannot revive the form.
#[test]
fn stale_or_replaced_plan_cannot_apply_or_cancel_another_clients_preview() {
    let mut h = fixture(true);
    open(&mut h);
    let old = h.state().session.cached_board_update().unwrap().plan_token;
    let revision = h.state().session.revision();
    h.state_mut().session.apply(PREVIEW_UPDATE, &json!({"expected_revision":revision})).unwrap();
    let newer = h.state().session.cached_board_update().unwrap().plan_token;
    assert_ne!(old, newer);
    h.run();
    assert!(h.get_by_label("Update PCB").accesskit_node().is_disabled());
    click(&mut h, "Close");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.cached_board_update().unwrap().plan_token, newer);
    open(&mut h);
    let row = "Add footprint R1: basic-components / resistor-0402 · r4.";
    h.get_by_label(row);
    click(&mut h, "Changes (1)");
    assert!(h.query_by_label(row).is_none());
    change_value(&mut h);
    assert!(h.get_by_label("Update PCB").accesskit_node().is_disabled());
    click(&mut h, "Review again");
    h.get_by_label(row);
    assert!(!h.get_by_label("Update PCB").accesskit_node().is_disabled());
    let snapshot = h.state().session.snapshot().unwrap();
    h.state_mut().session.open_snapshot(snapshot);
    h.run();
    assert!(h.get_by_label("Update PCB").accesskit_node().is_disabled());
    assert!(h.query_by_label("Review again").is_none());
    click(&mut h, "Close");
}

/// Existing unrecorded placements require deliberate adoption before pending changes are inferred.
#[test]
fn existing_board_adoption_is_explicit_and_survives_cancel() {
    let mut h = fixture(true);
    place_first(&mut h, 10_000_000, 20_000_000);
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    open(&mut h);
    h.get_by_label("Use current state");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    click(&mut h, "Close");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    open(&mut h);
    click(&mut h, "Use current state");
    h.get_by_label("PCB is up to date.");
    let adopted = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    assert_ne!(adopted, before);
    click(&mut h, "Close");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), adopted);
    edit(&mut h, "edit.undo", json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// A replacement row highlights the existing placement and its symbol without approving the
/// change, taking focus, replacing the plan or modifying either view's edit selection.
#[test]
fn placed_package_choice_waits_for_update_and_preserves_layout() {
    let mut h = fixture(true);
    open(&mut h);
    click(&mut h, "Update PCB");
    h.key_press(Key::Escape);
    h.run();
    place_first(&mut h, 10_000_000, 20_000_000);
    let original = h.state().session.inspect()["project"]["board"]["footprints"][0].clone();
    let component = h.state().session.project().unwrap().components().next().unwrap().id();
    h.state_mut().begin_footprint_assignment(Some(component));
    h.run();
    click(&mut h, "basic-components / Resistor 0603 (1608 metric) · r4");
    click(&mut h, "Terminal 1");
    click(&mut h, "Pad 2");
    click(&mut h, "Terminal 2");
    click(&mut h, "Pad 1");
    click(&mut h, "Assign");
    h.get_by_label("Placed · update pending");
    assert_eq!(h.state().session.inspect()["project"]["board"]["footprints"][0]["definition"], original["definition"]);
    click(&mut h, "Close");
    let pcb = h.state().views.active.id();
    click(&mut h, "Choose workspace");
    click(&mut h, "Open Schematic beside current view");
    let schematic = h.state().views.hosts[&h.state().views.host]
        .layout
        .visible_views()
        .into_iter()
        .find(|&id| h.state().views.view(id).unwrap().workspace == Workspace::Schematic)
        .unwrap();
    h.state_mut().begin_board_update(pcb).unwrap();
    h.run();
    let focus = h.state().views.active.id();
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let plan = h.state().session.cached_board_update().unwrap().plan_token;
    let symbol = before.symbols()[0].id();
    let footprint = original["id"].as_str().unwrap();
    click(&mut h, "Reveal affected parts");
    let app = h.state();
    assert_eq!(app.views.board_highlight_for(pcb, &app.session), [footprint.to_owned()].into());
    assert_eq!(app.views.highlight_for(schematic, &app.session).single_symbol(), Some(symbol.as_str()));
    assert!(app.views.view(pcb).unwrap().board.selection.is_empty());
    assert!(app.views.view(schematic).unwrap().schematic.selection.is_empty());
    assert_eq!(app.views.active.id(), focus);
    assert!(matches!(app.dialog, Dialog::BoardUpdate(_)));
    assert_eq!(app.session.cached_board_update().unwrap().plan_token, plan);
    assert_eq!(app.session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
    h.get_by_label("Previous footprint for R1: basic-components / resistor-0402 · r4. Previous mapping: Pin 1 → pad 1, Pin 2 → pad 2.");
    click(&mut h, "Update PCB");
    assert!(matches!(h.state().dialog, Dialog::BoardUpdate(_)));
    assert!(h.state().views.active.board.placement.is_none());
    h.get_by_label("0 remaining differences.");
    let replaced = h.state().session.inspect()["project"]["board"]["footprints"][0].clone();
    assert_eq!(replaced["definition"], "resistor-0603");
    for field in ["id", "component", "x_nm", "y_nm", "rotation"] {
        assert_eq!(replaced[field], original[field], "preserve {field}");
    }
    assert_eq!(replaced["mapping"], json!({"1":"2","2":"1"}));
}

/// A report click explicitly reveals the other schematic pane even with follow off. The
/// originating schematic is also on the wrong sheet, but must keep its review authority.
#[test]
fn update_row_reveals_peer_sheet_without_retargeting_review_origin() {
    use crate::{editor_view::DocumentTarget, preferences::SelectionFollow};
    use pcbcraft_engine::{PLACE_SYMBOL, hierarchy::CREATE_CHILD};

    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    h.run();
    let root = h.state().session.project().unwrap().sheet_target();
    edit(&mut h, CREATE_CHILD, json!({"sheet":root.id(),"name":"Power","x_nm":12_700_000,"y_nm":12_700_000}));
    let project = h.state().session.project().unwrap();
    let child = project.child_sheet(project.sheet_symbols()[0].id).unwrap();
    edit(&mut h, PLACE_SYMBOL, json!({"sheet":child.id(),"definition":"resistor","x_nm":127_000_000,"y_nm":63_500_000}));
    assign(&mut h, "resistor-0402", json!({"1":"1","2":"2"}));
    place_first(&mut h, 0, 0);
    edit(&mut h, pcbcraft_engine::board::update::INITIALIZE_BASELINE, json!({}));
    assign(&mut h, "resistor-0603", json!({"1":"1","2":"2"}));
    let (origin, peer, pcb) = {
        let app = h.state_mut();
        app.browser.open = false;
        app.preferences.selection_follow = SelectionFollow::Off;
        let origin = app.views.active.id();
        let peer = app.views.open_beside(origin).unwrap();
        let pcb = app.views.open_beside(peer).unwrap();
        app.views.switch_workspace(pcb, Workspace::Board, &app.session);
        (origin, peer, pcb)
    };
    h.run();
    let before = h.state().session.snapshot().unwrap();
    let board = before.board_target().unwrap();
    let footprint = before.board_view(board).unwrap().footprint_ids().next().unwrap();
    let child_project = before.for_sheet(child).unwrap();
    let symbol = &child_project.symbols()[0];
    let symbol_id = symbol.id();
    assert_eq!(h.state().views.active.id(), origin);
    for pane in [origin, peer] {
        assert_eq!(h.state().views.view(pane).unwrap().target(), Some(DocumentTarget::Sheet(root)));
    }

    open(&mut h);
    let app = h.state();
    let host = app.views.host;
    let input = app.views.active.input(&app.session).unwrap();
    let camera = app.views.active.camera.saved_state();
    let plan = app.session.cached_board_update().unwrap().plan_token;
    click(&mut h, "Reveal affected parts");

    let app = h.state();
    // The peer pane shows a cached view of the child sheet; its root-sheet view stays cached.
    let (cached, shown) = app.views.pane(peer);
    assert_ne!(shown, peer);
    assert!(cached.contains(&peer));
    assert_eq!(app.views.view(peer).unwrap().target(), Some(DocumentTarget::Sheet(root)));
    let peer_view = app.views.view(shown).unwrap();
    assert_eq!(peer_view.target(), Some(DocumentTarget::Sheet(child)));
    assert_eq!(app.views.schematic_paint_highlight(shown, &app.session).single_symbol(), Some(symbol_id.as_str()));
    let peer_rect = h.get_by_label(&format!("Schematic canvas {}", shown.0 + 1)).rect();
    assert!(peer_rect.contains(peer_view.camera.screen(symbol.position, peer_rect)));
    assert_eq!(*app.views.board_paint_highlight(pcb, &app.session), [footprint].into());
    assert!(app.views.view(pcb).unwrap().board.selection.is_empty());
    assert!(peer_view.schematic.selection.is_empty());
    assert_eq!(app.views.active.id(), origin);
    assert_eq!(app.views.hosts[&host].focused, origin);
    assert_eq!(app.views.active.target(), Some(DocumentTarget::Sheet(root)));
    assert_eq!(app.views.active.input(&app.session), Some(input));
    assert_eq!(app.views.active.camera.saved_state(), camera);
    assert!(app.views.schematic_paint_highlight(origin, &app.session).is_empty());
    assert!(matches!(app.dialog, Dialog::BoardUpdate(_)));
    assert!(!h.get_by_label("Update PCB").accesskit_node().is_disabled());
    assert_eq!(app.session.cached_board_update().unwrap().plan_token, plan);
    assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
}

/// Changing desired state from the post-Apply placement handoff requires another review.
#[test]
fn package_change_from_applied_result_requires_review_before_placement() {
    let mut h = fixture(true);
    open(&mut h);
    click(&mut h, "Update PCB");
    h.key_press(Key::Escape);
    h.run();
    let component = h.state().session.project().unwrap().components().next().unwrap().id();
    h.state_mut().begin_footprint_assignment(Some(component));
    h.run();
    click(&mut h, "basic-components / Resistor 0603 (1608 metric) · r4");
    click(&mut h, "Assign");
    assert!(h.get_by_label("Place on board").accesskit_node().is_disabled());
    click(&mut h, "Close");
    open(&mut h);
    click(&mut h, "Update PCB");
    let placement = h.state().views.active.board.placement.as_ref().unwrap();
    assert_eq!(placement.candidate.boards().next().unwrap().footprints().next().unwrap().definition, "resistor-0603");
    click(&mut h, "PCB canvas");
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap().definition, "resistor-0603");
}

/// An outside edit invalidates the cursor group without placing stale geometry.
#[test]
fn outside_edit_while_placement_chooser_is_open_requires_review() {
    let mut h = fixture(true);
    open(&mut h);
    click(&mut h, "Update PCB");
    assert!(h.state().views.active.board.placement.is_some());
    change_value(&mut h);
    assert!(h.state().views.active.board.placement.is_none());
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().footprints().count(), 0);
    open(&mut h);
    h.get_by_label("PCB is up to date.");
    click(&mut h, "Place footprints");
    assert!(h.state().views.active.board.placement.is_some());
}

/// The live window action opens the same review and obeys existing modal and source-pane guards.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn live_update_action_and_browser_context_share_the_dialog() {
    let mut h = fixture(true);
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id();
    h.state_mut().run_window_command(&ctx, "app.update_pcb", &json!({"view":view.0})).unwrap();
    h.run();
    let token = h.state().session.cached_board_update().unwrap().plan_token;
    assert!(h.state_mut().run_window_command(&ctx, "app.update_pcb", &json!({"view":view.0})).is_err());
    assert_eq!(h.state().session.cached_board_update().unwrap().plan_token, token);
    click(&mut h, "Close");
    open_browser_row(&mut h, "Main", "Update PCB from schematic…");
    assert!(matches!(h.state().dialog, Dialog::BoardUpdate(_)));
    click(&mut h, "Close");
    assert!(h.state_mut().run_window_command(&ctx, "app.update_pcb", &json!({"view":999999})).is_err());
}

/// An MCP-opened inactive pane owns the chooser and placement, regardless of the render slot.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn inactive_update_source_keeps_assignment_and_placement_in_that_pane() {
    let mut h = fixture(true);
    let ctx = h.ctx.clone();
    let original = h.state().views.active.id();
    let source = h.state_mut().views.open_beside(original).unwrap();
    h.run();
    h.state_mut().views.bind(original);
    h.state_mut().run_window_command(&ctx, "app.update_pcb", &json!({"view":source.0})).unwrap();
    h.run();
    click(&mut h, "Update PCB");
    assert!(matches!(h.state().dialog, Dialog::None));
    let placement = h.state().views.view(source).unwrap().board.placement.as_ref().unwrap();
    assert_eq!(placement.source.view(), source);
    assert_eq!(h.state().views.view(source).unwrap().workspace, Workspace::Board);
    assert_eq!(h.state().views.view(original).unwrap().workspace, Workspace::Schematic);
    assert!(h.state().views.view(original).unwrap().board.placement.is_none());
}

/// Update one manufacturing flag while preserving the component's other authored properties.
fn exclude_last_component(h: &mut Harness<'_, PcbApp>) {
    let project = h.state().session.project().unwrap();
    let component = project.components().last().unwrap();
    let symbol = project.symbols().last().unwrap().id();
    let mut metadata = serde_json::to_value(&component.metadata).unwrap();
    metadata["attributes"]["exclude_from_board"] = json!(true);
    let params = json!({"symbol":symbol,"reference":component.reference(),"value":component.value(),"metadata":metadata});
    edit(h, pcbcraft_engine::SET_SYMBOL_FIELDS, params);
}

/// A nonphysical unassigned component does not block adopting existing placed physical parts.
#[test]
fn excluded_unassigned_component_does_not_block_legacy_adoption() {
    let mut h = fixture(true);
    place_first(&mut h, 0, 0);
    edit(&mut h, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":20_000_000,"y_nm":0}));
    exclude_last_component(&mut h);
    open(&mut h);
    assert!(!h.get_by_label("Use current state").accesskit_node().is_disabled());
    assert!(h.query_by_label("Assign footprint to R2").is_none());
    click(&mut h, "Use current state");
    h.get_by_label("PCB is up to date.");
    click(&mut h, "Close");
}

/// Resolving an eligible legacy package returns directly to the explicit adoption step.
#[test]
fn legacy_assignment_handoff_preserves_initialization_phase() {
    let mut h = fixture(true);
    place_first(&mut h, 0, 0);
    edit(&mut h, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":20_000_000,"y_nm":0}));
    open(&mut h);
    assert!(h.get_by_label("Use current state").accesskit_node().is_disabled());
    click(&mut h, "Assign footprint to R2");
    click(&mut h, "basic-components / Resistor 0402 (1005 metric) · r4");
    click(&mut h, "Match numbers");
    click(&mut h, "Assign");
    assert!(!h.get_by_label("Use current state").accesskit_node().is_disabled());
    assert!(h.query_by_label("Review again").is_none());
    click(&mut h, "Use current state");
    h.get_by_label("PCB is up to date.");
    h.get_by_label("1 footprint ready to place");
}

/// Initialization has a bounded, scrollable body even when many assignments are missing.
/// The last action remains reachable while the header and footer stay fixed.
#[test]
fn legacy_initialization_scrolls_to_last_missing_assignment() {
    let mut h = fixture(true);
    place_first(&mut h, 0, 0);
    for index in 0..20 {
        edit(&mut h, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":index*10_000_000,"y_nm":10_000_000}));
    }
    open(&mut h);
    h.set_size(egui::vec2(620., 650.));
    h.run();
    let header = h.get_by_label("Close Update PCB from Schematic").rect();
    let footer = h.get_by_label("Use current state").rect();
    h.get_by_label("Assign footprint to R21").scroll_to_me();
    h.run();
    let last = h.get_by_label("Assign footprint to R21").rect();
    assert!(last.top() > header.bottom() && last.bottom() < footer.top());
    assert_eq!(
        h.get_by_label("Use current state").rect(),
        footer,
        "before header: {header:?}; after header: {:?}",
        h.get_by_label("Close Update PCB from Schematic").rect()
    );
    h.get_by_label("Assign footprint to R21").click();
    h.run();
    h.get_by_label("basic-components / Resistor 0402 (1005 metric) · r4");
}

/// Reviewed removal remains visible, but retained excluded package intent is never a placement handoff.
#[test]
fn excluded_accepted_unplaced_part_is_reviewed_then_removed_from_handoff() {
    let mut h = fixture(true);
    open(&mut h);
    click(&mut h, "Update PCB");
    h.key_press(Key::Escape);
    h.run();
    exclude_last_component(&mut h);
    open(&mut h);
    h.get_by_label("1 warning to review.");
    click(&mut h, "Update PCB");
    assert!(matches!(h.state().dialog, Dialog::BoardUpdate(_)));
    assert!(h.state().views.active.board.placement.is_none());
    h.get_by_label("0 remaining differences.");
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().footprints().count(), 0);
}

/// Add another exact package through the shared command so a cursor group contains several parts.
fn add_assigned_resistor(h: &mut Harness<'_, PcbApp>) {
    edit(h, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":20_000_000,"y_nm":0}));
    let project = h.state().session.project().unwrap();
    let component = project.components().last().unwrap().id();
    let package = project.footprint_catalog().into_iter().find(|p| p.id == "resistor-0603").unwrap();
    edit(
        h,
        ASSIGN_FOOTPRINT,
        json!({"component":component,"library":package.library,"definition":package.id,"definition_revision":package.revision,"mapping":{"1":"2","2":"1"}}),
    );
}

/// Group rotation follows the screen in either view, keeps orientation visible and uses the
/// predicted physical geometry in one history edit. Cancellation preserves accepted assignments.
#[test]
fn group_cursor_rotation_commit_undo_and_cancel_share_one_placement_transaction() {
    for flipped in [false, true] {
        let mut h = fixture(true);
        add_assigned_resistor(&mut h);
        open(&mut h);
        click(&mut h, "Update PCB");
        h.state_mut().views.active.camera.set_mirrored(flipped);
        h.run();
        let accepted = h.state().session.snapshot().unwrap();
        assert_eq!(h.state().views.active.board.placement.as_ref().unwrap().components.len(), 2);
        let canvas = h.get_by_label("PCB canvas").rect();
        let pointer = canvas.center();
        h.hover_at(pointer);
        h.run();
        h.key_press(Key::R);
        h.run();
        assert_eq!(h.state().views.active.board.placement.as_ref().unwrap().rotation, if flipped { 270 } else { 90 });
        h.key_press_modifiers(egui::Modifiers::SHIFT, Key::R);
        h.run();
        assert_eq!(h.state().views.active.board.placement.as_ref().unwrap().rotation, 0);
        h.key_press(Key::R);
        h.run();
        let group = h.state().views.active.board.placement.as_ref().unwrap();
        assert_eq!(group.rotation, if flipped { 270 } else { 90 });
        assert_eq!(h.query_by_label("Bottom view").is_some(), flipped);
        assert!(Arc::ptr_eq(&accepted, &h.state().session.snapshot().unwrap()));
        let params = json!({"components":group.components,"x_nm":group.position.x_nm,"y_nm":group.position.y_nm,"rotation":group.rotation,"expected_revision":group.source.revision});
        let predicted = h.state().session.preview_footprint_placement(&params).unwrap();
        click_canvas_at(&mut h, pointer);
        let poses = |project: &pcbcraft_engine::Project| {
            project.boards().next().unwrap().footprints().map(|f| (f.component, f.position, f.rotation)).collect::<Vec<_>>()
        };
        assert_eq!(poses(&predicted), poses(h.state().session.project().unwrap()));
        assert_eq!(poses(&predicted).len(), 2);
        edit(&mut h, "edit.undo", json!({}));
        super::assert_same_content(&accepted, &h.state().session.snapshot().unwrap());
        open(&mut h);
        click(&mut h, "Place footprints");
        let before_cancel = h.state().session.snapshot().unwrap();
        h.get_by_label("PCB canvas").click_secondary();
        h.run();
        assert!(h.state().views.active.board.placement.is_none());
        assert!(Arc::ptr_eq(&before_cancel, &h.state().session.snapshot().unwrap()));
    }
}

/// A long missing-package report at compact widths keeps its reason and primary action inside
/// the viewport; toggling report details cannot push the fixed footer away.
#[test]
fn compact_update_keeps_primary_action_visible_for_a_long_component_list() {
    let mut h = fixture(false);
    for index in 0..20 {
        edit(&mut h, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":index*10_000_000,"y_nm":10_000_000}));
    }
    open(&mut h);
    h.set_size(egui::vec2(620., 760.));
    h.run();
    h.get_by_label("Resolve 21 errors to continue.");
    let action = h.get_by_label("Update PCB");
    assert!(action.accesskit_node().is_disabled());
    assert!(h.ctx.content_rect().contains_rect(action.rect()));
    let choose = h.get_by_label("Assign footprint to R1");
    assert!(h.ctx.content_rect().contains_rect(choose.rect()));
}

/// The new placement command is available through the live adapter and GUI Undo restores the
/// accepted unplaced state, while a modal still refuses document edits.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn live_group_placement_shares_ownership_and_gui_history() {
    let mut h = fixture(true);
    add_assigned_resistor(&mut h);
    open(&mut h);
    click(&mut h, "Update PCB");
    h.key_press(Key::Escape);
    h.run();
    let accepted = h.state().session.snapshot().unwrap();
    let components: Vec<_> = h.state().session.project().unwrap().components().map(|c| c.id()).collect();
    let request = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINTS,"params":{
        "components":components,"x_nm":0,"y_nm":0,"expected_revision":h.state().session.revision()}}});
    let ctx = h.ctx.clone();
    open(&mut h);
    assert!(pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx }, &request).is_err());
    click(&mut h, "Close");
    pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx }, &request).unwrap();
    h.run();
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().footprints().count(), 2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    super::assert_same_content(&accepted, &h.state().session.snapshot().unwrap());
}

/// Named pins receive defaults too: exact library data supplies the starter LED polarity, and
/// an ordinary two-pad package uses matching numbers. Browsing changes no authored state.
#[test]
fn named_terminals_receive_editable_defaults_including_known_led_polarity() {
    let mut h = fixture(false);
    edit(&mut h, pcbcraft_engine::PLACE_SYMBOL, json!({"definition":"led","x_nm":20_000_000,"y_nm":0}));
    let component = h.state().session.project().unwrap().components().last().unwrap().id();
    let before = h.state().session.snapshot().unwrap();
    h.state_mut().begin_footprint_assignment(Some(component.clone()));
    h.run();
    click(&mut h, "basic-components / Capacitor 0402 (1005 metric) · r4");
    let anode = h.get_by_label("Terminal 1 · Anode").rect();
    let cathode = h.get_by_label("Terminal 2 · Cathode").rect();
    assert_eq!(anode.x_range(), cathode.x_range(), "Named terminals share one pad-selector column");
    assert!(anode.width() > 200., "The pad selector fills the preview's control column: {anode:?}");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    click(&mut h, "Assign");
    let assignment = h.state().session.project().unwrap().footprint_assignments().into_iter().find(|a| a["component"] == component).unwrap();
    assert_eq!(assignment["mapping"], json!({"1":"1","2":"2"}));
    click(&mut h, "basic-components / LED 0402 (1005 metric) · r4");
    click(&mut h, "Assign");
    let assignment = h.state().session.project().unwrap().footprint_assignments().into_iter().find(|a| a["component"] == component).unwrap();
    assert_eq!(assignment["mapping"], json!({"1":"2","2":"1"}));
    // The suggested choices remain ordinary editable controls before another assignment.
    click(&mut h, "Terminal 1 · Anode");
    click(&mut h, "Pad 1");
    click(&mut h, "Terminal 2 · Cathode");
    click(&mut h, "Pad 2");
    click(&mut h, "Assign");
    click(&mut h, "Close");
    h.state_mut().begin_footprint_assignment(Some(component.clone()));
    h.run();
    click(&mut h, "basic-components / Capacitor 0402 (1005 metric) · r4");
    click(&mut h, "basic-components / LED 0402 (1005 metric) · r4");
    click(&mut h, "Assign");
    let assignment = h.state().session.project().unwrap().footprint_assignments().into_iter().find(|a| a["component"] == component).unwrap();
    assert_eq!(assignment["mapping"], json!({"1":"1","2":"2"}), "A saved custom mapping takes precedence over the library default");
}

/// A native handoff may wait for its target window to become focused; after its first active
/// frame, a later focus loss cancels normally. Neither transition creates physical geometry.
#[test]
fn pending_native_handoff_waits_for_focus_then_uses_normal_cancellation() {
    let mut h = fixture(true);
    open(&mut h);
    click(&mut h, "Update PCB");
    let accepted = h.state().session.snapshot().unwrap();
    // Simulate the captured handoff before its originating native host's first focused frame.
    h.state_mut().views.active.board.placement.as_mut().unwrap().handoff = true;
    h.input_mut().focused = false;
    h.event(egui::Event::WindowFocused(false));
    h.run();
    assert!(h.state().views.active.board.placement.as_ref().unwrap().handoff);
    h.input_mut().focused = true;
    h.event(egui::Event::WindowFocused(true));
    h.run();
    assert!(!h.state().views.active.board.placement.as_ref().unwrap().handoff);
    h.input_mut().focused = false;
    h.event(egui::Event::WindowFocused(false));
    h.run();
    assert!(h.state().views.active.board.placement.is_none());
    assert!(Arc::ptr_eq(&accepted, &h.state().session.snapshot().unwrap()));
}

/// Capture the clipboard command from the frame that handles the click.
fn copy_report(h: &mut Harness<'_, PcbApp>) -> String {
    h.get_by_label("Copy report").click();
    let mut copied = None;
    for _ in 0..3 {
        h.step();
        for command in &h.output().platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = command {
                copied = Some(text.clone());
            }
        }
    }
    h.run();
    copied.expect("Copy report should write to the clipboard")
}

/// With no detail rows, copy the comparison result without suggesting a failed comparison succeeded.
#[test]
fn copy_report_exports_summary_only_results() {
    let mut h = fixture(true);
    open(&mut h);
    click(&mut h, "Place new footprints after updating");
    click(&mut h, "Update PCB");
    let accepted = h.state().session.snapshot().unwrap();
    h.get_by_label("0 remaining differences.");
    assert_eq!(copy_report(&mut h), "0 remaining differences.");

    let error = pcbcraft_engine::CommandError::Unavailable("report budget".into());
    let reason = format!("Could not compare the updated PCB: {error}. Choose Review again to retry.");
    let Dialog::BoardUpdate(edit) = &mut h.state_mut().dialog else { panic!("Update PCB is not open") };
    edit.record_residual(Err(error));
    h.run();
    h.get_by_label(&reason);
    assert!(h.query_by_label("No changes.").is_none());
    assert_eq!(copy_report(&mut h), reason);
    assert!(Arc::ptr_eq(&accepted, &h.state().session.snapshot().unwrap()));
}

/// Collapsing report groups and copying never change approval or authored state; a collapsed
/// error still blocks Update PCB and keeps its status line.
#[test]
fn report_groups_and_copy_leave_blockers_and_project_state_unchanged() {
    let mut h = fixture(false);
    let before = h.state().session.snapshot().unwrap();
    open(&mut h);
    let token = h.state().session.cached_board_update().unwrap().plan_token;
    click(&mut h, "Errors (1)");
    assert!(h.query_by_label("R1: no footprint assigned.").is_none());
    h.get_by_label("Resolve 1 error to continue.");
    assert!(h.get_by_label("Update PCB").accesskit_node().is_disabled());
    let copied = copy_report(&mut h);
    assert!(copied.contains("R1: no footprint assigned.") && !copied.contains("Add footprint R1:"));
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.cached_board_update().unwrap().plan_token, token);
    click(&mut h, "Errors (1)");
    h.get_by_label("R1: no footprint assigned.");
    click(&mut h, "Assign footprint to R1");
    assert!(matches!(h.state().dialog, Dialog::Footprint(_)));
}

/// Disabling the placement option accepts electrical changes while keeping the report open;
/// the same accepted unplaced parts can later enter the normal cursor tool.
#[test]
fn placement_option_can_leave_an_updated_report_without_starting_a_cursor_group() {
    let mut h = fixture(true);
    edit(&mut h, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":20_000_000,"y_nm":0}));
    open(&mut h);
    click(&mut h, "Place new footprints after updating");
    click(&mut h, "Update PCB");
    h.get_by_label("PCB updated.");
    h.get_by_label("1 remaining difference.");
    assert!(h.query_by_label("Add footprint R1: basic-components / resistor-0402 · r4.").is_none());
    assert!(h.state().session.cached_board_update().is_none());
    assert!(matches!(h.state().dialog, Dialog::BoardUpdate(_)));
    assert!(h.state().views.active.board.placement.is_none());
    assert!(h.get_by_label("Update PCB").accesskit_node().is_disabled());
    let row = "R2: no footprint assigned.";
    assert!(!h.get_by_label(row).accesskit_node().is_disabled());
    let source = h.state().views.active.id();
    click(&mut h, row);
    assert!(!h.state().views.schematic_paint_highlight(source, &h.state().session).is_empty());

    change_value(&mut h);
    let app = h.state();
    let document = app.views.active.target();
    let camera = app.views.active.camera.saved_state();
    let revision = app.session.revision();
    let stale = h.get_by_label(row);
    assert!(stale.accesskit_node().is_disabled());
    let stale_point = stale.rect().center();
    click_canvas_at(&mut h, stale_point);
    let app = h.state();
    assert_eq!(app.views.active.id(), source);
    assert_eq!(app.views.active.target(), document);
    assert_eq!(app.views.active.camera.saved_state(), camera);
    assert!(app.views.schematic_paint_highlight(source, &app.session).is_empty());
    assert_eq!(app.session.revision(), revision);
    assert!(matches!(app.dialog, Dialog::BoardUpdate(_)));
    assert!(h.query_by_label("Place footprints").is_none());
    assert!(!h.get_by_label("Copy report").accesskit_node().is_disabled());
    h.get_by_label_contains("Errors (").click();
    h.run();
    assert!(h.query_by_label(row).is_none());
    h.get_by_label_contains("Errors (").click();
    h.run();
    assert!(h.get_by_label(row).accesskit_node().is_disabled());
    click(&mut h, "Review again");
    click(&mut h, "Place footprints");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().views.active.board.placement.is_some());
}

/// With automatic placement still enabled, a removal with no placement group
/// leaves the post-Apply report open with the skipped addition and its reason.
#[test]
fn update_without_a_placement_group_keeps_the_blocked_residual_visible() {
    let mut h = fixture(true);
    place_first(&mut h, 3_000_000, 4_000_000);
    edit(&mut h, pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, json!({}));
    let old = h.state().session.project().unwrap().symbols()[0].id();
    edit(&mut h, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":20_000_000,"y_nm":0}));
    edit(&mut h, pcbcraft_engine::DELETE_SYMBOL, json!({"symbol":old}));
    let before = h.state().session.revision();
    open(&mut h);
    h.get_by_label("Place new footprints after updating");
    click(&mut h, "Update PCB");
    assert_eq!(h.state().session.revision(), before + 1);
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().footprints().count(), 0);
    assert!(h.state().views.active.board.placement.is_none());
    assert!(h.state().session.cached_board_update().is_none());
    h.get_by_label("1 remaining difference.");
    h.get_by_label("R2: no footprint assigned.");
    assert!(h.query_by_label("R1 is proposed for removal from the PCB.").is_none());
    assert!(h.get_by_label("Update PCB").accesskit_node().is_disabled());
}

/// With automatic placement left on, accepting two of five additions first lists the other
/// three. Place footprints then takes only the two accepted parts.
#[test]
fn partial_update_lists_remaining_differences_before_placement() {
    let mut h = fixture(true);
    for index in 1_i64..5 {
        edit(&mut h, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":0,"y_nm":index * 10_000_000}));
        let project = h.state().session.project().unwrap();
        let component = project.components().last().unwrap().id();
        let package = project.footprint_catalog().into_iter().find(|p| p.id == "resistor-0402").unwrap();
        edit(
            &mut h,
            ASSIGN_FOOTPRINT,
            json!({"component":component,"library":package.library,"definition":package.id,"definition_revision":package.revision,"mapping":{"1":"1","2":"2"}}),
        );
    }
    let row = |index: usize| format!("Add footprint R{index}: basic-components / resistor-0402 · r4.");
    let revision = h.state().session.revision();
    open(&mut h);
    for index in 3..=5 {
        click(&mut h, &row(index));
    }
    click(&mut h, "Update PCB");
    assert_eq!(h.state().session.revision(), revision + 1);
    assert!(matches!(h.state().dialog, Dialog::BoardUpdate(_)));
    assert!(h.state().views.active.board.placement.is_none());
    h.get_by_label("PCB updated. Review this report, then choose Place footprints.");
    h.get_by_label("3 remaining differences.");
    let copied = copy_report(&mut h);
    assert_eq!(copied.lines().next(), Some("3 remaining differences."));
    for index in 1..=5 {
        assert_eq!(h.query_by_label(&row(index)).is_some(), index >= 3, "R{index}");
        assert_eq!(copied.contains(&row(index)), index >= 3, "R{index}");
    }
    h.get_by_label("2 footprints ready to place");

    let accepted: Vec<_> = h
        .state()
        .session
        .project()
        .unwrap()
        .footprint_assignments()
        .iter()
        .filter(|assignment| assignment["pending_update"] == false)
        .map(|assignment| assignment["component"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(accepted.len(), 2);
    click(&mut h, "Place footprints");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().views.active.board.placement.as_ref().unwrap().components, accepted);
    assert_eq!(h.state().session.revision(), revision + 1);
    let before_placement = h.state().session.snapshot().unwrap();
    click(&mut h, "PCB canvas");
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().footprints().count(), 2);
    edit(&mut h, "edit.undo", json!({}));
    super::assert_same_content(&before_placement, &h.state().session.snapshot().unwrap());
}

/// Zero remaining differences let placement start. An unavailable comparison does not, so its
/// explanation stays open.
#[test]
fn unavailable_residual_does_not_start_placement() {
    let mut h = fixture(true);
    open(&mut h);
    let app = h.state_mut();
    let plan = app.session.cached_board_update().unwrap().plan_token;
    let revision = app.session.revision();
    let residual = app.session.apply_board_update_with_report(&json!({"plan_token":plan,"expected_revision":revision})).unwrap();
    let Dialog::BoardUpdate(edit) = &mut app.dialog else { panic!("Update PCB is not open") };
    assert!(!edit.starts_placement());
    edit.record_residual(residual);
    assert!(edit.starts_placement());
    edit.record_residual(Err(pcbcraft_engine::CommandError::Unavailable("report budget".into())));
    assert!(!edit.starts_placement());
}

/// Native package selection keeps its parent review on cancellation and refreshes it after Apply.
#[test]
fn native_package_blocker_returns_to_board_update_review() {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    h.run();
    let documents: pcbcraft_engine::library::sources::Documents = [
        ("library.json", include_str!("../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor.json", include_str!("../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../examples/native-parts/parts/resistor.json")),
    ]
    .into_iter()
    .map(|(path, text)| (path.into(), text.into()))
    .collect();
    h.state_mut().session.execute("library.load_source", &json!({"source":"native","documents":documents})).unwrap();
    let reference = pcbcraft_engine::library::parts::Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let resolved = h.state().session.libraries().resolve_part(&reference).unwrap();
    let digest = pcbcraft_engine::library::sources::part_digest(resolved);
    edit(
        &mut h,
        pcbcraft_engine::part_instances::PLACE_PART,
        json!({"library":"parts-demo","definition":"resistor","definition_revision":1,
        "definition_digest":digest,"package":null,"x_nm":0,"y_nm":0}),
    );
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    open(&mut h);
    click(&mut h, "Assign footprint to R1");
    assert!(matches!(h.state().dialog, Dialog::NativePart(_)));
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::BoardUpdate(_)));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    click(&mut h, "Assign footprint to R1");
    h.get_by_role_and_label(egui::Role::ComboBox, "Package").click();
    h.run();
    click(&mut h, "0603");
    click(&mut h, "Apply");
    assert!(matches!(h.state().dialog, Dialog::BoardUpdate(_)));
    assert!(!h.get_by_label("Update PCB").accesskit_node().is_disabled());
    click(&mut h, "Update PCB");
    click(&mut h, "PCB canvas");
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().footprints().count(), 1);
}

/// A mapping review identifies pads moved to or from NC in both old and proposed summaries.
#[test]
fn mapping_review_shows_current_and_previous_unconnected_pads() {
    let mut h = fixture(false);
    h.state_mut()
        .session
        .execute("library.load_source", &json!({"source":"multipad","documents":super::footprint_assignment::four_pad_source()}))
        .unwrap();
    let component = h.state().session.project().unwrap().components().next().unwrap().id();
    for (mapped, unconnected) in [("3", "4"), ("4", "3")] {
        edit(
            &mut h,
            ASSIGN_FOOTPRINT,
            json!({"component":component,"library":"parts-demo","definition":"resistor-0603","definition_revision":1,
            "mapping":{"1":["1",mapped],"2":"2"},"unconnected_pads":[unconnected]}),
        );
        if unconnected == "4" {
            place_first(&mut h, 0, 0);
            edit(&mut h, pcbcraft_engine::board::update::INITIALIZE_BASELINE, json!({}));
        }
    }
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    open(&mut h);
    h.get_by_label("R1 pin mapping: Pin 1 → pad 1, 4, Pin 2 → pad 2, unconnected pads 3.");
    h.get_by_label(
        "Previous footprint for R1: parts-demo / resistor-0603 · r1. Previous mapping: Pin 1 → pad 1, 3, Pin 2 → pad 2, unconnected pads 4.",
    );
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Patch encoded board.json metadata and reopen it so test-only lock or legacy baseline states
/// stay independent of engine-private fields.
fn edit_board_json(h: &mut Harness<'_, PcbApp>, mutate: impl FnOnce(&mut Value)) {
    let mut documents = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let path = documents.keys().find(|path| path.ends_with("board.json")).cloned().unwrap();
    let mut board: Value = serde_json::from_slice(&documents[&path]).unwrap();
    mutate(&mut board);
    documents.insert(path, serde_json::to_vec(&board).unwrap());
    h.state_mut().session.open_snapshot(decode_documents(&documents).unwrap());
    h.run();
}

/// Stop before Apply with one change unchecked while Update PCB stays enabled for the rest.
#[test]
fn selective_apply_unchecked_row_state() {
    let mut h = fixture(true);
    add_assigned_resistor(&mut h);
    open(&mut h);
    let row = "Add footprint R2: basic-components / resistor-0603 · r4.";
    click(&mut h, row);
    assert_eq!(h.get_by_label(row).accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    assert!(!h.get_by_label("Update PCB").accesskit_node().is_disabled());
}

/// Stop on the review-again notice with Update PCB disabled after package assignment follows unchecking.
#[test]
fn selective_apply_review_again_state() {
    let mut h = fixture(true);
    edit(&mut h, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":20_000_000,"y_nm":0}));
    open(&mut h);
    click(&mut h, "Add footprint R1: basic-components / resistor-0402 · r4.");
    click(&mut h, "Assign footprint to R2");
    click(&mut h, "basic-components / Resistor 0402 (1005 metric) · r4");
    click(&mut h, "Assign");
    h.get_by_label("Previous unchecked choices cannot carry over. Review again and reselect changes before applying.");
    assert!(h.get_by_label("Update PCB").accesskit_node().is_disabled());
    h.get_by_label("Review again");
}

/// Folding the first missing addition into Errors must consume its choice before
/// the next selectable row. Collapsing a group must preserve the deferred choice.
#[test]
fn missing_first_footprint_keeps_the_next_choice_and_group_state() {
    let mut h = fixture(false);
    add_assigned_resistor(&mut h);
    open(&mut h);
    let row = "Add footprint R2: basic-components / resistor-0603 · r4.";
    h.get_by_label("1 error · 1 change selected");
    click(&mut h, row);
    click(&mut h, "Changes (1)");
    assert!(h.query_by_label(row).is_none());
    assert!(h.get_by_label("Update PCB").accesskit_node().is_disabled());
    click(&mut h, "Changes (1)");
    assert_eq!(h.get_by_label(row).accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    click(&mut h, row);
    click(&mut h, "Place new footprints after updating");
    click(&mut h, "Update PCB");
    h.get_by_label("1 error left to resolve.");
    h.get_by_label("1 remaining difference.");
    h.get_by_label("R1: no footprint assigned.");
    assert!(h.query_by_label(row).is_none());
    let assignments = h.state().session.project().unwrap().footprint_assignments();
    assert_eq!(assignments.iter().filter(|a| a["pending_update"] == false).count(), 1);
}

/// A missing addition has only its error and assignment action.
#[test]
fn selective_apply_blocked_missing_footprint_state() {
    let mut h = fixture(true);
    edit(&mut h, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":20_000_000,"y_nm":0}));
    open(&mut h);
    h.get_by_label("R2: no footprint assigned.");
    assert!(h.query_by_label("Add footprint R2: Unassigned.").is_none());
    assert!(h.query_by_label("Blocked change for R2: no footprint assigned.").is_none());
    h.get_by_label("1 error · 1 change selected");
    assert!(!h.get_by_label("Update PCB").accesskit_node().is_disabled());
}

/// Stop on a locked footprint's package replacement offered as an ordinary checked row;
/// the lock is enforced at Apply only for removals.
#[test]
fn selective_apply_locked_footprint_replacement_state() {
    let mut h = fixture(true);
    place_first(&mut h, 0, 0);
    edit(&mut h, pcbcraft_engine::board::update::INITIALIZE_BASELINE, json!({}));
    edit_board_json(&mut h, |board| {
        board["format"] = json!("pcbcraft-board/34");
        board["footprints"][0]["locked"] = json!(true);
    });
    assign(&mut h, "resistor-0603", json!({"1":"1","2":"2"}));
    add_assigned_resistor(&mut h);
    open(&mut h);
    assert!(h.query_by_label("R1: footprint is locked; its change will be skipped.").is_none());
    assert!(!h.get_by_label("Replace footprint for R1: basic-components / resistor-0603 · r4.").accesskit_node().is_disabled());
    assert!(h.query_by_label("Skipped: see reported blockers").is_none());
    assert!(!h.get_by_label("Update PCB").accesskit_node().is_disabled());
}

/// Stop on the post-Apply report showing the read-only remaining differences for an excluded row.
#[test]
fn selective_apply_remaining_differences_state() {
    let mut h = fixture(true);
    add_assigned_resistor(&mut h);
    open(&mut h);
    click(&mut h, "Add footprint R2: basic-components / resistor-0603 · r4.");
    click(&mut h, "Place new footprints after updating");
    click(&mut h, "Update PCB");
    h.get_by_label("PCB updated.");
    h.get_by_label("1 remaining difference.");
    h.get_by_label("Add footprint R2: basic-components / resistor-0603 · r4.");
    assert!(h.query_by_label("Add footprint R1: basic-components / resistor-0402 · r4.").is_none());
    assert!(h.query_by_label("Skipped").is_none());
    h.get_by_label("1 footprint ready to place");
}

/// A rename alone is checked by default, and deferring it disables Apply.
#[test]
fn selective_apply_legacy_rename_checkbox() {
    let mut h = super::board_tracks::routable();
    edit_board_json(&mut h, |board| {
        board["baseline"]["format"] = json!("pcbcraft-board-baseline/3");
        board["baseline"]["nets"][0].as_object_mut().unwrap().remove("display_name");
    });
    let app = h.state_mut();
    app.begin_board_update(app.views.active.id()).unwrap();
    h.run();
    let row = "Rename net R1.1 → Net-0001 — R1.1, R2.1.";
    let revision = h.state().session.revision();
    assert_eq!(h.get_by_label(row).accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    assert!(!h.get_by_label("Update PCB").accesskit_node().is_disabled());
    click(&mut h, row);
    assert!(h.get_by_label("Update PCB").accesskit_node().is_disabled());
    assert_eq!(h.state().session.revision(), revision);
    click(&mut h, row);
    click(&mut h, "Update PCB");
    assert_eq!(h.state().session.revision(), revision + 1);
}

/// The checked rename remains applicable beside an unrelated missing package.
#[test]
fn legacy_rename_with_independent_blocker() {
    let mut h = super::board_tracks::routable();
    edit_board_json(&mut h, |board| {
        board["baseline"]["format"] = json!("pcbcraft-board-baseline/3");
        board["baseline"]["nets"][0].as_object_mut().unwrap().remove("display_name");
    });
    edit(&mut h, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":30_000_000,"y_nm":0}));
    let app = h.state_mut();
    app.begin_board_update(app.views.active.id()).unwrap();
    h.run();
    h.get_by_label("Errors (1)");
    let row = "Rename net R1.1 → Net-0001 — R1.1, R2.1.";
    assert_eq!(h.get_by_label(row).accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    let revision = h.state().session.revision();
    click(&mut h, "Update PCB");
    assert_eq!(h.state().session.revision(), revision + 1);
    h.get_by_label("1 remaining difference.");
    h.get_by_label("R3: no footprint assigned.");
    click(&mut h, "Review again");
    h.get_by_label("Errors (1)");
    assert!(h.query_by_label(row).is_none());
    assert!(h.get_by_label("Update PCB").accesskit_node().is_disabled());
}

/// Stop on the dialog error when a legacy baseline with a blocker refuses adding a net.
#[test]
fn selective_apply_legacy_baseline_refusal_state() {
    let mut h = fixture(true);
    place_first(&mut h, 0, 0);
    edit(&mut h, pcbcraft_engine::board::update::INITIALIZE_BASELINE, json!({}));
    add_assigned_resistor(&mut h);
    let (first, second) = {
        let project = h.state().session.project().unwrap();
        (project.symbols()[0].id(), project.symbols()[1].id())
    };
    edit(&mut h, pcbcraft_engine::CONNECT_PINS, json!({"from":{"symbol":first,"terminal":"1"},"to":{"symbol":second,"terminal":"1"}}));
    open(&mut h);
    click(&mut h, "Place new footprints after updating");
    click(&mut h, "Update PCB");
    click(&mut h, "Close");
    edit_board_json(&mut h, |board| {
        board["baseline"]["format"] = json!(pcbcraft_engine::board::update::FORMAT);
        board["baseline"]["nets"][0].as_object_mut().unwrap().remove("display_name");
    });
    // An added part without a package joins the legacy net, so that net stays blocked and unnamed.
    edit(&mut h, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":-40_000_000,"y_nm":-40_000_000}));
    let blocked = h.state().session.project().unwrap().symbols().last().unwrap().id();
    edit(&mut h, pcbcraft_engine::CONNECT_PINS, json!({"from":{"symbol":blocked,"terminal":"1"},"to":{"symbol":first,"terminal":"1"}}));
    let package = h.state().session.project().unwrap().footprint_catalog().into_iter().find(|p| p.id == "resistor-0402").unwrap();
    for x_nm in [30_000_000, 40_000_000] {
        edit(&mut h, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":x_nm,"y_nm":0}));
        let component = h.state().session.project().unwrap().components().last().unwrap().id();
        edit(
            &mut h,
            ASSIGN_FOOTPRINT,
            json!({"component":component,"library":package.library,"definition":package.id,"definition_revision":package.revision,"mapping":{"1":"1","2":"2"}}),
        );
    }
    let (third, fourth) = {
        let project = h.state().session.project().unwrap();
        let symbols = project.symbols();
        (symbols[symbols.len() - 2].id(), symbols[symbols.len() - 1].id())
    };
    edit(&mut h, pcbcraft_engine::CONNECT_PINS, json!({"from":{"symbol":third,"terminal":"1"},"to":{"symbol":fourth,"terminal":"1"}}));
    open(&mut h);
    click(&mut h, "Update PCB");
    h.get_by_label("Choose all legacy net renames and replacements with new nets, or defer those rows together. Resolve blocked changes before upgrading net names.");
    assert!(matches!(h.state().dialog, Dialog::BoardUpdate(_)));
}

/// Long selectable report rows wrap inside the modal width instead of truncating to one line.
#[test]
fn selective_apply_long_checkbox_row_wraps_and_toggles() {
    let mut h = fixture(true);
    let package = h.state().session.project().unwrap().footprint_catalog().into_iter().find(|p| p.id == "resistor-0402").unwrap();
    for index in 1_i64..25 {
        edit(&mut h, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":0,"y_nm":index * 10_000_000}));
        let component = h.state().session.project().unwrap().components().last().unwrap().id();
        edit(
            &mut h,
            ASSIGN_FOOTPRINT,
            json!({"component":component,"library":package.library,"definition":package.id,"definition_revision":package.revision,"mapping":{"1":"1","2":"2"}}),
        );
    }
    open(&mut h);
    click(&mut h, "Place new footprints after updating");
    click(&mut h, "Update PCB");
    click(&mut h, "Close");

    let symbols: Vec<String> = h.state().session.project().unwrap().symbols().iter().map(|s| s.id()).collect();
    for pair in symbols.windows(2) {
        edit(&mut h, pcbcraft_engine::CONNECT_PINS, json!({"from":{"symbol":pair[0],"terminal":"1"},"to":{"symbol":pair[1],"terminal":"1"}}));
    }
    add_assigned_resistor(&mut h);
    open(&mut h);

    let short_label = "Add footprint R26: basic-components / resistor-0603 · r4.";
    let long_label = {
        let preview = h.state().session.cached_board_update().unwrap();
        let net = &preview.changes.added_nets[0];
        let name = net.display_name.as_deref().unwrap_or("Unresolved net");
        let terminals = net
            .terminals
            .iter()
            .map(|terminal| format!("{}.{}", preview.differences().component(terminal.component).unwrap().reference, terminal.terminal))
            .collect::<Vec<_>>()
            .join(", ");
        format!("Update connections — {name}: {terminals}.")
    };
    assert!(long_label.len() > 140, "expected a multi-line connection label, got {long_label}");
    let short_rect = h.get_by_label(short_label).rect();
    let long_rect = h.get_by_label(&long_label).rect();
    assert!(
        long_rect.height() > short_rect.height(),
        "expected wrapped checkbox height > single-line height: long={long_rect:?}, short={short_rect:?}"
    );
    assert!(long_rect.width() <= 800.0, "expected wrapped checkbox within modal width: {long_rect:?}");

    click(&mut h, &long_label);
    assert_eq!(h.get_by_label(&long_label).accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    click(&mut h, "Place new footprints after updating");
    click(&mut h, "Update PCB");
    click(&mut h, "Close");
    open(&mut h);
    h.get_by_label(&long_label);
    assert!(h.query_by_label(short_label).is_none());
}

/// A collapsed limit draft explains why Apply is disabled. Use the same named controls as live MCP.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn removal_limit_draft_stays_visible_until_saved() {
    use super::assembly_export::live_click;

    let mut h = fixture(true);
    edit(&mut h, pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, json!({}));
    let symbol = h.state().session.project().unwrap().symbols()[0].id();
    edit(&mut h, pcbcraft_engine::DELETE_SYMBOL, json!({"symbol":symbol}));
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    open(&mut h);
    assert!(!h.get_by_label("Update PCB").accesskit_node().is_disabled());
    let toggle = "board_update:removal_limit";
    live_click(&mut h, toggle);
    live_click(&mut h, "board_update:limit_value");
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    h.event(egui::Event::Text("20".into()));
    h.run();
    live_click(&mut h, toggle);
    let warning = "Unsaved limit. Open Removal limit to save a new value or re-enter 10.";
    h.get_by_label(warning);
    assert!(h.query_by_label("Save removal limit").is_none());
    assert!(h.get_by_label("Update PCB").accesskit_node().is_disabled());
    assert_eq!(h.state().session.cached_board_update().unwrap().removal_safety.limit, 10);
    live_click(&mut h, toggle);
    live_click(&mut h, "board_update:save_limit");
    assert_eq!(h.state().session.cached_board_update().unwrap().removal_safety.limit, 20);
    assert!(h.query_by_label(warning).is_none());
    assert!(!h.get_by_label("Update PCB").accesskit_node().is_disabled());
}

/// Require explicit confirmation in a short host and clear it after changing checked rows.
#[test]
fn over_limit_removals_require_fresh_dialog_confirmation() {
    let mut h = fixture(true);
    let session = &mut h.state_mut().session;
    let package = session.project().unwrap().footprint_catalog().into_iter().find(|pkg| pkg.id == "resistor-0402").unwrap();
    for index in 1..12 {
        session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":index * 10_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let component = session.project().unwrap().components().last().unwrap().id();
        session
            .apply(
                ASSIGN_FOOTPRINT,
                &json!({"component":component,"library":package.library,"definition":package.id,
            "definition_revision":package.revision,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()}),
            )
            .unwrap();
    }
    session.apply(pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":session.revision()})).unwrap();
    let symbols: Vec<_> = session.project().unwrap().symbols().iter().take(11).map(|symbol| symbol.id()).collect();
    for symbol in symbols {
        session.apply(pcbcraft_engine::DELETE_SYMBOL, &json!({"symbol":symbol,"expected_revision":session.revision()})).unwrap();
    }
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    h.set_size(egui::vec2(620.0, 650.0));
    h.run();
    open(&mut h);
    let expected = h
        .state()
        .session
        .cached_board_update()
        .unwrap()
        .removal_safety
        .parts
        .iter()
        .map(|part| format!("{} ({})", part.reference, part.part_id))
        .collect::<Vec<_>>();
    assert_eq!(expected.len(), 11);
    h.get_by_label(&expected[0]);
    let confirm = "Confirm part removals";
    let first = "Remove footprint R1: basic-components / resistor-0402 · r4.";
    let primary = "Update PCB";
    h.get_by_label("This update would remove 11 of 12 accepted parts (limit 10). Uncheck removals or confirm to continue.");
    assert!(h.get_by_label(primary).accesskit_node().is_disabled());
    h.key_press(Key::Enter);
    h.run();
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    click(&mut h, confirm);
    h.run();
    assert!(!h.get_by_label(primary).accesskit_node().is_disabled());
    click(&mut h, first);
    h.run();
    assert!(h.query_by_label(confirm).is_none());
    assert!(!h.get_by_label(primary).accesskit_node().is_disabled());
    click(&mut h, first);
    h.run();
    assert!(h.get_by_label(primary).accesskit_node().is_disabled());
    assert_eq!(h.state().session.revision(), revision);

    click(&mut h, confirm);
    assert!(!h.get_by_label(primary).accesskit_node().is_disabled());
    h.get_by_label(confirm).focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
    assert!(h.get_by_label(primary).accesskit_node().is_disabled());
    h.key_press(Key::Space);
    h.run();
    assert!(!h.get_by_label(primary).accesskit_node().is_disabled());
    click(&mut h, "Place new footprints after updating");
    click(&mut h, primary);
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(h.state().session.project().unwrap().footprint_assignments().len(), 1);
}

/// Toggle recovery in a short real dialog, reveal the prior PCB footprint beside the live symbol,
/// review its selectable row and Apply once.
#[test]
fn relink_by_designator_is_an_opt_in_review_in_the_dialog() {
    let mut h = fixture(true);
    place_first(&mut h, 3_000_000, 4_000_000);
    edit(&mut h, pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, json!({}));
    let board = h.state().session.project().unwrap().board_target().unwrap();
    let footprint = h.state().session.project().unwrap().board_view(board).unwrap().footprint_ids().next().unwrap();
    let old = h.state().session.project().unwrap().symbols()[0].id();
    edit(&mut h, pcbcraft_engine::DELETE_SYMBOL, json!({"symbol":old}));
    edit(&mut h, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let symbol = h.state().session.project().unwrap().symbols()[0].id();
    edit(&mut h, pcbcraft_engine::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R1","value":"1k"}));
    let (schematic, pcb) = {
        let app = h.state_mut();
        let schematic = app.views.active.id();
        let pcb = app.views.open_beside(schematic).unwrap();
        app.views.switch_workspace(pcb, Workspace::Board, &app.session);
        (schematic, pcb)
    };
    h.set_size(egui::vec2(1150.0, 570.0));
    h.run();
    let before = h.state().session.revision();
    let snapshot = h.state().session.snapshot().unwrap();
    open(&mut h);
    let ordinary = h.state().session.cached_board_update().unwrap().plan_token;
    click(&mut h, "Relink by designator");
    let relink_plan = h.state().session.cached_board_update().unwrap().plan_token;
    assert_ne!(relink_plan, ordinary);
    assert_eq!(h.state().session.revision(), before);
    let row = "Relink footprint for R1: basic-components / resistor-0402 · r4.";
    click(&mut h, "Reveal affected parts");
    h.get_by_label_contains("PCB  X 3.00  Y 4.00 mm");
    assert!(h.query_by_label_contains("Not placed on PCB").is_none());
    {
        let app = h.state();
        assert_eq!(app.views.board_highlight_for(pcb, &app.session), [footprint.clone()].into());
        assert_eq!(app.views.highlight_for(schematic, &app.session).single_symbol(), Some(symbol.as_str()));
        assert!(app.views.view(pcb).unwrap().board.selection.is_empty());
        assert!(app.views.view(schematic).unwrap().schematic.selection.is_empty());
        assert_eq!(app.session.cached_board_update().unwrap().plan_token, relink_plan);
        assert_eq!(app.session.revision(), before);
        assert!(Arc::ptr_eq(&snapshot, &app.session.snapshot().unwrap()));
    }
    click(&mut h, row);
    assert!(h.get_by_label("Update PCB").accesskit_node().is_disabled());
    click(&mut h, row);
    click(&mut h, "Place new footprints after updating");
    click(&mut h, "Update PCB");
    assert_eq!(h.state().session.revision(), before + 1);
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().footprints().count(), 1);
    h.get_by_label("0 remaining differences.");
    assert!(h.query_by_label(row).is_none());
}

/// Relink Reveal covers placed, unplaced, detail and net rows before Apply, and deferred vs
/// accepted relinks in the post-Apply residual report.
#[test]
fn relink_reveal_resolves_placed_unplaced_detail_and_net_rows() {
    let mut h = fixture(true);
    add_assigned_resistor(&mut h);
    place_first(&mut h, 3_000_000, 4_000_000);
    let old: Vec<_> = h.state().session.project().unwrap().symbols().iter().map(|s| s.id()).collect();
    edit(&mut h, pcbcraft_engine::CONNECT_PINS, json!({"from":{"symbol":old[0],"terminal":"1"},"to":{"symbol":old[1],"terminal":"1"}}));
    edit(&mut h, pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, json!({}));
    let board = h.state().session.project().unwrap().board_target().unwrap();
    let footprint = h.state().session.project().unwrap().board_view(board).unwrap().footprint_ids().next().unwrap();
    for id in old {
        edit(&mut h, pcbcraft_engine::DELETE_SYMBOL, json!({"symbol":id,"keep_wires":false}));
    }
    edit(&mut h, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let r1 = h.state().session.project().unwrap().symbols().last().unwrap().id();
    edit(&mut h, pcbcraft_engine::SET_SYMBOL_FIELDS, json!({"symbol":r1,"reference":"R1","value":"1k"}));
    edit(&mut h, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":20_000_000,"y_nm":0}));
    let r2 = h.state().session.project().unwrap().symbols().last().unwrap().id();
    edit(&mut h, pcbcraft_engine::SET_SYMBOL_FIELDS, json!({"symbol":r2,"reference":"R2","value":"1k"}));
    edit(&mut h, pcbcraft_engine::CONNECT_PINS, json!({"from":{"symbol":r1,"terminal":"1"},"to":{"symbol":r2,"terminal":"1"}}));
    let (schematic, pcb) = {
        let app = h.state_mut();
        let schematic = app.views.active.id();
        let pcb = app.views.open_beside(schematic).unwrap();
        app.views.switch_workspace(pcb, Workspace::Board, &app.session);
        (schematic, pcb)
    };
    h.run();
    let before = h.state().session.revision();
    let snapshot = h.state().session.snapshot().unwrap();
    open(&mut h);
    click(&mut h, "Relink by designator");
    let relink_plan = h.state().session.cached_board_update().unwrap().plan_token;
    let r1_row = "Relink footprint for R1: basic-components / resistor-0402 · r4.";
    let r2_row = "Relink footprint for R2: basic-components / resistor-0603 · r4.";
    let r1_detail = "Previous footprint for R1: basic-components / resistor-0402 · r4. Previous mapping: Pin 1 → pad 1, Pin 2 → pad 2.";
    let net_row = {
        let preview = h.state().session.cached_board_update().unwrap();
        let net = &preview.changes.added_nets[0];
        let name = net.display_name.as_deref().unwrap_or("Unresolved net");
        let terminals = net
            .terminals
            .iter()
            .map(|terminal| format!("{}.{}", preview.differences().component(terminal.component).unwrap().reference, terminal.terminal))
            .collect::<Vec<_>>()
            .join(", ");
        format!("Update connections — {name}: {terminals}.")
    };
    let reveal_for = |h: &mut Harness<'_, PcbApp>, label: &str| {
        let row_y = h.get_by_label(label).rect().center().y;
        h.query_all_by_label("Reveal affected parts")
            .find(|node| (node.rect().center().y - row_y).abs() < 4.0)
            .expect("reveal button beside row")
            .click();
        h.run();
    };

    // Unplaced relink keeps Not placed on PCB with no PCB footprint highlight.
    reveal_for(&mut h, r2_row);
    h.get_by_label_contains("Not placed on PCB");
    assert!(h.query_by_label_contains("PCB  X 3.00  Y 4.00 mm").is_none());
    {
        let app = h.state();
        assert!(app.views.board_highlight_for(pcb, &app.session).is_empty());
        assert_eq!(app.views.highlight_for(schematic, &app.session).single_symbol(), Some(r2.as_str()));
        assert_eq!(app.session.cached_board_update().unwrap().plan_token, relink_plan);
    }

    // Detail row on the placed relink resolves its prior physical placement.
    click(&mut h, r1_detail);
    h.get_by_label_contains("PCB  X 3.00  Y 4.00 mm");
    assert!(h.query_by_label_contains("Not placed on PCB").is_none());
    {
        let app = h.state();
        assert_eq!(app.views.board_highlight_for(pcb, &app.session), [footprint.clone()].into());
        assert_eq!(app.views.highlight_for(schematic, &app.session).single_symbol(), Some(r1.as_str()));
    }

    // Net row referencing both placed and unplaced relinks reveals both sides accurately.
    reveal_for(&mut h, &net_row);
    h.get_by_label_contains("PCB  X 3.00  Y 4.00 mm");
    h.get_by_label_contains("Not placed on PCB");
    {
        let app = h.state();
        assert_eq!(app.views.board_highlight_for(pcb, &app.session), [footprint.clone()].into());
        assert_eq!(app.views.highlight_for(schematic, &app.session).symbols, [r1.clone(), r2.clone()].into());
        assert_eq!(app.session.cached_board_update().unwrap().plan_token, relink_plan);
        assert_eq!(app.session.revision(), before);
        assert!(Arc::ptr_eq(&snapshot, &app.session.snapshot().unwrap()));
    }

    // Defer R1 and the regenerated net rename while applying R2: the residual still keeps R1's
    // deferred relink mapping so Reveal highlights the prior PCB footprint.
    click(&mut h, r1_row);
    click(&mut h, &net_row);
    click(&mut h, "Place new footprints after updating");
    click(&mut h, "Update PCB");
    assert_eq!(h.state().session.revision(), before + 1);
    assert!(h.query_by_label(r2_row).is_none());
    click(&mut h, r1_row);
    h.get_by_label_contains("PCB  X 3.00  Y 4.00 mm");
    assert_eq!(h.state().views.board_highlight_for(pcb, &h.state().session), [footprint.clone()].into());
    assert_eq!(h.state().views.highlight_for(schematic, &h.state().session).single_symbol(), Some(r1.as_str()));

    // Now apply R1 while deferring only the net rename: R1 disappears from the residual and
    // revealing the remaining net row resolves R1 under its new physical owner ID.
    click(&mut h, "Review again");
    click(&mut h, &net_row);
    click(&mut h, "Update PCB");
    assert_eq!(h.state().session.revision(), before + 2);
    assert!(h.query_by_label(r1_row).is_none());
    click(&mut h, &net_row);
    h.get_by_label_contains("PCB  X 3.00  Y 4.00 mm");
    h.get_by_label_contains("Not placed on PCB");
    assert_eq!(h.state().views.board_highlight_for(pcb, &h.state().session), [footprint].into());
    assert_eq!(h.state().views.highlight_for(schematic, &h.state().session).symbols, [r1, r2].into());
}

/// After a partial Apply, a skipped relink still reveals the footprint held by its prior part ID,
/// while an accepted one leaves the report and its footprint belongs to the new ID.
#[test]
fn relink_reveal_after_partial_apply_locates_skipped_footprints() {
    for blocked in [false, true] {
        let mut h = fixture(true);
        add_assigned_resistor(&mut h);
        place_first(&mut h, 3_000_000, 4_000_000);
        let second = h.state().session.project().unwrap().components().last().unwrap().id();
        edit(&mut h, PLACE_ASSIGNED_FOOTPRINT, json!({"component":second,"x_nm":20_000_000,"y_nm":4_000_000}));
        edit(&mut h, pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, json!({}));
        let board = h.state().session.project().unwrap().board_target().unwrap();
        let footprint_at = |h: &Harness<'_, PcbApp>, x_nm: i64| {
            let view = h.state().session.project().unwrap().board_view(board).unwrap();
            view.footprint_ids().find(|id| view.footprint_anchor(id).is_some_and(|at| at.x_nm == x_nm)).unwrap()
        };
        let [first_footprint, second_footprint] = [3_000_000, 20_000_000].map(|x| footprint_at(&h, x));
        let old: Vec<_> = h.state().session.project().unwrap().symbols().iter().map(|s| s.id()).collect();
        for id in old {
            edit(&mut h, pcbcraft_engine::DELETE_SYMBOL, json!({"symbol":id}));
        }
        let place = |h: &mut Harness<'_, PcbApp>, reference: &str, x_nm: i64, y_nm: i64| {
            edit(h, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":x_nm,"y_nm":y_nm}));
            let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
            edit(h, pcbcraft_engine::SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":reference,"value":"1k"}));
            symbol
        };
        let r1 = place(&mut h, "R1", 0, 0);
        place(&mut h, "R2", 0, 40_000_000);
        // A connection to a part without a footprint blocks R1's relink with it.
        let r3 = blocked.then(|| {
            let r3 = place(&mut h, "R3", 20_000_000, 0);
            edit(&mut h, pcbcraft_engine::CONNECT_PINS, json!({"from":{"symbol":r1,"terminal":"1"},"to":{"symbol":r3,"terminal":"1"}}));
            r3
        });
        let (schematic, pcb) = {
            let app = h.state_mut();
            let schematic = app.views.active.id();
            let pcb = app.views.open_beside(schematic).unwrap();
            app.views.switch_workspace(pcb, Workspace::Board, &app.session);
            (schematic, pcb)
        };
        h.run();
        open(&mut h);
        click(&mut h, "Relink by designator");
        let r1_row = "Relink footprint for R1: basic-components / resistor-0402 · r4.";
        let r2_row = "Relink footprint for R2: basic-components / resistor-0603 · r4.";
        let net_row = {
            let preview = h.state().session.cached_board_update().unwrap();
            let parts = preview.differences();
            let choice = |reference: &str| {
                let row = preview.changes.components.iter().position(|change| parts.component(change.component()).unwrap().reference == reference);
                preview.change_choices[row.unwrap()]
            };
            assert_eq!(choice("R1").blocked_by.is_some(), blocked);
            assert!(choice("R2").blocked_by.is_none());
            assert_ne!(choice("R1").id, choice("R2").id);
            blocked.then(|| {
                let net = preview.changes.added_nets.iter().find(|net| net.terminals.len() == 2).unwrap();
                format!("Update connections — {}: R1.1, R3.1.", net.display_name.as_deref().unwrap())
            })
        };
        if !blocked {
            click(&mut h, r1_row);
        }
        click(&mut h, "Place new footprints after updating");
        let before = h.state().session.revision();
        click(&mut h, "Update PCB");
        assert_eq!(h.state().session.revision(), before + 1);
        h.get_by_label("PCB updated.");
        assert_eq!([3_000_000, 20_000_000].map(|x| footprint_at(&h, x)), [first_footprint.clone(), second_footprint.clone()]);

        // The skipped action and detail rows pair the live symbol with its retained footprint.
        for label in [r1_row, "Previous footprint for R1: basic-components / resistor-0402 · r4. Previous mapping: Pin 1 → pad 1, Pin 2 → pad 2."]
        {
            click(&mut h, label);
            h.get_by_label_contains("PCB  X 3.00  Y 4.00 mm");
            assert!(h.query_by_label_contains("Not placed on PCB").is_none());
            let app = h.state();
            assert_eq!(app.views.board_highlight_for(pcb, &app.session), [first_footprint.clone()].into());
            assert_eq!(app.views.highlight_for(schematic, &app.session).single_symbol(), Some(r1.as_str()));
        }
        // A skipped connection resolves each end separately.
        if let (Some(net_row), Some(r3)) = (net_row, r3) {
            click(&mut h, &net_row);
            h.get_by_label_contains("PCB  X 3.00  Y 4.00 mm");
            h.get_by_label_contains("Not placed on PCB");
            let app = h.state();
            assert_eq!(app.views.board_highlight_for(pcb, &app.session), [first_footprint].into());
            assert_eq!(app.views.highlight_for(schematic, &app.session).symbols, [r1, r3].into());
        }
        assert!(h.query_by_label(r2_row).is_none());
        let project = h.state().session.project().unwrap();
        let live = project.components().find(|component| component.reference() == "R2").unwrap().id();
        let owner = project.board_view(board).unwrap().footprint_part(&second_footprint).unwrap();
        assert_eq!(format!("component-{owner}"), live);
    }
}
