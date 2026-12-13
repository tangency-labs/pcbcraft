use pcbcraft_engine::{MOVE_SYMBOL, PLACE_SYMBOL, persistence::encode_documents, schematic::Point};
use serde_json::{Value, json};

use super::*;

/// Build through commands so both projects can deliberately contain the same local symbol ID.
fn session() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name": "view test", "create_board":true})).unwrap();
    session.apply(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": 0, "y_nm": 0, "expected_revision": session.revision()})).unwrap();
    session
}

/// A second view reads the same authority but cannot reuse the first view's input address.
/// Edits and undo invalidate both views' drafts without changing their binding or selection.
#[test]
fn views_share_history_but_keep_local_interactions() {
    let mut session = session();
    let mut first = EditorView::new(ViewId(1));
    let mut second = EditorView::new(ViewId(2));
    first.sync(&session);
    second.sync(&session);
    let source = first.input(&session).unwrap();
    let widget = first.widget_id();
    assert!(!second.accepts(source, &session));
    assert_ne!(widget, second.widget_id());
    first.schematic.selection = pcbcraft_engine::selection::Selection::one_symbol("symbol-2".to_owned());
    first.schematic.tool = Some(Tool::Wire { revision: session.revision(), start: None });
    first.schematic.wire_draft.horizontal_first = false;
    assert!(second.schematic.selection.single_symbol().is_none());
    assert!(second.schematic.tool.is_none());
    assert!(second.schematic.wire_draft.horizontal_first);

    session.apply(MOVE_SYMBOL, &json!({"symbol": "symbol-2", "x_nm": 1_270_000, "y_nm": 0, "expected_revision": session.revision()})).unwrap();
    assert!(!first.accepts(source, &session));
    assert!(!first.sync(&session));
    assert!(!second.sync(&session));
    assert!(first.schematic.tool.is_none());
    assert!(first.schematic.wire_draft.horizontal_first);
    assert_eq!(first.schematic.selection.single_symbol(), Some("symbol-2"));
    assert_eq!(first.widget_id(), widget);
    let after_edit = second.input(&session).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    first.sync(&session);
    second.sync(&session);
    assert_eq!(session.project().unwrap().symbols()[0].position, Point { x_nm: 0, y_nm: 0 });
    assert!(!second.accepts(after_edit, &session));
    session.apply("edit.redo", &Value::Null).unwrap();
    assert!(!second.accepts(after_edit, &session), "Returning to the same snapshot must not revive old input");
}

/// Reopening the same file and replacing it with a project that reuses local IDs both reset view
/// state. Neither navigation state nor the runtime opening identity changes serialized bytes.
#[test]
fn replacement_and_reopening_reset_the_view_without_editing_the_project() {
    let mut session = session();
    let snapshot = session.snapshot().unwrap();
    let bytes = encode_documents(snapshot.clone()).unwrap();
    let target = snapshot.sheet_target();
    let mut view = EditorView::new(ViewId(7));
    view.sync(&session);
    let source = view.input(&session).unwrap();
    let widget = view.widget_id();
    view.schematic.selection = pcbcraft_engine::selection::Selection::one_symbol("symbol-2".to_owned());
    view.schematic.tool = Some(Tool::Wire { revision: session.revision(), start: None });
    session.open_snapshot(snapshot);
    assert!(view.input(&session).is_none(), "An unrefreshed binding must reject input");
    assert!(view.sync(&session));
    assert_eq!(view.id(), ViewId(7));
    assert!(view.schematic.selection.single_symbol().is_none());
    assert!(view.schematic.tool.is_none());
    assert!(!view.accepts(source, &session));
    assert_ne!(view.widget_id(), widget);
    assert_eq!(session.project().unwrap().sheet_target(), target);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
    let root = session.history_root_revision();
    session.apply("project.rename", &json!({"name": "renamed"})).unwrap();
    assert_eq!(session.project().unwrap().sheet_target(), target);
    assert_eq!(session.history_root_revision(), root);
    assert!(!view.sync(&session));

    let mut replacement = Session::default();
    replacement.apply("project.new", &json!({"name": "view test", "create_board":true})).unwrap();
    replacement.apply(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": 0, "y_nm": 0, "expected_revision": replacement.revision()})).unwrap();
    assert_eq!(replacement.project().unwrap().symbols()[0].id(), "symbol-2");
    assert_ne!(replacement.project().unwrap().sheet_target(), target);
    let before_open = view.input(&session).unwrap();
    session.open_snapshot(replacement.snapshot().unwrap());
    assert!(view.sync(&session));
    assert!(!view.accepts(before_open, &session));
    assert!(session.history_root_revision() > root);
}

/// Opening a file rebuilds the view through `bind_opened_project`. Both the active and parked
/// workspace spacings survive, so the first switch to the other workspace keeps its own grid.
#[test]
fn opening_a_project_keeps_both_workspace_spacings() {
    const MIL: i64 = pcbcraft_chrome::grid::NM_PER_MIL;
    let session = session();
    let mut view = EditorView::new(ViewId(7));
    view.camera.set_snap_nm(25 * MIL);
    view.parked_camera.set_snap_nm(10 * MIL);
    view.bind_opened_project(&session);
    assert_eq!((view.camera.snap_nm(), view.parked_camera.snap_nm()), (25 * MIL, 10 * MIL));
    view.switch(Workspace::Board, &session);
    assert_eq!(view.camera.snap_nm(), 10 * MIL);
    view.switch(Workspace::Schematic, &session);
    assert_eq!(view.camera.snap_nm(), 25 * MIL);
}

/// Project replacement cannot silently retarget an explicit board; the placeholder keeps its
/// address and navigation, rejects stale input, and permits an explicit workspace replacement.
#[test]
fn replacement_keeps_an_explicit_foreign_board_unavailable() {
    let replacement = session();
    let mut session = session();
    let mut view = EditorView::new(ViewId(7));
    view.sync(&session);
    view.switch(Workspace::Board, &session);
    let old_target = view.board.target.unwrap();
    view.camera.center_on(Point { x_nm: 15_000_000, y_nm: 4_000_000 });
    let camera = view.camera.saved_state();
    let old_input = view.input(&session).unwrap();
    let bytes = encode_documents(replacement.snapshot().unwrap()).unwrap();
    session.open_snapshot(replacement.snapshot().unwrap());
    assert!(view.sync(&session));
    assert!(view.unavailable());
    assert!(view.input(&session).is_none());
    assert!(!view.accepts(old_input, &session));
    assert_eq!(view.board.target, Some(old_target));
    assert_eq!(view.control_input(&session).unwrap().target, Some(DocumentTarget::Board(old_target)));
    let saved = view.saved_state(&session).unwrap();
    assert_eq!(saved.target, DocumentTarget::Board(old_target));
    assert_eq!(saved.camera, camera);
    assert!(!view.sync(&session));
    assert_eq!(view.saved_state(&session).unwrap(), saved);
    view.switch(Workspace::Board, &session);
    assert!(!view.unavailable());
    assert_eq!(view.target(), Some(DocumentTarget::Board(session.project().unwrap().board_target().unwrap())));
    assert!(!view.accepts(old_input, &session));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
}

/// Only an omitted board address may use the legacy default; an unknown ID in this project
/// remains an addressable placeholder rather than granting input to the default board.
#[test]
fn board_sync_defaults_only_an_omitted_target() {
    let session = session();
    let target = session.project().unwrap().board_target().unwrap();
    let mut view = EditorView::new(ViewId(7));
    view.workspace = Workspace::Board;
    assert!(view.sync(&session));
    assert_eq!(view.target(), Some(DocumentTarget::Board(target)));
    let unknown = BoardTarget { board: Default::default(), ..target };
    view.board.target = Some(unknown);
    assert!(view.sync(&session));
    assert!(view.unavailable());
    assert!(view.input(&session).is_none());
    assert_eq!(view.saved_state(&session).unwrap().target, DocumentTarget::Board(unknown));
    assert_eq!(view.board.target, Some(unknown));
}

/// Undoing creation removes the view's target and transient state; redo binds the restored sheet
/// with fresh input, while deleting or undoing a symbol clears only the missing selection.
#[test]
fn undo_prunes_selection_and_unbinds_an_absent_project() {
    let mut session = session();
    let mut view = EditorView::default();
    view.sync(&session);
    let target = session.project().unwrap().sheet_target();
    view.schematic.selection = pcbcraft_engine::selection::Selection::one_symbol("symbol-2".to_owned());
    session.apply("edit.undo", &Value::Null).unwrap();
    assert!(!view.sync(&session));
    assert!(view.schematic.selection.single_symbol().is_none());
    session.apply("edit.undo", &Value::Null).unwrap();
    assert!(view.sync(&session));
    assert!(view.input(&session).is_none());
    session.apply("edit.redo", &Value::Null).unwrap();
    assert!(view.sync(&session));
    assert_eq!(session.project().unwrap().sheet_target(), target);
    assert!(view.input(&session).is_some());
}

/// The per-net ratsnest filter: hide and show toggle one net, show-only inverts the list,
/// unknown airwires hide only in show-only mode, the list is bounded, and a view without a
/// filter saves exactly the record it did before the filter existed.
#[test]
fn ratsnest_net_filter_hides_shows_only_and_stays_out_of_default_records() {
    let (a, b) = (uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(2));
    let mut filter = RatsnestNets::default();
    assert!(!filter.hides(Some(a)) && !filter.hides(None));
    filter.apply(RatsnestChange::Hide(a)).unwrap();
    assert!(filter.hides(Some(a)) && !filter.hides(Some(b)) && !filter.hides(None));
    assert_eq!(filter.hidden_count([a, b]), 1);
    filter.apply(RatsnestChange::Hide(a)).unwrap();
    filter.apply(RatsnestChange::Show(a)).unwrap();
    assert!(filter.is_default());
    filter.apply(RatsnestChange::Only(b)).unwrap();
    assert!(filter.only() && filter.hides(Some(a)) && !filter.hides(Some(b)) && filter.hides(None));
    filter.apply(RatsnestChange::Show(a)).unwrap();
    assert_eq!(filter.hidden_count([a, b]), 0);
    filter.apply(RatsnestChange::Hide(b)).unwrap();
    filter.apply(RatsnestChange::Hide(a)).unwrap();
    assert_eq!(filter.hidden_count([a, b]), 2, "every net can be hidden");
    filter.apply(RatsnestChange::All).unwrap();
    assert!(filter.is_default());

    for index in 0..MAX_RATSNEST_NETS as u128 {
        filter.apply(RatsnestChange::Hide(uuid::Uuid::from_u128(index + 10))).unwrap();
    }
    let full = filter.clone();
    assert!(filter.apply(RatsnestChange::Hide(a)).is_err());
    assert_eq!(filter, full);
    filter.apply(RatsnestChange::Hide(uuid::Uuid::from_u128(10))).unwrap();

    let session = session();
    let mut view = EditorView::new(ViewId(3));
    view.sync(&session);
    let saved = serde_json::to_value(view.saved_state(&session).unwrap()).unwrap();
    assert!(saved.get("ratsnest_nets").is_none(), "{saved}");
    view.board.ratsnest_nets.apply(RatsnestChange::Hide(a)).unwrap();
    let saved = view.saved_state(&session).unwrap();
    assert!(saved.valid());
    let text = serde_json::to_value(&saved).unwrap();
    assert_eq!(text["ratsnest_nets"], json!({"nets":[a]}));
    let restored: ViewState = serde_json::from_value(text).unwrap();
    assert_eq!(restored.ratsnest_nets, saved.ratsnest_nets);
}

/// Per-net-class ratsnest visibility and airwire colours: default omits `ratsnest_classes`,
/// visibility changes preserve colours, multi-class colour resolution breaks ties by
/// `(name, id)`, caps are enforced, and `ViewState` round-trips cleanly.
#[test]
fn ratsnest_class_settings_hide_color_and_round_trip_in_view_state() {
    let (a, b) = (uuid::Uuid::from_u128(101), uuid::Uuid::from_u128(102));
    let mut settings = RatsnestClasses::default();
    assert!(settings.is_default());
    assert!(!settings.has_hidden_filter());
    assert!(!settings.hides(&[a, b]));
    assert!(!settings.hides(&[]));

    settings.set_color(a, Some([0xFF, 0x00, 0x00])).unwrap();
    assert!(!settings.is_default());
    assert!(!settings.has_hidden_filter(), "colors alone do not hide any airwires");
    assert_eq!(settings.class_color(a), Some(egui::Color32::from_rgb(0xFF, 0x00, 0x00)));
    assert_eq!(settings.colors_hex().get(&a.to_string()).map(String::as_str), Some("#FF0000"));

    // Deterministic multi-class tie-break by (name, id).
    let mut class_session = session();
    let rev = class_session.revision();
    class_session.apply(pcbcraft_engine::net_classes::CREATE, &json!({"name": "Power", "rules": {}, "expected_revision": rev})).unwrap();
    let rev = class_session.revision();
    class_session.apply(pcbcraft_engine::net_classes::CREATE, &json!({"name": "Analog", "rules": {}, "expected_revision": rev})).unwrap();
    let catalog = class_session.project().unwrap().net_classes();
    let power_id = catalog.definitions.iter().find(|d| d.name == "Power").unwrap().id;
    let analog_id = catalog.definitions.iter().find(|d| d.name == "Analog").unwrap().id;
    let mut multi = RatsnestClasses::default();
    multi.set_color(power_id, Some([0xFF, 0x00, 0x00])).unwrap();
    multi.set_color(analog_id, Some([0x00, 0x00, 0xFF])).unwrap();
    assert_eq!(multi.color(&[power_id, analog_id], catalog), Some(egui::Color32::from_rgb(0x00, 0x00, 0xFF)), "Analog sorts before Power");
    assert_eq!(multi.color(&[analog_id, power_id], catalog), Some(egui::Color32::from_rgb(0x00, 0x00, 0xFF)));

    // Hide/show/only/all preserve configured colors.
    settings.apply(RatsnestClassChange::Hide(b)).unwrap();
    assert!(settings.has_hidden_filter());
    assert!(settings.hides(&[a, b]) && settings.hides(&[b]) && !settings.hides(&[a]) && !settings.hides(&[]));
    settings.apply(RatsnestClassChange::Only(a)).unwrap();
    assert!(settings.only() && !settings.hides(&[a, b]) && !settings.hides(&[a]) && settings.hides(&[b]) && settings.hides(&[]));
    settings.apply(RatsnestClassChange::All).unwrap();
    assert!(!settings.has_hidden_filter());
    assert_eq!(settings.class_color(a), Some(egui::Color32::from_rgb(0xFF, 0x00, 0x00)), "All keeps colors");

    // Cap enforcement on visibility and color entries.
    let mut capped = RatsnestClasses::default();
    for i in 0..MAX_RATSNEST_CLASSES as u128 {
        let id = uuid::Uuid::from_u128(1000 + i);
        capped.apply(RatsnestClassChange::Hide(id)).unwrap();
        capped.set_color(id, Some([1, 2, 3])).unwrap();
    }
    assert!(capped.apply(RatsnestClassChange::Hide(a)).is_err());
    assert!(capped.set_color(a, Some([4, 5, 6])).is_err());

    // ViewState omits default `ratsnest_classes` and round-trips non-default values.
    let session = session();
    let mut view = EditorView::new(ViewId(4));
    view.sync(&session);
    let default_json = serde_json::to_value(view.saved_state(&session).unwrap()).unwrap();
    assert!(default_json.get("ratsnest_classes").is_none(), "{default_json}");
    view.board.ratsnest_classes.set_color(a, Some([0xFF, 0x00, 0x00])).unwrap();
    view.board.ratsnest_classes.apply(RatsnestClassChange::Hide(b)).unwrap();
    let saved = view.saved_state(&session).unwrap();
    assert!(saved.valid());
    let text = serde_json::to_value(&saved).unwrap();
    let restored: ViewState = serde_json::from_value(text).unwrap();
    assert_eq!(restored.ratsnest_classes, saved.ratsnest_classes);

    // Restoring a view onto an open project prunes entries for classes no longer defined.
    let mut class_view = EditorView::new(ViewId(5));
    class_view.sync(&class_session);
    class_view.board.ratsnest_classes.set_color(power_id, Some([0x11, 0x22, 0x33])).unwrap();
    class_view.board.ratsnest_classes.set_color(a, Some([0xFF, 0x00, 0x00])).unwrap();
    class_view.board.ratsnest_classes.apply(RatsnestClassChange::Hide(b)).unwrap();
    class_view.board.ratsnest_classes.apply(RatsnestClassChange::Hide(power_id)).unwrap();
    let restored_view_state = class_view.saved_state(&class_session).unwrap();
    let restored_view = EditorView::from_state(ViewId(5), &restored_view_state, &class_session);
    assert!(restored_view.unavailable.is_none());
    assert!(restored_view.board.ratsnest_classes.has_color(power_id), "defined class colour survives restore");
    assert!(!restored_view.board.ratsnest_classes.has_color(a), "undefined class colour pruned on restore");
    assert!(restored_view.board.ratsnest_classes.hides_class(power_id), "defined class filter survives restore");
    assert!(!restored_view.board.ratsnest_classes.classes().contains(&b), "undefined class filter entry pruned on restore");
}
