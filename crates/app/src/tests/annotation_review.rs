//! The Annotate review previews through the shared commands, applies one undo step and never
//! applies a proposal for a design that changed after it was reviewed.
use super::*;
use pcbcraft_engine::{PLACE_SYMBOL, SET_SYMBOL_FIELDS, SessionScope, sheets::CREATE_SHEET};

/// Place a symbol on `sheet` through the shared command, then set its displayed reference.
fn part(h: &mut Harness<'_, PcbApp>, sheet: uuid::Uuid, definition: &str, x_mm: i64, reference: &str) {
    lockable_part(h, sheet, definition, x_mm, reference, false);
}

/// Place a symbol like [`part`] and set whether its designator is locked.
fn lockable_part(h: &mut Harness<'_, PcbApp>, sheet: uuid::Uuid, definition: &str, x_mm: i64, reference: &str, locked: bool) {
    let before: Vec<_> = h.state().session.project().unwrap().all_symbols().map(|unit| unit.id()).collect();
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(PLACE_SYMBOL, &json!({"sheet":sheet,"definition":definition,"x_nm":x_mm * 1_000_000,"y_nm":0,"expected_revision":revision}))
        .unwrap();
    let symbol = h.state().session.project().unwrap().all_symbols().map(|unit| unit.id()).find(|id| !before.contains(id)).unwrap();
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            SET_SYMBOL_FIELDS,
            &json!({"sheet":sheet,"symbol":symbol,"reference":reference,"designator_locked":locked,"value":"fixture","expected_revision":revision}),
        )
        .unwrap();
    h.run();
}

/// Sorted displayed designators, the authoritative state Apply and Undo change.
fn references(h: &Harness<'_, PcbApp>) -> Vec<String> {
    let mut references: Vec<_> = h.state().session.project().unwrap().components().map(|part| part.reference().to_owned()).collect();
    references.sort();
    references
}

/// The sheet the active view shows and the other sheet, with their names.
struct Sheets {
    shown: String,
    other: String,
}

/// R1, R? and C? on the shown sheet and D? on a second sheet, all made by the shared commands.
fn fixture() -> (Harness<'static, PcbApp>, Sheets) {
    let mut h = harness();
    h.set_size(egui::vec2(1400.0, 900.0));
    new_project(&mut h);
    let revision = h.state().session.revision();
    h.state_mut().run(CREATE_SHEET, &json!({"name":"Power","expected_revision":revision}));
    h.run();
    let Some(crate::editor_view::DocumentTarget::Sheet(shown)) = h.state().views.active.target() else { panic!("the view shows no sheet") };
    let project = h.state().session.project().unwrap();
    let name = |target| project.sheets().find(|sheet| sheet.target == target).unwrap().name.to_owned();
    let other = project.sheets().map(|sheet| sheet.target).find(|target| *target != shown).unwrap();
    let sheets = Sheets { shown: name(shown), other: name(other) };
    part(&mut h, shown.id(), "resistor", 0, "R1");
    part(&mut h, shown.id(), "resistor", 20, "R?");
    part(&mut h, shown.id(), "capacitor", 40, "C?");
    part(&mut h, other.id(), "led", 0, "D?");
    (h, sheets)
}

/// Open the review from the Analyze ribbon tool, as a person does.
fn open(h: &mut Harness<'_, PcbApp>) {
    h.remove_cursor();
    h.run();
    click_tab(h, "Analyze");
    click(h, "Annotate schematic references");
    h.get_by_label("Annotate Schematic");
}

/// The Order dropdown is wide enough to show each of its choices in full.
#[test]
fn the_order_choice_fits_its_dropdown() {
    let (mut h, _) = fixture();
    open(&mut h);
    let width = h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Order").rect().width();
    assert!(width >= 170.0, "{width}");
}

/// Opening previews the whole project without an edit; the scope switch re-previews one
/// sheet. Apply renames every proposal as one edit and one Undo restores all designators.
#[test]
fn annotate_reviews_project_or_current_sheet_and_applies_one_undo_step() {
    let (mut h, sheets) = fixture();
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    open(&mut h);
    assert_eq!(h.state().session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    h.get_by_label(&format!("R? → R2 · {}", sheets.shown));
    h.get_by_label(&format!("C? → C1 · {}", sheets.shown));
    h.get_by_label(&format!("D? → D1 · {}", sheets.other));

    click(&mut h, &format!("Current sheet: {}", sheets.shown));
    h.get_by_label(&format!("R? → R2 · {}", sheets.shown));
    h.get_by_label(&format!("C? → C1 · {}", sheets.shown));
    assert!(h.query_by_label(&format!("D? → D1 · {}", sheets.other)).is_none());
    assert_eq!(h.state().session.revision(), revision);

    click(&mut h, "Entire project");
    h.get_by_label(&format!("D? → D1 · {}", sheets.other));
    click(&mut h, "Annotate");
    assert_eq!(references(&h), ["C1", "D1", "R1", "R2"]);
    assert_eq!(h.state().session.revision(), revision + 1);
    h.get_by_label("Annotated 3 parts. Undo restores the previous designators.");
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());

    click(&mut h, "Close");
    assert!(h.query_by_label("Annotate Schematic").is_none());
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert_eq!(references(&h), ["C?", "D?", "R1", "R?"]);
    assert_same_content(&before, &h.state().session.snapshot().unwrap());
}

/// A design edited after the preview disables Apply with the reason until it is previewed
/// again; a preview replaced by another client is refused by the engine with a plain reason.
#[test]
fn annotate_refuses_a_stale_or_replaced_preview_and_changes_nothing() {
    let (mut h, sheets) = fixture();
    open(&mut h);
    // An edit reaches the session behind the open review (the desktop editor refuses its own).
    h.state_mut().session.apply("project.rename", &json!({"name":"Renamed"})).unwrap();
    h.run();
    let after_edit = h.state().session.snapshot().unwrap();
    h.get_by_label("The design changed after this preview. Preview again before annotating.");
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
    click(&mut h, "Annotate");
    assert!(Arc::ptr_eq(&after_edit, &h.state().session.snapshot().unwrap()));
    assert_eq!(references(&h), ["C?", "D?", "R1", "R?"]);

    click(&mut h, "Preview again");
    assert!(h.query_by_label("The design changed after this preview. Preview again before annotating.").is_none());
    h.get_by_label(&format!("R? → R2 · {}", sheets.shown));
    assert!(!h.get_by_label("Annotate").accesskit_node().is_disabled());

    // A preview made behind the review replaces its token without changing the revision.
    h.state_mut().session.execute(pcbcraft_engine::annotation::PREVIEW, &json!({})).unwrap();
    click(&mut h, "Annotate");
    h.get_by_label("Another preview replaced this one. Preview again before annotating.");
    assert!(Arc::ptr_eq(&after_edit, &h.state().session.snapshot().unwrap()));
    click(&mut h, "Preview again");
    click(&mut h, "Annotate");
    assert_eq!(references(&h), ["C1", "D1", "R1", "R2"]);
}

/// A read-only session previews the same proposals but cannot apply them, and says why.
#[test]
fn annotate_in_a_read_only_session_previews_without_apply() {
    let (mut h, sheets) = fixture();
    let snapshot = h.state().session.snapshot().unwrap();
    let mut session = pcbcraft_engine::Session::with_scope(SessionScope::ReadOnly);
    session.open_snapshot(snapshot.clone());
    let app = h.state_mut();
    app.session = session;
    app.views.sync(&app.session);
    h.run();
    open(&mut h);
    h.get_by_label(&format!("R? → R2 · {}", sheets.shown));
    h.get_by_label("This session is read-only. You can review annotation but not apply it.");
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
    click(&mut h, "Annotate");
    assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
}

/// A fully numbered design says there is nothing to annotate; Close and Escape change nothing.
#[test]
fn annotate_says_when_nothing_needs_numbers_and_close_changes_nothing() {
    let (mut h, _) = fixture();
    let before = h.state().session.snapshot().unwrap();
    open(&mut h);
    click(&mut h, "Close");
    assert!(h.query_by_label("Annotate Schematic").is_none());
    open(&mut h);
    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label("Annotate Schematic").is_none());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    open(&mut h);
    click(&mut h, "Annotate");
    click(&mut h, "Close");
    let annotated = h.state().session.snapshot().unwrap();
    open(&mut h);
    h.get_by_label("Every part in this scope already has a designator.");
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
    click(&mut h, "Annotate");
    assert!(Arc::ptr_eq(&annotated, &h.state().session.snapshot().unwrap()));
}

/// After the engine refuses a replaced token, Annotate stays unavailable with the report kept,
/// so repeated clicks cannot repeat the refusal; only a successful new preview enables it.
#[test]
fn annotate_stays_unavailable_after_a_refused_token_until_a_new_preview() {
    let (mut h, sheets) = fixture();
    open(&mut h);
    let before = h.state().session.snapshot().unwrap();
    h.state_mut().session.execute(pcbcraft_engine::annotation::PREVIEW, &json!({})).unwrap();
    click(&mut h, "Annotate");
    h.get_by_label("Another preview replaced this one. Preview again before annotating.");
    h.get_by_label(&format!("R? → R2 · {}", sheets.shown));
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    click(&mut h, "Preview again");
    assert!(!h.get_by_label("Annotate").accesskit_node().is_disabled());
}

/// A scope whose only placeholder is locked says no unlocked placeholder can be annotated,
/// never that every part already has a designator.
#[test]
fn annotate_with_only_a_locked_placeholder_does_not_claim_completion() {
    let mut h = harness();
    h.set_size(egui::vec2(1400.0, 900.0));
    new_project(&mut h);
    let Some(crate::editor_view::DocumentTarget::Sheet(shown)) = h.state().views.active.target() else { panic!("the view shows no sheet") };
    lockable_part(&mut h, shown.id(), "resistor", 0, "R?", true);
    open(&mut h);
    let name = h.state().session.project().unwrap().sheets().next().unwrap().name.to_owned();
    h.get_by_label(&format!("R? · {name} is locked and stays unnumbered."));
    h.get_by_label("No unlocked placeholder can be annotated.");
    assert!(h.query_by_label("Every part in this scope already has a designator.").is_none());
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
}

/// Displayed designator of every unit on each sheet, keyed by sheet name, from the session.
fn sheet_references(h: &Harness<'_, PcbApp>) -> Vec<(String, Vec<String>)> {
    let project = h.state().session.project().unwrap();
    project
        .sheets()
        .map(|sheet| {
            let on_sheet = project.for_sheet(sheet.target).unwrap();
            let mut references: Vec<_> = on_sheet.symbols().iter().map(|unit| project.component(unit).unwrap().reference().to_owned()).collect();
            references.sort();
            (sheet.name.to_owned(), references)
        })
        .collect()
}

/// A dual amplifier with unit A on Main and unit B on Second shares one `U?` reference. Reviewing
/// only Main names both sheets for the rename, and Apply changes exactly the sheets it named.
#[test]
fn annotate_current_sheet_names_every_sheet_of_a_shared_multi_unit_reference() {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    app.run(
        pcbcraft_engine::library::sources::LOAD,
        &json!({"source":"units","documents":{
            "library.json":include_str!("../../../../examples/native-parts/library.json"),
            "symbols/dual.json":include_str!("../../../../examples/native-parts/symbols/dual-amplifier.json"),
        }}),
    );
    let definition = app.session.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
    app.place_catalog_symbol(&definition, json!({"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}));
    app.run(CREATE_SHEET, &json!({"name":"Second","expected_revision":app.session.revision()}));
    assert!(app.message.is_none(), "{:?}", app.message);
    let (main, second) = {
        let project = app.session.project().unwrap();
        let mut sheets = project.sheets().map(|sheet| sheet.target);
        (sheets.next().unwrap(), sheets.next().unwrap())
    };
    let part = app.session.project().unwrap().components().next().unwrap().id();
    app.run(
        pcbcraft_engine::PLACE_UNIT,
        &json!({"sheet":second.id(),"component":part,"unit":"b","x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}),
    );
    let symbol = app.session.project().unwrap().for_sheet(main).unwrap().symbols()[0].id();
    app.run(
        SET_SYMBOL_FIELDS,
        &json!({"sheet":main.id(),"symbol":symbol,"reference":"U?","designator_locked":false,"value":"fixture","expected_revision":app.session.revision()}),
    );
    assert!(app.message.is_none(), "{:?}", app.message);
    app.views.active.open_document(crate::editor_view::DocumentTarget::Sheet(main), &app.session);
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_max_steps(64).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let before = sheet_references(&h);
    assert_eq!(before, [("Main".to_owned(), vec!["U?".to_owned()]), ("Second".to_owned(), vec!["U?".to_owned()])]);

    open(&mut h);
    click(&mut h, "Current sheet: Main");
    h.get_by_label("U? → U1 · Main, Second");
    click(&mut h, "Annotate");
    let after = sheet_references(&h);
    let changed: Vec<_> = before.iter().zip(&after).filter(|(old, new)| old != new).map(|(old, _)| old.0.as_str()).collect();
    assert_eq!(changed, ["Main", "Second"], "Apply changed exactly the sheets the preview named");
    assert_eq!(after, [("Main".to_owned(), vec!["U1".to_owned()]), ("Second".to_owned(), vec!["U1".to_owned()])]);
}

/// Ordering, renumbering and per-sheet numbering options run through the shared preview command:
/// editing sheet numbering text disables Annotate until Preview again, and Apply publishes all
/// renames as one undo step.
#[test]
fn annotate_options_renumber_and_sheet_numbering_apply_as_one_undo_step() {
    let (mut h, sheets) = fixture();
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    open(&mut h);
    click(&mut h, "Renumber all unlocked part instances");
    click(&mut h, "Sheet numbering");
    let start_label = format!("Start number for {}", sheets.other);
    let suffix_label = format!("Designator suffix for {}", sheets.other);
    h.get_by_label(&start_label).click();
    h.run();
    h.get_by_label(&start_label).type_text("300");
    h.run();
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
    h.get_by_label("Settings changed. Preview again before annotating.");

    h.get_by_label(&suffix_label).click();
    h.run();
    h.get_by_label(&suffix_label).type_text("B");
    h.run();
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());

    click(&mut h, "Preview again");
    h.get_by_label(&format!("D? → D300B · {}", sheets.other));
    assert!(!h.get_by_label("Annotate").accesskit_node().is_disabled());
    assert_eq!(h.state().session.revision(), revision);

    click(&mut h, "Annotate");
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(references(&h), ["C1", "D300B", "R1", "R2"]);
    click(&mut h, "Close");
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert_same_content(&before, &h.state().session.snapshot().unwrap());
}

/// Invalid sheet starts and start collisions against reserved designators explain the problem
/// and keep Annotate unavailable without modifying the project.
#[test]
fn annotate_invalid_start_and_start_collision_block_apply() {
    let (mut h, sheets) = fixture();
    let before = h.state().session.snapshot().unwrap();
    open(&mut h);
    click(&mut h, "Sheet numbering");
    let start_label = format!("Start number for {}", sheets.shown);
    h.get_by_label(&start_label).click();
    h.run();
    h.get_by_label(&start_label).type_text("0");
    h.run();
    click(&mut h, "Preview again");
    h.get_by_label(&format!("Enter a positive whole-number start for {}.", sheets.shown));
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());

    // Replacing 0 with 1 collides with kept R1 on the shown sheet while renumber is off.
    h.get_by_label(&start_label).click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    h.run();
    h.get_by_label(&start_label).type_text("1");
    h.run();
    click(&mut h, "Preview again");
    h.get_by_label(&format!("{}: the requested start would use R1, which is already reserved.", sheets.shown));
    h.get_by_label("Fix the errors listed below before annotating.");
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// In a short host viewport, the bounded scrolling review keeps options, Annotate and Close
/// reachable, and Close leaves the project untouched.
#[test]
fn annotate_short_viewport_keeps_controls_and_close_usable() {
    let (mut h, _) = fixture();
    h.set_size(egui::vec2(900.0, 350.0));
    h.run();
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let view = h.state().views.active.id();
    h.state_mut().begin_annotation(view).unwrap();
    h.run();
    click(&mut h, "Renumber all unlocked part instances");
    assert_eq!(h.get_by_label("Renumber all unlocked part instances").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    click(&mut h, "Close");
    assert!(h.query_by_label("Annotate Schematic").is_none());
    assert_eq!(h.state().session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// With parts selected on the canvas, the Selection scope previews and applies only those parts
/// in one undo step; without a selection the scope is not offered.
#[test]
fn annotate_selection_scope_renames_only_the_selected_parts() {
    let (mut h, sheets) = fixture();
    open(&mut h);
    assert!(h.query_by_label_contains("Selection:").is_none());
    click(&mut h, "Close");

    let project = h.state().session.project().unwrap();
    let placeholder = project.all_symbols().find(|unit| project.component(unit).unwrap().reference() == "C?").unwrap().id();
    h.state_mut().views.active.schematic.selection = pcbcraft_engine::selection::Selection::one_symbol(placeholder);
    h.run();
    let revision = h.state().session.revision();
    open(&mut h);
    click(&mut h, "Selection: 1 part");
    h.get_by_label(&format!("C? → C1 · {}", sheets.shown));
    assert!(h.query_by_label(&format!("R? → R2 · {}", sheets.shown)).is_none());
    assert!(h.query_by_label(&format!("D? → D1 · {}", sheets.other)).is_none());
    assert_eq!(h.state().session.revision(), revision);

    click(&mut h, "Annotate");
    assert_eq!(references(&h), ["C1", "D?", "R1", "R?"]);
    assert_eq!(h.state().session.revision(), revision + 1);
    h.get_by_label("Annotated 1 part. Undo restores the previous designators.");
    click(&mut h, "Close");
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert_eq!(references(&h), ["C?", "D?", "R1", "R?"]);
}

/// Build a two-branch merge fixture where two resistors share `R5`, plus an untouched `R1`
/// and `R?`, decoded through the native split-document reader.
fn duplicate_merge_harness(first_locked: bool, second_locked: bool) -> (Harness<'static, PcbApp>, String) {
    let mut base = pcbcraft_engine::Session::default();
    base.apply("project.new", &json!({})).unwrap();
    let sheet = base.project().unwrap().sheet_target().id();
    let sheet_name = base.project().unwrap().sheets().next().unwrap().name.to_owned();
    for (x_mm, reference, locked) in [(0, "R1", false), (10, "R?", false), (20, "R5", first_locked), (40, "R6", second_locked)] {
        let rev = base.revision();
        base.apply(PLACE_SYMBOL, &json!({"sheet":sheet,"definition":"resistor","x_nm":x_mm * 1_000_000,"y_nm":0,"expected_revision":rev})).unwrap();
        let symbol = base.project().unwrap().symbols().last().unwrap().id();
        let rev = base.revision();
        base.apply(
            SET_SYMBOL_FIELDS,
            &json!({"sheet":sheet,"symbol":symbol,"reference":reference,"designator_locked":locked,"value":"fixture","expected_revision":rev}),
        )
        .unwrap();
    }
    let mut docs = pcbcraft_engine::persistence::encode_documents(base.snapshot().unwrap()).unwrap();
    let mut entry: Value = serde_json::from_slice(&docs[pcbcraft_engine::persistence::ENTRY_POINT]).unwrap();
    entry["components"][3]["reference"] = json!("R5");
    docs.insert(pcbcraft_engine::persistence::ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
    let loaded = pcbcraft_engine::persistence::decode_documents(&docs).unwrap();

    let mut h = harness();
    h.set_size(egui::vec2(1400.0, 900.0));
    let app = h.state_mut();
    app.home = false;
    app.session.open_snapshot(loaded);
    app.views.sync(&app.session);
    h.run();
    (h, sheet_name)
}

/// A proposed rename cannot enable Annotate while other parts outside the selection share
/// a designator. Both ordinary and renumber previews point to a project-wide repair.
#[test]
fn annotate_selection_blocks_renames_for_outside_duplicates() {
    let (mut h, sheet_name) = duplicate_merge_harness(false, false);
    let project = h.state().session.project().unwrap();
    let placeholder = project.all_symbols().find(|unit| project.component(unit).unwrap().reference() == "R?").unwrap().id();
    h.state_mut().views.active.schematic.selection = pcbcraft_engine::selection::Selection::one_symbol(placeholder);
    h.run();
    let revision = h.state().session.revision();
    open(&mut h);
    click(&mut h, "Selection: 1 part");
    for renumber in [false, true] {
        if renumber {
            click(&mut h, "Renumber all unlocked part instances");
        }
        h.get_by_label(&format!("R? → R2 · {sheet_name}"));
        h.get_by_label("R5 is used by 2 parts outside this scope. Choose Entire project and Reset duplicates only.");
        assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
        assert_eq!(h.state().session.revision(), revision);
    }
    click(&mut h, "Entire project");
    click(&mut h, "Reset duplicates only");
    h.get_by_label(&format!("R5 → R2 · {sheet_name}"));
    assert!(!h.get_by_label("Annotate").accesskit_node().is_disabled());
    assert_eq!(h.state().session.revision(), revision);
}

/// Opening a merged project with duplicate `R5` shows a persistent notice that survives saving,
/// opens Annotate in Reset duplicates only mode, repairs only the duplicate in one undo step,
/// clears the notice, and restores both bytes and notice on Undo.
#[test]
fn annotate_duplicate_notice_persists_across_save_and_repairs_via_reset_duplicates_only() {
    let (mut h, sheet_name) = duplicate_merge_harness(false, false);
    let expected_notice = "Duplicate references: R5 (2 parts). Open Analyze → Annotate and enable Reset duplicates only to repair them.";
    assert!(h.query_all_by_label(expected_notice).next().is_some());
    h.get_by_label("Repair duplicates…");

    // Saving a project while duplicates remain is allowed and never hides the notice.
    let saved_with_dup = pcbcraft_engine::persistence::encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let reopened_with_dup = pcbcraft_engine::persistence::decode_documents(&saved_with_dup).unwrap();
    assert_eq!(reopened_with_dup.duplicate_references().len(), 1);
    h.state_mut().file_notice = Some("Project saved".into());
    h.run();
    assert!(h.query_all_by_label(expected_notice).next().is_some());

    // Clicking Repair duplicates… opens Annotate with Reset duplicates only already enabled.
    let before_bytes = pcbcraft_engine::persistence::encode_packed(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    click(&mut h, "Repair duplicates…");
    h.get_by_label("Annotate Schematic");
    assert_eq!(h.get_by_label("Reset duplicates only").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    assert_eq!(h.get_by_label("Renumber all unlocked part instances").accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    h.get_by_label(&format!("R5 → R2 · {sheet_name}"));
    assert!(h.query_by_label(&format!("R? → R2 · {sheet_name}")).is_none());
    assert!(h.query_by_label(&format!("R? → R3 · {sheet_name}")).is_none());

    // Renumber all unlocked and Reset duplicates only are mutually exclusive in the UI.
    click(&mut h, "Renumber all unlocked part instances");
    assert_eq!(h.get_by_label("Renumber all unlocked part instances").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    assert_eq!(h.get_by_label("Reset duplicates only").accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    click(&mut h, "Reset duplicates only");
    assert_eq!(h.get_by_label("Reset duplicates only").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    assert_eq!(h.get_by_label("Renumber all unlocked part instances").accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    h.get_by_label(&format!("R5 → R2 · {sheet_name}"));

    // Apply commits in one undo step and clears the persistent notice.
    click(&mut h, "Annotate");
    assert_eq!(h.state().session.revision(), revision + 1);
    assert_eq!(references(&h), ["R1", "R2", "R5", "R?"]);
    h.get_by_label("Annotated 1 part. Undo restores the previous designators.");
    click(&mut h, "Close");
    assert!(h.query_all_by_label(expected_notice).next().is_none());
    assert!(h.query_by_label("Repair duplicates…").is_none());

    // Saving and reopening the repaired project keeps no duplicates and no notice.
    let saved_clean = pcbcraft_engine::persistence::encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let reopened_clean = pcbcraft_engine::persistence::decode_documents(&saved_clean).unwrap();
    assert!(reopened_clean.duplicate_references().is_empty());

    // One undo restores exact pre-repair bytes and brings the notice back.
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert_eq!(pcbcraft_engine::persistence::encode_packed(h.state().session.snapshot().unwrap()).unwrap(), before_bytes);
    assert!(h.query_all_by_label(expected_notice).next().is_some());
}

/// Two locked parts sharing `R5` show a conflict error in Reset duplicates only mode and keep
/// Annotate disabled until one is unlocked.
#[test]
fn annotate_reset_duplicates_flags_two_locked_parts_as_conflict() {
    let (mut h, sheet_name) = duplicate_merge_harness(true, true);
    let revision = h.state().session.revision();
    click(&mut h, "Repair duplicates…");
    h.get_by_label(&format!("R5 is locked on more than one of 2 parts · {sheet_name}. Unlock all but one before repairing duplicates."));
    h.get_by_label("Fix the errors listed below before annotating.");
    assert!(h.get_by_label("Annotate").accesskit_node().is_disabled());
    assert_eq!(h.state().session.revision(), revision);
}
