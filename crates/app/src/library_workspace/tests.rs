use super::*;
use crate::tests::click;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use pcbcraft_engine::library::{parts::PartLink, sources};
use std::sync::Arc;
mod browser;
mod comparison;
mod project;

/// Real native records exercise browsing independently of starter identities.
#[allow(clippy::unwrap_used)]
fn fixture(width: f32) -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    let source = pcbcraft_storage::library::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts"))).unwrap();
    app.session.install_library_source("example-parts", Arc::new(source)).unwrap();
    app.place_library_workspace(&egui::Context::default(), Placement::Here).unwrap();
    let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(width, 950.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    // Keep external rows visible as the tree gains a separate Project branch.
    click(&mut h, "Built-in");
    h.key_press(egui::Key::ArrowLeft);
    h.run();
    h
}

/// A kind row in the Browser tree opens from its named fold arrow to list its items by name,
/// in name order and only for that kind; inspection reports the open kind row. Each item row
/// publishes a named live target, and clicking it selects that item for Items and Preview,
/// clears the search so the list shows it, and shows Preview in a narrow pane (#619).
#[test]
#[allow(clippy::unwrap_used)]
fn browser_tree_lists_item_names_under_kind_rows() {
    let mut h = fixture(1800.);
    let initial_kind = h.state().views.active.library.as_ref().unwrap().kind;
    h.state_mut().views.active.library.as_mut().unwrap().opened.insert("example-parts".into());
    h.state_mut().automation.observing = true;
    h.run();
    let ctx = h.ctx.clone();
    let kind_targets =
        h.state_mut().automation_command(&ctx, "ui.handles", &json!({"window":0,"prefix":"library_tree:example-parts:symbol"})).unwrap();
    let names: Vec<_> = kind_targets["handles"].as_array().unwrap().iter().map(|item| item["name"].as_str().unwrap().to_owned()).collect();
    assert_eq!(names, ["library_tree:example-parts:symbol", "library_tree:example-parts:symbol:fold"], "{kind_targets}");
    let arrow = h.state_mut().automation_command(&ctx, "ui.at", &json!({"window":0,"handle":"library_tree:example-parts:symbol:fold"})).unwrap();
    let arrow = egui::pos2(arrow["x"].as_f64().unwrap() as f32, arrow["y"].as_f64().unwrap() as f32);
    h.hover_at(arrow);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: arrow, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.run();
    }
    let state = h.state().views.active.library.as_ref().unwrap();
    assert_eq!(state.kind, initial_kind, "the arrow folds without selecting the kind");
    assert_eq!(state.inspect()["tree_open_kinds"], json!([{"source":"example-parts","kind":"symbol"}]));
    let names: Vec<String> = h
        .get_all_by_role(egui::accesskit::Role::Button)
        .filter_map(|node| node.accesskit_node().label())
        .filter(|label| label.ends_with(" in Native Parts Demo") && !label.starts_with("Symbols") && !label.starts_with("Footprints"))
        .filter(|label| !label.starts_with("Generic parts") && !label.starts_with("Orderable parts"))
        .collect();
    assert_eq!(
        names,
        ["4-pin header", "Four-terminal IC example", "Illustrative dual amplifier", "Resistor"].map(|name| format!("{name} in Native Parts Demo")),
        "only symbols, ordered by name"
    );

    let handles =
        h.state_mut().automation_command(&ctx, "ui.handles", &json!({"window":0,"prefix":"library_tree:example-parts:symbol:item:"})).unwrap();
    let target = "library_tree:example-parts:symbol:item:connector-4";
    assert!(handles["handles"].as_array().unwrap().iter().any(|item| item["name"] == target && item["enabled"] == true), "{handles}");

    let state = h.state_mut().views.active.library.as_mut().unwrap();
    state.compact = 0;
    state.query = "no such item".into();
    click(&mut h, "4-pin header in Native Parts Demo");
    let state = h.state().views.active.library.as_ref().unwrap();
    let selected = state.selected.as_ref().unwrap();
    assert_eq!((selected.kind, selected.id.as_str(), state.kind, state.compact), (Kind::Symbol, "connector-4", 1, 2));
    assert_eq!(state.query, "", "the search no longer hides the selected item");
    assert_eq!(state.preview_key.as_ref(), Some(selected), "Preview follows the tree selection");
    h.run();
    let highlighted = |h: &Harness<'_, PcbApp>, label: &str| h.get_by_label(label).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True);
    assert!(highlighted(&h, "4-pin header in Native Parts Demo"));
    assert!(!highlighted(&h, "Symbols in Native Parts Demo"), "the open kind row hands its highlight to the item");
}

/// Collapse all branches also closes open kind rows; expand all opens sources only (#619).
#[test]
#[allow(clippy::unwrap_used)]
fn tree_collapse_all_closes_kind_rows() {
    let h = fixture(1800.);
    let app = h.state();
    let mut state = State::default();
    state.opened_kinds.insert(("example-parts".into(), 1));
    app.library_tree_action(&mut state, chrome::TreeAction::ExpandAll);
    assert!(state.opened.contains("example-parts"));
    assert_eq!(state.opened_kinds.len(), 1, "expand all leaves kind rows as they were");
    app.library_tree_action(&mut state, chrome::TreeAction::CollapseAll);
    assert!(state.opened.is_empty() && state.opened_kinds.is_empty());
}

/// An in-memory native library `id` holding one original symbol per name. Equal names get
/// distinct identities and file names, as publishing settles them.
#[allow(clippy::unwrap_used)]
fn symbol_library(id: &str, name: &str, names: &[String]) -> Arc<sources::NativeSource> {
    use pcbcraft_engine::authoring::{Item, Kind as EditorKind, publishing};
    let manifest = publishing::new_library(id, name, "MIT OR Apache-2.0").unwrap();
    let mut documents = sources::Documents::from([("library.json".to_owned(), manifest.clone())]);
    for (index, symbol) in names.iter().enumerate() {
        let mut item = Item::new(EditorKind::Symbol).unwrap();
        item.name = symbol.clone();
        let mut prepared = publishing::prepare(Arc::new(item), &manifest, 0, None, false).unwrap();
        if names[..index].contains(symbol) {
            prepared = prepared.in_library(&sources::NativeSource::load(&documents).unwrap()).unwrap();
        }
        documents.extend(prepared.documents().clone());
    }
    Arc::new(sources::NativeSource::load(&documents).unwrap())
}

/// A Parts Library pane tall enough to draw every Browser row, with `source` installed and its
/// Symbols kind row open, observing named targets.
#[allow(clippy::unwrap_used)]
fn tree_fixture(id: &str, source: Arc<sources::NativeSource>, height: f32) -> Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    app.session.install_library_source(id, source).unwrap();
    app.place_library_workspace(&egui::Context::default(), Placement::Here).unwrap();
    let state = app.views.active.library.as_mut().unwrap();
    state.closed.insert("Built-in".into());
    state.opened.insert(id.into());
    state.opened_kinds.insert((id.into(), 1));
    app.automation.observing = true;
    let mut h = Harness::builder().with_max_steps(64).with_size(egui::vec2(1800., height)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h
}

/// Names of the named live targets that start with `prefix`.
#[allow(clippy::unwrap_used)]
fn tree_targets(h: &mut Harness<'_, PcbApp>, prefix: &str) -> Vec<String> {
    let ctx = h.ctx.clone();
    let handles = h.state_mut().automation_command(&ctx, "ui.handles", &json!({"window":0,"prefix":prefix})).unwrap();
    handles["handles"].as_array().unwrap().iter().map(|item| item["name"].as_str().unwrap().to_owned()).collect()
}

/// A kind row lists at most 500 item rows, however large the library, and names how many more
/// the list has. A selected item beyond them leaves the highlight on its kind row (#619).
#[test]
#[allow(clippy::unwrap_used)]
fn tree_lists_at_most_500_items_per_kind() {
    let names: Vec<String> = (0..505).map(|index| format!("Symbol {index:03}")).collect();
    let mut h = tree_fixture("big", symbol_library("big", "Big", &names), 20_000.);
    let rows = tree_targets(&mut h, "library_tree:big:symbol:item:");
    assert_eq!(rows.len(), 500, "item rows stop at the limit");
    assert!(h.query_by_label("5 more in Items").is_some());
    assert!(h.query_by_label("Symbol 499 in Big").is_some() && h.query_by_label("Symbol 500 in Big").is_none(), "the first 500 by name");

    let last = h.state().session.libraries().source_items("big").iter().find(|item| item.name == "Symbol 504").unwrap().key.clone();
    let state = h.state_mut().views.active.library.as_mut().unwrap();
    state.source = Some("big".into());
    state.kind = 1;
    state.selected = Some(last);
    h.run();
    assert_eq!(h.get_by_label("Symbols in Big").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True), "the kind row keeps the highlight");
}

/// Two items with the same name both get a row and their own live target, and each target
/// selects its own identity (#619).
#[test]
#[allow(clippy::unwrap_used)]
fn tree_keeps_items_with_the_same_name_apart() {
    let mut h = tree_fixture("twins", symbol_library("twins", "Twins", &["Twin".to_owned(), "Twin".to_owned()]), 950.);
    let ids: BTreeSet<String> = h.state().session.libraries().source_items("twins").iter().map(|item| item.key.id.clone()).collect();
    assert_eq!(ids.len(), 2);
    assert_eq!(h.get_all_by_label("Twin in Twins").count(), 2);
    let rows = tree_targets(&mut h, "library_tree:twins:symbol:item:");
    assert_eq!(rows.iter().map(|name| name.rsplit(':').next().unwrap().to_owned()).collect::<BTreeSet<_>>(), ids);
    for row in rows {
        let ctx = h.ctx.clone();
        let at = h.state_mut().automation_command(&ctx, "ui.at", &json!({"window":0,"handle":row})).unwrap();
        let pos = egui::pos2(at["x"].as_f64().unwrap() as f32, at["y"].as_f64().unwrap() as f32);
        h.hover_at(pos);
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            h.run();
        }
        let selected = h.state().views.active.library.as_ref().unwrap().selected.as_ref().unwrap().id.clone();
        assert!(row.ends_with(&format!(":{selected}")), "{row} selects {selected}");
    }
}

/// Run `command` through the production live dispatcher with the endpoint's authority.
#[allow(clippy::unwrap_used, clippy::panic)]
fn live(h: &mut Harness<'_, PcbApp>, command: &str, params: Value) -> Value {
    let ctx = h.ctx.clone();
    let answer = pcbcraft_mcp::live::call_editor(
        &mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx },
        &json!({"method":"engine.execute","params":{"command":command,"params":params}}),
    );
    let live = h.state().live_control.as_ref().unwrap();
    let owner = live.automation_owner(false, live.current());
    h.state_mut().automation.authorize(owner);
    answer.unwrap_or_else(|error| panic!("{command}: {error}"))
}

/// Send `ui.click` on a named target and drive the raw-input hook until the input has retired.
#[allow(clippy::panic)]
fn click_named(h: &mut Harness<'_, PcbApp>, handle: &str) {
    live(h, "ui.click", json!({"window":0,"target":{"handle":handle}}));
    let ctx = h.ctx.clone();
    for _ in 0..32 {
        let mut input = std::mem::take(h.input_mut());
        h.state_mut().automation_input(&ctx, &mut input);
        *h.input_mut() = input;
        h.step();
        let status = live(h, "ui.inspect", Value::Null);
        if status["operation"]["state"] != "pending" {
            assert_eq!(status["operation"]["state"], "completed", "ui.click {handle}: {status}");
            h.run();
            return;
        }
    }
    panic!("ui.click {handle} did not retire");
}

/// An item whose native ID is `fold` keeps a live target apart from its kind row's fold arrow:
/// each name resolves once, and named input selects the item and folds the kind independently
/// (#619).
#[test]
#[allow(clippy::unwrap_used)]
fn tree_item_named_fold_stays_apart_from_the_kind_arrow() {
    // Publishing assigns `item-…` IDs, so load the example header symbol under the ID `fold`.
    let symbol = include_str!("../../../../examples/native-parts/symbols/connector-4.json");
    assert_eq!(symbol.matches(r#""id": "connector-4""#).count(), 1);
    let documents = sources::Documents::from([
        ("library.json".to_owned(), pcbcraft_engine::authoring::publishing::new_library("fold-demo", "Fold demo", "MIT OR Apache-2.0").unwrap()),
        ("symbols/fold.json".to_owned(), symbol.replace(r#""id": "connector-4""#, r#""id": "fold""#)),
    ]);
    let mut h = tree_fixture("fold-demo", Arc::new(sources::NativeSource::load(&documents).unwrap()), 950.);
    let ids: Vec<String> = h.state().session.libraries().source_items("fold-demo").iter().map(|item| item.key.id.clone()).collect();
    assert_eq!(ids, ["fold"], "the fixture names its symbol ID fold");
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.run();
    let (item, arrow) = ("library_tree:fold-demo:symbol:item:fold", "library_tree:fold-demo:symbol:fold");
    let names = tree_targets(&mut h, "library_tree:fold-demo:symbol");
    assert_eq!(names, ["library_tree:fold-demo:symbol", arrow, item], "each target is published once");
    for handle in [item, arrow] {
        h.state_mut().automation_command(&ctx, "ui.at", &json!({"window":0,"handle":handle})).unwrap_or_else(|error| panic!("{handle}: {error}"));
    }

    click_named(&mut h, item);
    let state = h.state().views.active.library.as_ref().unwrap();
    assert_eq!(state.selected.as_ref().map(|key| (key.kind, key.id.as_str())), Some((Kind::Symbol, "fold")), "the item row selects the item");
    assert!(state.opened_kinds.contains(&("fold-demo".to_owned(), 1)), "selecting the item leaves the kind open");

    click_named(&mut h, arrow);
    let state = h.state().views.active.library.as_ref().unwrap();
    assert!(!state.opened_kinds.contains(&("fold-demo".to_owned(), 1)), "the arrow folds the kind");
    assert_eq!(state.selected.as_ref().map(|key| key.id.as_str()), Some("fold"), "folding keeps the selected item");
    assert!(tree_targets(&mut h, "library_tree:fold-demo:symbol:item:").is_empty(), "a folded kind publishes no item rows");
}

/// The tree reuses its sorted rows across frames until the catalog changes, then shows the
/// changed library without a stale row (#619).
#[test]
#[allow(clippy::unwrap_used)]
fn tree_rows_are_cached_until_the_catalog_changes() {
    let names = |count: usize| (0..count).map(|index| format!("Part {index}")).collect::<Vec<_>>();
    let mut h = tree_fixture("cached", symbol_library("cached", "Cached", &names(3)), 950.);
    let rows = |h: &Harness<'_, PcbApp>| h.state().views.active.library.as_ref().unwrap().tree_cache.rows[&("cached".to_owned(), 1)].clone();
    let first = rows(&h);
    h.run();
    assert!(Arc::ptr_eq(&first, &rows(&h)), "an unchanged catalog reuses the rows");
    assert_eq!(first.len(), 3);

    h.state_mut().session.install_library_source("cached", symbol_library("cached", "Cached", &names(4))).unwrap();
    h.run();
    assert_eq!(rows(&h).len(), 4, "a catalog change recomputes the rows");
    assert_eq!(h.state().views.active.library.as_ref().unwrap().tree_cache.counts["cached"][1], 4);
    assert!(h.query_by_label("Part 3 in Cached").is_some());
}

/// Tree counts follow the item list: each identity once, however many revisions it has (#619).
#[test]
fn tree_counts_each_identity_once() {
    let catalog = sources::Catalog::bundled();
    let items = catalog.source_items("bundled-basic-components");
    let symbols: BTreeSet<_> = items.iter().filter(|item| item.key.kind == Kind::Symbol).map(|item| item.key.id.as_str()).collect();
    let revisions = items.iter().filter(|item| item.key.kind == Kind::Symbol).count();
    assert!(revisions > symbols.len(), "the bundled library has several revisions of one symbol");
    assert_eq!(latest_counts(items)[1], symbols.len());
}

/// Click the real desktop ribbon action, inspect a non-empty shared check report, then close it.
/// The same capture must not change the project, Undo/Redo, library registration or source bytes.
#[test]
fn check_library_ribbon_displays_duplicate_pad_without_edits() {
    use pcbcraft_engine::authoring::{Item, Kind, publishing};
    use std::{
        fs,
        time::{Duration, Instant},
    };
    let root = tempfile::tempdir().unwrap();
    let manifest = publishing::new_library("check-workshop", "Check workshop", "MIT OR Apache-2.0").unwrap();
    fs::write(root.path().join("library.json"), &manifest).unwrap();
    fs::create_dir(root.path().join("footprints")).unwrap();
    let prepared = publishing::prepare(Arc::new(Item::new(Kind::Footprint).unwrap()), &manifest, 0, None, false).unwrap();
    let (path, text) = prepared.documents().iter().next().unwrap();
    let mut native: Value = serde_json::from_str(text).unwrap();
    let pads = native["pads"].as_array_mut().unwrap();
    let duplicate = pads[0].clone();
    pads.push(duplicate);
    native["graphics"].as_array_mut().unwrap().push(json!({
        "purpose": "courtyard",
        "center": {"x_nm": 0, "y_nm": 0},
        "width_nm": 2_200_000,
        "height_nm": 1_400_000,
        "rotation": 0,
    }));
    let native = native.to_string();
    fs::write(root.path().join(path), &native).unwrap();

    let mut h = fixture(1800.);
    let app = h.state_mut();
    app.library_sources.registered.push(crate::native_sources::Registration {
        source: "check-workshop".into(),
        path: root.path().to_string_lossy().into_owned(),
        name: "Check workshop".into(),
        writable: false,
    });
    app.views.active.library.as_mut().unwrap().source = Some("check-workshop".into());
    let snapshot = app.session.snapshot().unwrap();
    let before = app.session.inspect();
    let registered = app.library_sources.storage_text();
    h.run();
    click(&mut h, "Check the selected native folder for duplicate pads and package-map findings");
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.query_by_label("Library findings: 1").is_none() {
        assert!(Instant::now() < deadline, "missing desktop library report");
        std::thread::sleep(Duration::from_millis(5));
        h.run();
    }
    click(&mut h, "Close library report");
    assert!(h.query_by_label("Library findings: 1").is_none());
    assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.inspect(), before);
    assert_eq!(h.state().library_sources.storage_text(), registered);
    assert_eq!(fs::read_to_string(root.path().join(path)).unwrap(), native);
}

/// Install a source with a renamed and redrawn second revision (or only the first) and place its first
/// revision; returns the placed instance's checkbox label and its original name.
#[allow(clippy::unwrap_used)]
pub(crate) fn place_reviewable_symbol(app: &mut PcbApp, renamed: bool) -> (String, String) {
    use pcbcraft_engine::{
        authoring::{
            Action, Item as Draft, Kind as DraftKind, Primitive, Session as Editor,
            publishing::{new_library, prepare},
        },
        library::revision_change::{Change, Reason},
        library_graphics::{Fill, Geometry, Graphic},
        schematic::Point,
    };
    let manifest = new_library("review-demo", "Review demo", "MIT OR Apache-2.0").unwrap();
    let first = prepare(Arc::new(Draft::new(DraftKind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
    let mut documents = first.documents().clone();
    if renamed {
        let mut editor = Editor::new(first.item().as_ref().clone(), false).unwrap();
        let body = Geometry::Circle { center: Point { x_nm: 0, y_nm: 0 }, radius_nm: 1_000_000 };
        let primitive = Primitive::Graphic { graphic: Graphic { geometry: body, stroke_nm: 120_000, fill: Fill::None } };
        editor.execute(0, Action::Insert { primitive }).unwrap();
        let mut next = editor.snapshot().as_ref().clone();
        next.name = "GUI renamed symbol".into();
        let later = prepare(Arc::new(next), &manifest, 1, Some(1), false).unwrap();
        let (path, native) = later.documents().iter().next().unwrap();
        let change = Change { reason: Reason::ErrorFix, note: "Correct the shared symbol title".into() };
        documents.insert(format!("{}.pcrelease.json", path.strip_suffix(".json").unwrap()), change.encode_record(native).unwrap());
    }
    documents.insert("library.json".into(), manifest);
    app.session.install_library_source("review-demo", Arc::new(sources::NativeSource::load(&documents).unwrap())).unwrap();
    let item = first.item();
    let symbol = app.session.libraries().symbol(&item.library, &item.id, item.revision).unwrap();
    app.session
        .apply(
            pcbcraft_engine::PLACE_SYMBOL,
            &json!({"library":symbol.library,"definition":symbol.id,
        "definition_revision":symbol.revision(),"definition_digest":sources::symbol_digest(&symbol).unwrap(),
        "x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}),
        )
        .unwrap();
    let project = app.session.snapshot().unwrap();
    let instance = project.components().next().unwrap();
    (format!("{} ({})", instance.reference(), instance.id()), instance.definition.name.clone())
}

/// Open the actual desktop pane's list of available revisions without selecting anything.
#[allow(clippy::unwrap_used)]
fn adoption_review(renamed: bool) -> (Harness<'static, PcbApp>, String, String) {
    let mut h = fixture(1800.);
    let (label, name) = place_reviewable_symbol(h.state_mut(), renamed);
    h.run();
    click(&mut h, "Review library updates");
    wait_for_adoption_ui(&mut h, "Available library revisions");
    (h, label, name)
}

fn wait_for_adoption_ui(h: &mut Harness<'static, PcbApp>, label: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while h.query_by_label(label).is_none() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(2));
        h.run();
    }
    h.get_by_label(label);
}

/// Open the actual desktop pane and complete a preview for one placed revision.
#[allow(clippy::unwrap_used)]
fn adoption_fixture() -> Harness<'static, PcbApp> {
    let (mut h, label, _) = adoption_review(true);
    let before = h.state().session.snapshot().unwrap();
    click(&mut h, &label);
    click(&mut h, "Preview selected updates");
    wait_for_adoption_ui(&mut h, "Review selected updates");
    h.get_by_label("Publisher note r2 — Error fix");
    h.get_by_label("Correct the shared symbol title");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    h
}

/// Browse into a pane that shows an Updates review replaces the review with the selected
/// item at once, without **Back to Parts Library** first (#619).
#[test]
fn showing_an_item_replaces_an_open_updates_review() {
    let (mut h, _, _) = adoption_review(false);
    let key =
        h.state().session.libraries().source_items("review-demo").iter().find(|item| item.key.kind == sources::Kind::Symbol).unwrap().key.clone();
    h.state_mut().views.active.library.as_mut().unwrap().show_item(Some("review-demo".into()), Some(key.clone()));
    h.run();
    assert!(h.query_by_label("Available library revisions").is_none());
    assert_eq!(h.state().views.active.library.as_ref().unwrap().selected_key(), Some(&key));
}

/// The list state: one supported instance, nothing selected, and Preview unavailable.
#[test]
fn adoption_review_lists_instances_with_preview_disabled_until_selection() {
    let (mut h, label, _) = adoption_review(true);
    let before = h.state().session.snapshot().unwrap();
    assert_eq!(h.get_by_label(&label).accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    assert!(h.get_by_label("Preview selected updates").accesskit_node().is_disabled());
    assert!(h.query_by_label("Review selected updates").is_none());
    click(&mut h, &label);
    assert!(!h.get_by_label("Preview selected updates").accesskit_node().is_disabled());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// The filled preview names the exact pin change and each changed field before Apply.
#[test]
fn adoption_preview_shows_the_exact_changes_before_apply() {
    let (mut h, label, name) = adoption_review(true);
    let before = h.state().session.snapshot().unwrap();
    click(&mut h, &label);
    click(&mut h, "Preview selected updates");
    wait_for_adoption_ui(&mut h, "Review selected updates");
    h.get_by_label("Field");
    h.get_by_label("Before");
    h.get_by_label("After");
    let field_rect = h.get_by_label("name").rect();
    let before_rect = h.get_by_label(&name).rect();
    let after_rect = h.get_by_label("GUI renamed symbol").rect();
    assert!((field_rect.top() - before_rect.top()).abs() < 2.0 && (before_rect.top() - after_rect.top()).abs() < 2.0);
    assert!(field_rect.right() < before_rect.left() && before_rect.right() < after_rect.left());
    h.get_by_label("Drawing changed; pins and connection points stay the same.");
    assert!(!h.get_by_label("Apply reviewed updates").accesskit_node().is_disabled());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// A changed 3D model names its package, since a part can have several.
#[test]
fn adoption_review_names_the_package_of_a_changed_model() {
    let report = json!({"changes":[{"reference":"U1","from":{"revision":1},"to":{"library":"demo","id":"part","revision":2},
        "fields":[{"field":"model","package":"qfn48","before":"none","after":"demo/qfn48 r1"}],"drawing_changed":false}]});
    // The app's fonts, which have the arrow, apply from the frame after they are set.
    let mut h = Harness::new_ui_state(
        move |ui, ready| {
            if *ready {
                super::adoption::show_report(ui, &report);
            } else {
                pcbcraft_chrome::fonts::install(ui.ctx());
                *ready = true;
            }
        },
        false,
    );
    h.run();
    h.get_by_label("U1: demo/part r1 → r2");
    let field = h.get_by_label("3D model, package qfn48").rect();
    let before = h.get_by_label("none").rect();
    let after = h.get_by_label("demo/qfn48 r1").rect();
    assert!((field.top() - before.top()).abs() < 2.0 && (before.top() - after.top()).abs() < 2.0);
    assert!(field.right() < before.left() && before.right() < after.left());
}

/// Appended units and terminals are listed in the review so users see what starts unplaced.
#[test]
fn adoption_review_lists_added_units_and_terminals() {
    let report = json!({"changes":[{"reference":"U1","from":{"revision":1},"to":{"library":"demo","id":"part","revision":2},
        "fields":[],"drawing_changed":true,"added_units":["unit-b","unit-c"],"added_terminals":["3","4"]}]});
    let mut h = Harness::new_ui_state(
        move |ui, ready| {
            if *ready {
                super::adoption::show_report(ui, &report);
            } else {
                pcbcraft_chrome::fonts::install(ui.ctx());
                *ready = true;
            }
        },
        false,
    );
    h.run();
    h.get_by_label("U1: demo/part r1 → r2");
    h.get_by_label("Added units (unplaced): unit-b, unit-c");
    h.get_by_label("Added terminals: 3, 4");
    h.get_by_label("Drawing changed; existing pins and connection points stay the same.");
}

/// A source with no newer revision gives an explicit empty state and no reviewable rows.
#[test]
fn adoption_review_states_when_no_supported_update_is_loaded() {
    let (h, label, _) = adoption_review(false);
    h.get_by_label("No supported updates from loaded sources.");
    assert!(h.query_by_label(&label).is_none());
    assert!(h.get_by_label("Preview selected updates").accesskit_node().is_disabled());
}

/// A folder operation replaces the review button with its refusal; nothing can be opened.
/// The test ends in that state; release and recovery are covered by the interlock test.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn adoption_review_is_refused_during_a_folder_operation() {
    let mut h = fixture(1800.);
    place_reviewable_symbol(h.state_mut(), true);
    let before = h.state().session.snapshot().unwrap();
    let generation = h.state().session.libraries().generation();
    let _held = h.state_mut().library_sources.hold_refresh_for_test("review-demo", generation);
    h.run();
    h.get_by_label("Finish the current library folder operation before reviewing or adopting revisions");
    assert!(h.query_by_label("Review library updates").is_none());
    assert!(h.query_by_label("Available library revisions").is_none());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// A remembered writable folder that no longer loads (here it was moved away) cannot be
/// deleted, while Relocate and Remove stay available to find it again or forget it (#728).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn delete_library_is_disabled_when_a_writable_folder_fails_to_load() {
    /// Copy the example library so the test can move it away.
    fn copy(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &to.join(entry.file_name()));
            } else {
                std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
            }
        }
    }
    /// Run frames until the folder worker has reported.
    fn settle(h: &mut Harness<'static, PcbApp>) {
        let start = std::time::Instant::now();
        while h.state().library_sources.busy() {
            assert!(start.elapsed() < std::time::Duration::from_secs(5));
            std::thread::sleep(std::time::Duration::from_millis(5));
            h.run();
        }
        h.run();
    }
    let mut h = fixture(1800.);
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("library");
    copy(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts")), &folder);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let generation = app.session.libraries().generation();
    app.library_sources.load_path("remembered".into(), folder.to_str().unwrap().into(), &ctx, generation).unwrap();
    settle(&mut h);
    let writable = |h: &Harness<'static, PcbApp>| h.state().library_sources.registered.iter().any(|r| r.source == "remembered" && r.writable);
    assert!(writable(&h));
    h.state_mut().views.active.library.as_mut().unwrap().source = Some("remembered".into());
    h.run();
    assert!(!h.get_by_label("Delete library folder").accesskit_node().is_disabled());
    std::fs::rename(&folder, root.path().join("moved")).unwrap();
    click(&mut h, "Refresh library");
    settle(&mut h);
    assert!(writable(&h), "the saved registration still says writable");
    let reason = "Delete library: This folder did not load as a library. Use Relocate to choose its new folder, or Remove to take it off the list; no files are changed.";
    assert!(h.get_by_label(reason).accesskit_node().is_disabled());
    assert!(!h.get_by_label("Relocate library").accesskit_node().is_disabled());
    assert!(!h.get_by_label("Remove library registration").accesskit_node().is_disabled());
    // The folder returns: the next Refresh reads it and Delete library is offered again.
    std::fs::rename(root.path().join("moved"), &folder).unwrap();
    click(&mut h, "Refresh library");
    settle(&mut h);
    assert!(!h.get_by_label("Delete library folder").accesskit_node().is_disabled());
}

/// A disabled Sources tool names why, after its own name, in its tooltip and accessible
/// name (#728): a folder
/// that did not load can only be removed, a library loaded without a folder has nothing to
/// relocate or delete, a read-only folder cannot be deleted, and built-in libraries have
/// no folder actions. Hovering the disabled Delete library shows the same text.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn disabled_source_actions_name_their_reason() {
    let mut h = fixture(1800.);
    let empty = tempfile::tempdir().unwrap();
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let generation = app.session.libraries().generation();
    app.library_sources.load_path("empty-folder".into(), empty.path().to_str().unwrap().into(), &ctx, generation).unwrap();
    let start = std::time::Instant::now();
    while h.state().library_sources.busy() {
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.run();
    }
    click(&mut h, "empty-folder");
    let failed = "Delete library: This folder did not load as a library. Use Remove to take it off the list; no files are changed.";
    assert!(h.get_by_label(failed).accesskit_node().is_disabled());
    assert!(!h.get_by_label("Remove library registration").accesskit_node().is_disabled());
    h.get_by_label(failed).hover();
    h.run();
    assert_eq!(h.query_all_by_label(failed).count(), 2, "the disabled tool shows its reason as a tooltip");
    click(&mut h, "Native Parts Demo");
    assert!(h.get_by_label("Delete library: Only libraries added from a folder can be deleted").accesskit_node().is_disabled());
    assert!(h.get_by_label("Relocate: Only libraries added from a folder can be relocated").accesskit_node().is_disabled());
    h.state_mut().library_sources.registered.push(crate::native_sources::Registration {
        source: "example-parts".into(),
        path: empty.path().to_str().unwrap().into(),
        name: String::new(),
        writable: false,
    });
    h.run();
    assert!(h.get_by_label("Delete library: This library folder is read-only").accesskit_node().is_disabled());
    assert!(!h.get_by_label("Relocate library").accesskit_node().is_disabled());
    click(&mut h, "Built-in");
    click(&mut h, "Basic components");
    for tool in ["Refresh", "Relocate", "Remove", "Delete library"] {
        assert!(h.get_by_label(&format!("{tool}: Built-in libraries are read-only")).accesskit_node().is_disabled());
    }
    click(&mut h, "Native Parts Demo");
    let generation = h.state().session.libraries().generation();
    let _held = h.state_mut().library_sources.hold_refresh_for_test("example-parts", generation);
    h.run();
    for tool in ["Refresh", "Relocate", "Remove", "Delete library"] {
        assert!(h.get_by_label(&format!("{tool}: Wait for the current library operation to finish")).accesskit_node().is_disabled());
    }
}

/// Check library names why it is disabled, and remains enabled for read-only or failed registered folders.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn check_library_disabled_reasons_match_folder_availability() {
    let mut h = fixture(1800.);
    let empty = tempfile::tempdir().unwrap();
    let ctx = h.ctx.clone();
    let generation = h.state().session.libraries().generation();
    h.state_mut().library_sources.load_path("empty-folder".into(), empty.path().to_str().unwrap().into(), &ctx, generation).unwrap();
    let start = std::time::Instant::now();
    while h.state().library_sources.busy() {
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.run();
    }
    let folder_only = "Check library: Only libraries added from a folder can be checked";
    let enabled = "Check the selected native folder for duplicate pads and package-map findings";
    click(&mut h, "empty-folder");
    assert!(h.get_by_label(folder_only).accesskit_node().is_disabled());
    h.state_mut().library_sources.registered.push(crate::native_sources::Registration {
        source: "empty-folder".into(),
        path: empty.path().to_str().unwrap().into(),
        name: String::new(),
        writable: false,
    });
    h.run();
    assert!(!h.get_by_label(enabled).accesskit_node().is_disabled(), "failed registered folders stay checkable");

    click(&mut h, "Native Parts Demo");
    assert!(h.get_by_label(folder_only).accesskit_node().is_disabled());
    h.state_mut().library_sources.registered.push(crate::native_sources::Registration {
        source: "example-parts".into(),
        path: empty.path().to_str().unwrap().into(),
        name: String::new(),
        writable: false,
    });
    h.run();
    assert!(!h.get_by_label(enabled).accesskit_node().is_disabled(), "read-only registered folders stay checkable");

    click(&mut h, "Built-in");
    click(&mut h, "Basic components");
    assert!(h.get_by_label(folder_only).accesskit_node().is_disabled());

    click(&mut h, "Native Parts Demo");
    let generation = h.state().session.libraries().generation();
    let _held = h.state_mut().library_sources.hold_refresh_for_test("example-parts", generation);
    h.run();
    assert!(h.get_by_label("Check library: Wait for the current library operation to finish").accesskit_node().is_disabled());
}

/// The review is keyboard operable: Space selects, Tab moves to Preview and Apply, Enter acts.
#[test]
fn adoption_review_is_keyboard_operable() {
    let (mut h, label, _) = adoption_review(true);
    h.get_by_label(&label).focus();
    h.run();
    h.key_press(egui::Key::Space);
    h.run();
    assert_eq!(h.get_by_label(&label).accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    h.key_press(egui::Key::Tab);
    h.run();
    assert!(h.get_by_label("Preview selected updates").is_focused());
    h.key_press(egui::Key::Enter);
    h.run();
    wait_for_adoption_ui(&mut h, "Review selected updates");
    // The interim preparation view removes the controls from the focus chain.
    h.get_by_label("Preview selected updates").focus();
    h.run();
    h.key_press(egui::Key::Tab);
    h.run();
    assert!(h.get_by_label("Apply reviewed updates").is_focused());
    h.key_press(egui::Key::Enter);
    h.run();
    wait_for_adoption_ui(&mut h, "Library revisions adopted");
    assert_eq!(h.state().session.project().unwrap().components().next().unwrap().definition.revision(), 2);
}

/// The ribbon's Libraries → Updates opens the same review from a schematic.
#[test]
fn ribbon_updates_opens_the_adoption_review() {
    let mut h = crate::tests::harness();
    h.set_size(egui::vec2(1800., 900.));
    h.state_mut().run("project.new", &json!({}));
    let (label, _) = place_reviewable_symbol(h.state_mut(), true);
    h.run();
    let before = h.state().session.snapshot().unwrap();
    click(&mut h, "Libraries");
    click(&mut h, "Review newer library revisions of placed parts");
    wait_for_adoption_ui(&mut h, "Available library revisions");
    h.get_by_label(&label);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// The desktop panel commits one edit and exposes the real project Undo action.
#[test]
fn review_library_updates_through_the_desktop_panel() {
    let mut h = adoption_fixture();
    let before = h.state().session.snapshot().unwrap();
    click(&mut h, "Apply reviewed updates");
    wait_for_adoption_ui(&mut h, "Library revisions adopted");
    assert_eq!(h.state().session.project().unwrap().components().next().unwrap().definition.revision(), 2);
    click(&mut h, "Undo adoption");
    h.get_by_label("Review library updates");
    assert!(h.query_by_label("Library revisions adopted").is_none());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// A later local edit keeps the revision, so Undo adoption waits until that edit is undone
/// and then undoes the adoption rather than the newer edit.
#[test]
fn undo_adoption_never_undoes_a_later_local_edit() {
    let mut h = adoption_fixture();
    click(&mut h, "Apply reviewed updates");
    wait_for_adoption_ui(&mut h, "Library revisions adopted");
    let adopted = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    // A personal color change records this kind of entry without changing the revision.
    h.state_mut().session.record_local_edit("later local edit");
    h.run();
    assert_eq!(h.state().session.revision(), revision);
    h.get_by_label("Library revisions adopted");
    assert!(h.query_by_label("Undo adoption").is_none());
    h.get_by_label("Undo the later edits first to undo this adoption.");
    h.state_mut().run("edit.undo", &Value::Null);
    h.run();
    assert!(Arc::ptr_eq(&adopted, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.project().unwrap().components().next().unwrap().definition.revision(), 2);
    click(&mut h, "Undo adoption");
    h.get_by_label("Review library updates");
    assert_eq!(h.state().session.project().unwrap().components().next().unwrap().definition.revision(), 1);
}

/// A pending refresh hides GUI Apply and rejects an otherwise valid live Apply without edits.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pending_refresh_interlocks_desktop_and_live_adoption() {
    let mut h = adoption_fixture();
    let before = h.state().session.snapshot().unwrap();
    let instance = before.components().next().unwrap().id();
    let session = &mut h.state_mut().session;
    let revision = session.revision();
    let preview = session.execute(sources::PREVIEW_ADOPTION, &json!({"instances":[instance],"expected_revision":revision})).unwrap();
    let generation = session.libraries().generation();
    let finish = h.state_mut().library_sources.hold_refresh_for_test("review-demo", generation);
    h.run();
    h.get_by_label("Finish the current library folder operation before reviewing or adopting revisions");
    assert!(h.query_by_label("Apply reviewed updates").is_none());
    let ctx = h.ctx.clone();
    let mut editor = crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx };
    let request = json!({"method":"engine.execute","params":{"command":sources::APPLY_ADOPTION,
        "params":{"instances":[instance],"expected_revision":revision,"preview":preview["preview"]},"inspect":false}});
    let error = pcbcraft_mcp::live::call_editor(&mut editor, &request).unwrap_err();
    assert!(error.message().contains("current library folder operation"));
    assert_eq!(h.state().session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    finish();
    h.run();
    // The generation did not change on cancellation; obtain fresh confirmation then apply.
    click(&mut h, "Preview selected updates");
    wait_for_adoption_ui(&mut h, "Review selected updates");
    click(&mut h, "Apply reviewed updates");
    wait_for_adoption_ui(&mut h, "Library revisions adopted");
}

/// The browser uses the actual frame adapter: a second pass cannot resume a large job.
#[test]
fn browser_adoption_yields_between_frames_at_the_selection_limit() {
    let mut session = pcbcraft_engine::Session::default();
    let initial = session.inspect();
    let instances: Vec<_> = (1..=4096).map(|id| format!("component-{id}")).collect();
    let params = json!({"instances":instances,"expected_revision":session.revision()});
    let job = session.prepare_library_adoption(sources::PREVIEW_ADOPTION, params.clone()).unwrap();
    let mut pending = crate::adoption_work::BrowserPreparation::start(0, job);
    assert!(pending.poll(0).is_none());
    const YIELDING_FRAMES: u64 = (4096 / sources::WORK_BUDGET) as u64;
    for frame in 1..=YIELDING_FRAMES {
        for _ in 0..3 {
            assert!(pending.poll(frame).is_none(), "unexpected result in frame {frame}");
        }
    }
    assert!(matches!(pending.poll(YIELDING_FRAMES + 1), Some(Err(pcbcraft_engine::CommandError::Unavailable(_)))));
    assert!(matches!(session.execute(sources::PREVIEW_ADOPTION, &params), Err(pcbcraft_engine::CommandError::Unavailable(_))));
    assert_eq!(session.inspect(), initial);
}

/// A worker reaches a barrier while the editor remains free to hide and restore the pane.
/// The two history markers detect a publication or loss of undo/redo across Home and Back.
#[test]
fn home_drops_pending_library_apply_without_publishing_on_back() {
    use std::{
        sync::{atomic::Ordering, mpsc},
        time::Duration,
    };
    let mut h = adoption_fixture();
    let editor_thread = std::thread::current().id();
    let (entered, worker) = mpsc::sync_channel(1);
    let (resume, released) = mpsc::sync_channel(1);
    let (observed, canceled) = mpsc::sync_channel(1);
    crate::adoption_work::on_next_start(Box::new(move |signal| {
        entered.send(std::thread::current().id()).unwrap();
        released.recv_timeout(Duration::from_secs(5)).unwrap();
        observed.send(signal.load(Ordering::Relaxed)).unwrap();
    }));
    let session = &mut h.state_mut().session;
    let before = session.snapshot().unwrap();
    session.record_local_edit("before Home undo");
    session.record_local_edit("before Home redo");
    session.apply("edit.undo", &Value::Null).unwrap();
    let _ = session.take_local_history_step();
    let state = session.inspect();
    click(&mut h, "Apply reviewed updates");
    assert_ne!(worker.recv_timeout(Duration::from_secs(5)).unwrap(), editor_thread);
    assert_eq!(h.state().session.inspect(), state);
    click(&mut h, "Home");
    assert!(h.state().home);
    resume.send(()).unwrap();
    assert!(canceled.recv_timeout(Duration::from_secs(5)).unwrap());
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(!h.state().home);
    h.get_by_label("Apply reviewed updates");
    assert!(h.query_by_label("Preparing library adoption…").is_none());
    assert!(h.query_by_label("Library revisions adopted").is_none());
    let session = &mut h.state_mut().session;
    assert_eq!(session.inspect(), state);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    for (command, marker) in [("edit.redo", "before Home redo"), ("edit.undo", "before Home redo"), ("edit.undo", "before Home undo")] {
        session.apply(command, &Value::Null).unwrap();
        assert_eq!(session.take_local_history_step().unwrap().edit.downcast_ref::<&str>(), Some(&marker));
    }
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// An Undo through live control invalidates the originating pane's now-historical result.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn external_undo_clears_the_desktop_adoption_result() {
    let mut h = adoption_fixture();
    click(&mut h, "Apply reviewed updates");
    wait_for_adoption_ui(&mut h, "Library revisions adopted");
    let ctx = h.ctx.clone();
    let mut editor = crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx };
    let request = json!({"method":"engine.execute","params":{"command":"edit.undo","params":{},"inspect":false}});
    pcbcraft_mcp::live::call_editor(&mut editor, &request).unwrap();
    h.run();
    assert!(h.query_by_label("Library revisions adopted").is_none());
    assert!(h.query_by_label("Undo adoption").is_none());
    h.get_by_label("Review library updates");
    assert_eq!(h.state().session.project().unwrap().components().next().unwrap().definition.revision(), 1);
}

/// Expansion and selection are independent; nested and flat views address identical records.
#[test]
fn browse_select_expand_and_flat_view_preserve_project_state() {
    for width in [1800., 620.] {
        let mut h = fixture(width);
        h.state_mut().views.active.library.as_mut().unwrap().opened.insert("example-parts".into());
        h.run();
        let before = h.state().session.inspect();
        let project = h.state().session.snapshot().unwrap();
        click(&mut h, "Native Parts Demo");
        if width < 1050. {
            click(&mut h, "Browser");
        }
        click(&mut h, "Generic parts in Native Parts Demo");
        click(&mut h, "Generic part parts-demo/resistor r1");
        assert!(h.state().views.active.library.as_ref().unwrap().expanded.is_empty());
        click(&mut h, "Expand Generic resistor");
        click(&mut h, "Orderable part parts-demo/test-resistor-100m r1");
        let selected = h.state().views.active.library.as_ref().unwrap().selected.clone();
        if width < 1050. {
            click(&mut h, "Browser");
        }
        click(&mut h, "Orderable parts in Native Parts Demo");
        click(&mut h, "Orderable part parts-demo/test-resistor-100m r1");
        assert_eq!(h.state().views.active.library.as_ref().unwrap().selected, selected, "width={width}, state={:?}", h.state().views.active.library);
        assert_eq!(h.state().session.inspect(), before);
        assert!(Arc::ptr_eq(&project, &h.state().session.snapshot().unwrap()));
        if width < 1050. {
            click(&mut h, "Preview");
        }
        assert!(h.query_all_by_label("Illustrative Manufacturer").next().is_some());
        h.get_by_label("Specifications");
        h.get_by_label("Depends on");
    }
}

/// MCP layout operations support Library beside a definition editor without an open project.
#[test]
fn mcp_mixed_views_detach_and_source_protection() {
    let mut app = PcbApp::default();
    let ctx = egui::Context::default();
    app.run_window_command(&ctx, "app.set_workspace", &json!({"workspace":"library"})).unwrap();
    assert_eq!(app.workspace_key(), "library");
    assert!(app.views.active.target().is_none());
    assert!(app.views.active.input(&app.session).is_none());
    let root = app.views.active.id();
    app.run_window_command(&ctx, "view.open_beside", &json!({"view":root.0})).unwrap();
    assert!(app.views.is_split());
    let other = app.views.hosts[&app.views.main].layout.views().into_iter().find(|id| *id != root).unwrap();
    assert!(app.views.view(other).unwrap().library.is_some());
    app.run_window_command(&ctx, "app.set_workspace", &json!({"view":other.0,"workspace":"symbol_editor"})).unwrap();
    assert!(app.views.view(other).unwrap().definition.is_some());
    assert!(app.views.view(root).unwrap().library.is_some());
    let chips = app.view_chips();
    assert_eq!(chips.len(), 2);
    assert!(chips.iter().any(|chip| chip.id == root.0 && chip.title == "Parts Library"));
    assert!(chips.iter().any(|chip| chip.id == other.0 && chip.active));
    app.run_window_command(&ctx, "view.detach", &json!({"view":root.0})).unwrap();
    assert_ne!(app.views.owner(root).unwrap(), app.views.main);
    app.run_window_command(&ctx, "view.dock", &json!({"view":root.0})).unwrap();
    assert_eq!(app.views.owner(root), Some(app.views.main));
    let source =
        app.session.libraries().inspect().as_array().unwrap().iter().find(|s| s["builtin"] == true).unwrap()["source"].as_str().unwrap().to_owned();
    for action in ["remove", "delete", "refresh", "relocate"] {
        assert!(app.run_window_command(&ctx, "app.library_source", &json!({"view":root.0,"source":source,"action":action})).is_err());
    }
    let inspect = crate::window_commands::inspect_editor(&app);
    assert!(inspect["views"].as_array().unwrap().iter().any(|v| v["workspace"] == "library"));
    assert!(app.session.project().is_none());
    app.run_window_command(&ctx, "view.set_panel_position", &json!({"view":root.0,"panel":"preview","position":"floating","width":640,"height":600}))
        .unwrap();
    assert_eq!(app.views.view(root).unwrap().panels[crate::workspace_panels::PROPERTIES].saved_state().size, Some([640., 600.]));
    assert!(app.run_window_command(&ctx, "view.set_panel_position", &json!({"view":root.0,"panel":"selection_filters","position":"left"})).is_err());
}

/// Failed browsing validates before changing pane state, and sibling views retain independent queries.
#[test]
fn mcp_browse_is_pane_local_and_rejects_missing_items_atomically() {
    let mut h = fixture(1800.);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let root = app.views.active.id();
    let other = app.views.open_beside(root).unwrap();
    let before = app.session.inspect();
    app.run_window_command(&ctx, "app.library_browse", &json!({"view":root.0,"source":"example-parts","type":3,"item":"resistor","query":"res"}))
        .unwrap();
    let state = app.views.view(root).unwrap().library.as_ref().unwrap().inspect();
    assert_ne!(app.views.view(other).unwrap().library.as_ref().unwrap().inspect(), state);
    assert!(
        app.run_window_command(&ctx, "app.library_browse", &json!({"view":root.0,"source":"example-parts","type":3,"item":"missing","query":"bad"}))
            .is_err()
    );
    assert_eq!(app.views.view(root).unwrap().library.as_ref().unwrap().inspect(), state);
    assert_eq!(app.session.inspect(), before);
}

/// All resolves actual items with or without an explicit Type, while a specific
/// incompatible Type still refuses without changing the pane or project.
#[test]
fn review_all_type_resolves_items() {
    let mut h = fixture(1800.);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let before = app.session.inspect();
    let view = app.views.active.id().0;
    for request in [
        json!({"view":view,"source":"example-parts","item":"resistor-0603"}),
        json!({"view":view,"source":"example-parts","type":0,"item":"test-resistor-100m"}),
    ] {
        app.run_window_command(&ctx, "app.library_browse", &request).unwrap();
        assert_eq!(app.views.active.library.as_ref().unwrap().selected.as_ref().unwrap().id, request["item"]);
    }
    let state = app.views.active.library.as_ref().unwrap().inspect();
    assert!(app.run_window_command(&ctx, "app.library_browse", &json!({"view":view,"type":1,"item":"resistor-0603"})).is_err());
    assert_eq!(app.views.active.library.as_ref().unwrap().inspect(), state);
    assert_eq!(app.session.inspect(), before);
}

/// An orderable record previews its chosen package even when another sorts first;
/// generic browsing keeps its first-package default and missing choices stay explicit.
#[test]
fn review_orderable_preview_uses_selected_package() {
    let mut documents = sources::Documents::from([
        ("library.json".into(), include_str!("../../../../examples/native-parts/library.json").into()),
        ("symbols/resistor.json".into(), include_str!("../../../../examples/native-parts/symbols/resistor.json").into()),
        ("categories/resistor.json".into(), include_str!("../../../../examples/native-parts/categories/resistor.json").into()),
        ("footprints/resistor.json".into(), include_str!("../../../../examples/native-parts/footprints/resistor-0603.json").into()),
    ]);
    let mut part: Value = serde_json::from_str(include_str!("../../../../examples/native-parts/parts/resistor.json")).unwrap();
    let mut package = part["packages"]["0603"].clone();
    package["name"] = json!("Chosen package");
    part["packages"]["zz-selected"] = package;
    documents.insert("parts/resistor.json".into(), part.to_string());
    let mut record: Value =
        serde_json::from_str(include_str!("../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")).unwrap();
    record["package"] = json!("zz-selected");
    documents.insert("manufacturer-parts/resistor.json".into(), record.to_string());
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    app.session.install_library_source("packages", Arc::new(sources::NativeSource::load(&documents).unwrap())).unwrap();
    app.place_library_workspace(&egui::Context::default(), Placement::Here).unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1800., 950.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let before = h.state().session.inspect();
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut()
        .run_window_command(&ctx, "app.library_browse", &json!({"view":view,"source":"packages","type":4,"item":"test-resistor-100m"}))
        .unwrap();
    h.run();
    // One label is package metadata; the second is the footprint preview caption.
    assert_eq!(h.query_all_by_label("Chosen package").count(), 2);
    h.state_mut().run_window_command(&ctx, "app.library_browse", &json!({"view":view,"type":3,"item":"resistor"})).unwrap();
    h.run();
    assert_eq!(h.query_all_by_label("Chosen package").count(), 1);
    let part = h.state().session.libraries().source_items("packages").iter().find_map(|item| item.part()).unwrap();
    let mut state = State::default();
    let mut missing = Harness::builder().with_size(egui::vec2(1000., 900.)).build_ui(|ui| {
        h.state().generic_preview(ui, &part, Some("missing"), &mut Vec::new(), &mut state);
    });
    missing.run();
    missing.get_by_label("Package missing is unavailable");
    assert_eq!(h.state().session.inspect(), before);
}

/// Reuse the native-parts example with engine-encoded format-5 metadata instead of editing
/// JSON text by hand, so browser and preview see a real validated part record.
#[allow(clippy::unwrap_used, clippy::expect_used)]
fn metadata_documents() -> sources::Documents {
    let mut documents = sources::Documents::from([
        ("library.json".into(), include_str!("../../../../examples/native-parts/library.json").into()),
        ("symbols/resistor.json".into(), include_str!("../../../../examples/native-parts/symbols/resistor.json").into()),
        ("categories/resistor.json".into(), include_str!("../../../../examples/native-parts/categories/resistor.json").into()),
        ("footprints/resistor.json".into(), include_str!("../../../../examples/native-parts/footprints/resistor-0603.json").into()),
    ]);
    let mut part: PartDefinition =
        serde_json::from_str(include_str!("../../../../examples/native-parts/parts/resistor.json")).expect("example part fixture");
    part.format = pcbcraft_engine::library::parts::METADATA_PART_FORMAT.into();
    part.description = Some("Low ESR ceramic resistor".into());
    part.keywords = vec!["low-esr".into(), "ceramic".into()];
    part.links = vec![PartLink { label: "Datasheet".into(), url: "https://example.com/resistor.pdf".into() }];
    documents.insert("parts/resistor.json".into(), part.encode().expect("valid metadata part"));
    documents
}

/// The preview shows authored metadata with labeled links, and the browse filter uses the
/// engine's search text while deliberately ignoring link labels and URLs.
#[test]
fn part_metadata_preview_and_browse_filter_use_engine_search_text() {
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    let source = Arc::new(sources::NativeSource::load(&metadata_documents()).unwrap());
    assert!(source.problems().is_empty(), "{:?}", source.problems());
    app.session.install_library_source("metadata-parts", source).unwrap();
    app.place_library_workspace(&egui::Context::default(), Placement::Here).unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1800., 950.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "app.library_browse", &json!({"view":view,"source":"metadata-parts","type":3,"item":"resistor"})).unwrap();
    h.run();
    h.get_by_label("Low ESR ceramic resistor");
    h.get_by_label("low-esr, ceramic");
    h.get_by_label("https://example.com/resistor.pdf");

    let row = "Generic part parts-demo/resistor r1";
    let state = h.state_mut().views.active.library.as_mut().unwrap();
    state.query = "low-esr".into();
    h.run();
    assert!(h.query_all_by_label(row).next().is_some());
    let state = h.state_mut().views.active.library.as_mut().unwrap();
    state.query = "ceramic resistor".into();
    h.run();
    assert!(h.query_all_by_label(row).next().is_some());
    let state = h.state_mut().views.active.library.as_mut().unwrap();
    state.query = "example.com".into();
    h.run();
    assert!(h.query_all_by_label(row).next().is_none());
}

/// Invalid native files and quarantined revisions remain visible beside the selected source.
#[test]
fn source_diagnostics_and_browser_collapse_use_real_source_state() {
    let mut h = fixture(1800.);
    let documents = sources::Documents::from([
        (
            "library.json".into(),
            json!({"format":"pcbcraft-library/1","id":"test-diag","name":"Diagnostic fixture","license":"MIT OR Apache-2.0"}).to_string(),
        ),
        ("symbols/resistor.json".into(), include_str!("../../../../libraries/basic-components/symbols/resistor.json").into()),
        ("symbols/bad.json".into(), "invalid native fixture".into()),
    ]);
    let source = Arc::new(sources::NativeSource::load(&documents).unwrap());
    h.state_mut().session.install_library_source("diag", source).unwrap();
    let mut other = documents.clone();
    let mut symbol: Value = serde_json::from_str(&other["symbols/resistor.json"]).unwrap();
    symbol["name"] = json!("Conflicting resistor");
    other.insert("symbols/resistor.json".into(), symbol.to_string());
    other.insert(
        "library.json".into(),
        json!({"format":"pcbcraft-library/1","id":"test-diag","name":"Conflicting fixture","license":"MIT OR Apache-2.0"}).to_string(),
    );
    h.state_mut().session.install_library_source("conflict", Arc::new(sources::NativeSource::load(&other).unwrap())).unwrap();
    h.run();
    click(&mut h, "Diagnostic fixture");
    let data = h.state().session.libraries().inspect();
    let problems = data.as_array().unwrap().iter().find(|s| s["source"] == "diag").unwrap()["problems"].as_array().unwrap();
    assert!(problems.iter().any(|p| p.as_str().unwrap().contains("bad.json")));
    assert!(problems.iter().any(|p| p.as_str().unwrap().contains("conflicting")));
    for problem in problems {
        h.get_by_label(problem.as_str().unwrap());
    }
    click(&mut h, "Collapse Browser");
    assert!(h.state().views.active.library.as_ref().unwrap().browser.collapsed);
    click(&mut h, "Expand Browser");
    assert!(!h.state().views.active.library.as_ref().unwrap().browser.collapsed);
}

/// A short empty preview still owns a full-height column, and a live header drag
/// survives frames, cancellation, floating movement and both docking targets.
#[test]
fn preview_reserves_space_and_preserves_live_drag() {
    use crate::workspace_panels::PROPERTIES;
    use pcbcraft_chrome::workspace::panels::Position;
    let mut h = fixture(1800.);
    let before = h.state().session.inspect();
    let header = h.get_by_label("Move Preview").rect();
    let table_end = h.get_by_label("Rev").rect();
    assert!(table_end.right() < header.left(), "docked Preview must not cover the table");
    let mut pending: Vec<_> = h.output().shapes.iter().map(|s| &s.shape).collect();
    let mut frames = Vec::new();
    while let Some(shape) = pending.pop() {
        match shape {
            egui::Shape::Vec(shapes) => pending.extend(shapes),
            egui::Shape::Rect(r) if r.rect.height() > 600. && r.rect.width() < 500. => frames.push(r.rect),
            _ => {}
        }
    }
    let preview_frame = *frames.iter().find(|r| r.contains_rect(header)).expect("empty Preview must retain its full dock height");
    let browser_frame = frames.iter().find(|r| r.width() > 220. && r.width() < 240.).unwrap();
    assert!((preview_frame.top() - browser_frame.top()).abs() < 1.0, "{preview_frame:?}, {browser_frame:?}");
    assert!((preview_frame.bottom() - browser_frame.bottom()).abs() < 1.0, "{preview_frame:?}, {browser_frame:?}");
    let center = egui::pos2(900., 420.);
    h.drag_at(header.center());
    h.run();
    h.hover_at(center);
    h.run();
    assert_eq!(h.state().views.active.panels[PROPERTIES].position(), Position::Floating);
    let first = h.get_by_label("Move Preview").rect();
    h.hover_at(center + egui::vec2(60., 40.));
    h.run();
    let moved = h.get_by_label("Move Preview").rect();
    assert!((moved.min - first.min - egui::vec2(60., 40.)).length() < 1.0, "drag must continue across frames");
    h.key_press(egui::Key::Escape);
    h.run();
    h.drop_at(center);
    h.run();
    assert_eq!(h.state().views.active.panels[PROPERTIES].position(), Position::Right);
    for (at, position) in [(center, Position::Floating), (egui::pos2(20., 420.), Position::Left), (egui::pos2(1780., 420.), Position::Right)] {
        let from = h.get_by_label("Move Preview").rect().center();
        h.drag_at(from);
        h.run();
        h.hover_at(at);
        h.run();
        h.drop_at(at);
        h.run();
        assert_eq!(h.state().views.active.panels[PROPERTIES].position(), position);
        if position == Position::Right {
            assert!(h.get_by_label("Rev").rect().right() < h.get_by_label("Move Preview").rect().left());
        }
    }
    assert_eq!(h.state().session.inspect(), before);
}

/// Library content cannot paint over the shared pane tab, even though its background
/// fills the pane. With the library open in both halves of a split, no rectangle filled with the
/// workspace backdrop and narrower than the window (a docked card's frame, not the full-window
/// fill) may cover the centre of either pane's tab header. Closing one pane uses the same host
/// action as schematic/PCB panes and leaves the view unsplit.
#[test]
fn split_library_keeps_shared_headers_visible_and_usable() {
    let mut h = fixture(1800.);
    let id = h.state().views.active.id();
    h.state_mut().views.open_beside(id).unwrap();
    h.run();
    crate::tests::hover_focused_header(&mut h);
    let headers: Vec<_> = h.query_all_by_label("Close view Parts Library").map(|n| n.rect()).collect();
    assert_eq!(headers.len(), 2);
    for header in headers {
        for s in &h.output().shapes {
            if let egui::Shape::Rect(r) = &s.shape {
                assert!(
                    !(r.fill == pcbcraft_chrome::Tokens::get().backdrop
                        && r.rect.width() < 1000.
                        && r.rect.intersect(s.clip_rect).contains(header.center())),
                    "workspace fill covers tab"
                );
            }
        }
    }
    h.get_all_by_label("Close view Parts Library").next().unwrap().click();
    h.run();
    assert!(!h.state().views.is_split());
}

/// Source acquisition is an anchored Craft menu with full-width rows for native folders and
/// bundles only; Git connections live under **Add connection +** with no disabled placeholders.
#[test]
fn add_library_uses_standard_menu_rows_and_dismissal() {
    let mut h = fixture(1800.);
    let trigger = h.get_by_label("Add library").rect();
    click(&mut h, "Add library");
    assert!(matches!(h.state().dialog, Dialog::None));
    let folder = h.get_by_label("Choose folder…").rect();
    let bundle = h.get_by_label("Choose bundle…").rect();
    assert!(folder.width() > 200. && (folder.width() - bundle.width()).abs() < 1., "folder={folder:?}, bundle={bundle:?}");
    assert!(folder.top() >= trigger.bottom() - 1.);
    assert!((folder.left() - bundle.left()).abs() < 1.);
    assert!(h.query_by_label("Connect Git…").is_none(), "Git moved out of Add library");
    assert!(h.query_by_label("Git").is_none(), "Git moved out of Add library");
    assert!(h.query_by_label("Connect remote catalog…").is_none(), "no disabled placeholder rows");
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(h.query_by_label("Choose folder…").is_none());
    assert!(!h.state().library_sources.busy());
    // The caption and command fallback follow the same row style and Escape behavior.
    // This path is the `add_library` dialog that inspection reports. It is an action menu, so
    // it names no dismiss target: Escape closes it and leaves the project as it was (#797).
    let (revision, project) = (h.state().session.revision(), h.state().session.inspect());
    click(&mut h, "Sources menu");
    h.get_all_by_label("Add library").last().unwrap().click();
    h.run();
    h.get_by_label("Choose folder…");
    assert!(h.query_by_label("Connect Git…").is_none());
    assert!(h.query_by_label("Connect remote catalog…").is_none());
    let report = h.state().dialog_report().expect("the menu is reported while open");
    assert_eq!((report.kind, report.dismiss.clone()), ("add_library", None));
    let refusal = crate::dialog_report::Blocker::Dialog(report).message("view.fit");
    assert!(refusal.contains("Press Escape to close the Add Library menu"), "{refusal}");
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().dialog_report().is_none());
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().session.inspect(), project);
}

/// **Add connection +** sits beside **Add library**, lists **Git** as the only available provider
/// with no disabled placeholders, previews a fixture Git repository before saving, and exposes the
/// saved connection in both the Library workspace and the Parts Catalog (#93).
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[allow(clippy::unwrap_used)]
fn add_connection_connects_git_library_for_workspace_and_parts_catalog() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    fn git(root: &std::path::Path, empty_config: &std::path::Path, args: &[&str], input: &str) -> String {
        let mut command = Command::new("git");
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().to_ascii_uppercase().starts_with("GIT_") {
                command.env_remove(key);
            }
        }
        let mut child = command
            .current_dir(root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_SYSTEM", empty_config)
            .env("GIT_CONFIG_GLOBAL", empty_config)
            .arg("-c")
            .arg(format!("core.excludesFile={}", empty_config.display()))
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "git {args:?} failed");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    let root = tempfile::tempdir().unwrap();
    let remote = root.path().join("upstream");
    let cache = root.path().join("snapshots");
    let empty_config = root.path().join("empty.gitconfig");
    std::fs::create_dir(&remote).unwrap();
    std::fs::write(&empty_config, "").unwrap();
    git(&remote, &empty_config, &["init", "--quiet", "--template="], "");
    let manifest = include_str!("../../../../examples/native-parts/library.json")
        .replace("\"parts-demo\"", "\"git-demo\"")
        .replace("\"Native Parts Demo\"", "\"Fixture Git Parts\"");
    let symbol = include_str!("../../../../examples/native-parts/symbols/resistor.json").replace("\"parts-demo\"", "\"git-demo\"");
    let footprint = include_str!("../../../../examples/native-parts/footprints/resistor-0603.json").replace("\"parts-demo\"", "\"git-demo\"");
    let category = include_str!("../../../../examples/native-parts/categories/resistor.json").replace("\"parts-demo\"", "\"git-demo\"");
    let part = include_str!("../../../../examples/native-parts/parts/resistor.json")
        .replace("\"parts-demo\"", "\"git-demo\"")
        .replace("\"Generic resistor\"", "\"Git fixture resistor\"");
    for (rel, text) in [
        ("library.json", manifest),
        ("symbols/resistor.json", symbol),
        ("footprints/resistor-0603.json", footprint),
        ("categories/resistor.json", category),
        ("parts/resistor.json", part),
    ] {
        let path = remote.join("native").join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    git(&remote, &empty_config, &["add", "native"], "");
    let tree = git(&remote, &empty_config, &["write-tree"], "");
    let author = "Fixture <fixture@example.invalid> 1700000000 +0000";
    let commit = git(
        &remote,
        &empty_config,
        &["hash-object", "-w", "-t", "commit", "--stdin"],
        &format!("tree {tree}\nauthor {author}\ncommitter {author}\n\nInitial fixture\n"),
    );
    git(&remote, &empty_config, &["update-ref", "refs/heads/stable", &commit], "");

    let mut h = fixture(1800.);
    h.state_mut().set_git_cache_lease(Some(crate::native_sources::git::CacheLease::open(cache.clone()).unwrap()));
    h.run();

    git(&remote, &empty_config, &["symbolic-ref", "HEAD", "refs/heads/stable"], "");
    // The ribbon shortcut remains beside Add library.
    let add_lib = h.get_by_label("Add library").rect();
    let add_conn = h.get_by_label("Add connection").rect();
    assert!(add_conn.left() >= add_lib.right() - 1., "add_lib={add_lib:?}, add_conn={add_conn:?}");

    // Add library no longer offers Git or disabled remote placeholders.
    click(&mut h, "Add library");
    assert!(h.query_by_label("Connect Git…").is_none());
    assert!(h.query_by_label("Connect remote catalog…").is_none());
    h.key_press(egui::Key::Escape);
    h.run();

    // Add connection + opens a provider choice with Git as the only provider.
    let before_buttons: BTreeSet<String> =
        h.get_all_by_role(egui::accesskit::Role::Button).filter_map(|node| node.accesskit_node().label()).collect();
    // The live-handle test exercises the Browser +; this path tests its ribbon shortcut.
    click(&mut h, "Add connection");
    let git_row = h.get_by_label("Git");
    assert!(!git_row.accesskit_node().is_disabled());
    assert!(h.query_by_label("Connect remote catalog…").is_none());
    let after_buttons: BTreeSet<String> = h.get_all_by_role(egui::accesskit::Role::Button).filter_map(|node| node.accesskit_node().label()).collect();
    let added: Vec<String> = after_buttons.difference(&before_buttons).cloned().collect();
    assert_eq!(added, vec!["Git".to_owned()], "Git must be the only provider in Add connection +");

    // Choosing Git opens the shared connection setup flow at the Git form.
    click(&mut h, "Git");
    assert!(matches!(h.state().dialog, Dialog::AddConnection(_)));
    let origin_text = remote.to_str().unwrap().to_owned();

    // Invalid input stays in the form with entries preserved.
    h.get_by_role_and_label(egui::Role::TextInput, "Repository URL or absolute path (no credentials)").focus();
    h.run();
    h.event(egui::Event::Text("https://user@example.invalid/repo".into()));
    h.run();
    click(&mut h, "Test & preview");
    let start = std::time::Instant::now();
    while h.query_by_label("Test & preview").is_none_or(|node| node.accesskit_node().is_disabled()) {
        assert!(start.elapsed().as_secs() < 10);
        h.step();
    }
    assert!(matches!(h.state().dialog, Dialog::AddConnection(_)));
    assert_eq!(
        h.get_by_role_and_label(egui::Role::TextInput, "Repository URL or absolute path (no credentials)").accesskit_node().value().as_deref(),
        Some("https://user@example.invalid/repo"),
        "validation error must keep the entered repository"
    );

    let set_field = |h: &mut Harness<'_, PcbApp>, label: &str, value: &str| {
        h.get_by_role_and_label(egui::Role::TextInput, label).focus();
        h.run();
        h.event(egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND });
        h.run();
        h.event(egui::Event::Text(value.to_owned()));
        h.run();
    };

    let test_and_wait = |h: &mut Harness<'_, PcbApp>| {
        h.get_by_label("Test & preview").click();
        let start = std::time::Instant::now();
        loop {
            h.step();
            if !h.state().library_sources.busy() && h.query_by_label("Connect").is_some() {
                break;
            }
            assert!(start.elapsed() < std::time::Duration::from_secs(10), "timed out waiting for Git preview");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        h.run();
    };

    // Test & preview resolves the fixture repo and shows pre-save details before saving.
    set_field(&mut h, "Repository URL or absolute path (no credentials)", &origin_text);
    assert!(h.query_by_label("Library subfolder (optional)").is_none());
    test_and_wait(&mut h);
    assert!(h.state().library_sources.registered.is_empty(), "preview must not save before confirmation");
    assert!(h.query_by_label("Fixture Git Parts (git-demo)").is_some());
    assert!(h.query_by_label(&origin_text).is_some());
    assert!(h.query_by_label(&commit).is_some());
    assert!(
        h.get_all_by_role(egui::accesskit::Role::Label)
            .filter_map(|node| node.accesskit_node().value().or_else(|| node.accesskit_node().label()))
            .any(|text| text.contains("Shared project files record this repository origin"))
    );

    // Back from preview returns to the form with entries preserved; Back from the form returns
    // to the shared provider choice with Git as the only provider.
    click(&mut h, "Back");
    assert_eq!(
        h.get_by_role_and_label(egui::Role::TextInput, "Repository URL or absolute path (no credentials)").accesskit_node().value().as_deref(),
        Some(origin_text.as_str()),
        "Back from preview must keep the entered repository"
    );
    click(&mut h, "Back");
    h.get_by_label("Git");
    assert!(h.query_by_label("Connect remote catalog…").is_none());
    click(&mut h, "Git");
    set_field(&mut h, "Repository URL or absolute path (no credentials)", &origin_text);
    click(&mut h, "Advanced");
    set_field(&mut h, "Branch (refs/heads/…) or tag (refs/tags/…)", "refs/heads/stable");
    set_field(&mut h, "Library subfolder (optional)", "native");
    test_and_wait(&mut h);

    // Cancelling leaves existing registrations and catalog unchanged.
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(h.state().library_sources.registered.is_empty());
    assert!(h.state().session.libraries().search("Git fixture resistor", Some(Kind::Part)).is_empty());

    // Connecting again and clicking Connect verifies the cache on a background worker and registers
    // the source in Library workspace and Parts Catalog.
    click(&mut h, "Add connection");
    click(&mut h, "Git");
    set_field(&mut h, "Repository URL or absolute path (no credentials)", &origin_text);
    test_and_wait(&mut h);
    h.get_by_label("Connect").click();
    let start = std::time::Instant::now();
    loop {
        h.step();
        if !h.state().library_sources.busy() && matches!(h.state().dialog, Dialog::None) {
            break;
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(10), "timed out waiting for Git save");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().library_sources.registered.len(), 1);

    // Library workspace shows the connected source, current revision, offline availability,
    // and Refresh / Disconnect actions.
    h.get_by_role_and_label(egui::Role::Button, "Fixture Git Parts");
    assert!(h.query_by_label(&format!("Revision {commit} (refs/heads/stable) · Available offline (cached)")).is_some());
    assert!(!h.get_by_label("Refresh Git connection").accesskit_node().is_disabled());
    assert!(!h.get_by_label("Disconnect Git connection").accesskit_node().is_disabled());

    // Local edits to the cache file fail Refresh verification: the in-memory catalog entry stays
    // loaded, and the header reports that its cache cannot reopen offline until re-verified.
    let cache_file = std::fs::read_dir(&cache)
        .unwrap()
        .flatten()
        .find(|entry| entry.file_name().to_str().is_some_and(|name| name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit())))
        .unwrap()
        .path();
    let original_cache = std::fs::read(&cache_file).unwrap();
    std::fs::write(&cache_file, "edited locally").unwrap();
    let run_refresh = |h: &mut Harness<'_, PcbApp>| {
        h.get_by_label("Refresh Git connection").click();
        let start = std::time::Instant::now();
        loop {
            h.step();
            if !h.state().library_sources.busy() {
                break;
            }
            assert!(start.elapsed() < std::time::Duration::from_secs(10), "timed out waiting for Git refresh");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        h.run();
    };
    run_refresh(&mut h);
    assert!(h.query_by_label(&format!("Revision {commit} (refs/heads/stable) · Loaded in memory; cache cannot reopen offline")).is_some());
    assert!(h.query_by_label(&format!("Revision {commit} (refs/heads/stable) · Available offline (cached)")).is_none());

    // Restoring the cache and Refreshing clears the unverified state, even if the remote is unreachable.
    std::fs::write(&cache_file, &original_cache).unwrap();
    let moved_remote = root.path().join("upstream-offline");
    std::fs::rename(&remote, &moved_remote).unwrap();
    run_refresh(&mut h);
    assert!(h.query_by_label(&format!("Revision {commit} (refs/heads/stable) · Available offline (cached)")).is_some());
    std::fs::rename(&moved_remote, &remote).unwrap();

    // Parts Catalog browses the exact same connected Git source.
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "app.set_workspace", &json!({"view":view,"workspace":"schematic"})).unwrap();
    h.run();
    h.key_press(egui::Key::A);
    h.run();
    h.get_by_role_and_label(egui::Role::Button, "Fixture Git Parts").click();
    h.run();
    h.get_by_label("Git fixture resistor");

    // Returning to Library workspace and disconnecting leaves the repository intact.
    h.state_mut().run_window_command(&ctx, "app.set_workspace", &json!({"view":view,"workspace":"library"})).unwrap();
    h.run();
    h.get_by_role_and_label(egui::Role::Button, "Fixture Git Parts").click();
    h.run();
    click(&mut h, "Disconnect Git connection");
    assert!(h.state().library_sources.registered.is_empty());
    assert!(h.state().session.libraries().search("Git fixture resistor", Some(Kind::Part)).is_empty());
    assert!(remote.join("native/library.json").is_file(), "disconnecting must leave the repository intact");
}

/// Saving a Git connection selects the new source in the initiating Library pane (even when a
/// different pane is active in the main host), and if that initiating pane closed before Save
/// completes, keeps the registration without changing another Library pane's selection.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[allow(clippy::unwrap_used)]
fn add_connection_selects_saved_source_in_initiating_library_pane_only() {
    use crate::native_sources::connection::{Preview, PreviewOutcome, Provider, SaveOutcome, Staged};

    let mut h = fixture(1800.);
    let ctx = h.ctx.clone();
    let main_view = h.state().views.active.id();
    let detached_view = h.state_mut().place_library_view(&ctx, main_view, Placement::Window).unwrap();
    let detached_host = h.state().views.owner(detached_view).unwrap();
    // Main window shows Schematic while the detached window shows Parts Library.
    h.state_mut().run_window_command(&ctx, "app.set_workspace", &json!({"view":main_view.0,"workspace":"schematic"})).unwrap();
    h.run();

    let docs = pcbcraft_engine::library::sources::Documents::from([
        (
            "library.json".into(),
            include_str!("../../../../examples/native-parts/library.json")
                .replace("\"parts-demo\"", "\"git-pane\"")
                .replace("\"Native Parts Demo\"", "\"Pane Git Parts\""),
        ),
        (
            "symbols/resistor.json".into(),
            include_str!("../../../../examples/native-parts/symbols/resistor.json").replace("\"parts-demo\"", "\"git-pane\""),
        ),
    ]);
    let source = Arc::new(pcbcraft_engine::library::sources::NativeSource::load(&docs).unwrap());
    let locator = format!(
        "{}{}",
        crate::native_sources::git::PREFIX,
        json!({
            "selection": {"origin": "https://example.invalid/pane.git", "reference": "refs/heads/main", "folder": ""},
            "commit": "a".repeat(40),
            "object": "a".repeat(40),
            "digest": "b".repeat(64)
        })
    );
    let snapshot: pcbcraft_storage::library::git::Snapshot =
        serde_json::from_str(locator.strip_prefix(crate::native_sources::git::PREFIX).unwrap()).unwrap();

    // Case 1: Add connection opened while detached Library host is bound, then main host binding
    // is restored (as detached_editor does) before Save finishes.
    let main_host = h.state().views.main;
    h.state_mut().bind_editor_host(detached_host);
    h.state_mut().open_connection_flow(Some(Provider::Git));
    h.state_mut().bind_editor_host(main_host);
    let generation = h.state().session.libraries().generation();
    if let Dialog::AddConnection(flow) = &mut h.state_mut().dialog {
        assert_eq!(flow.view(), Some(detached_view));
        flow.on_preview_outcome(PreviewOutcome::Ready(Box::new(Preview {
            library_name: "Pane Git Parts".into(),
            library_id: "git-pane".into(),
            origin: "https://example.invalid/pane.git".into(),
            folder: String::new(),
            reference: "refs/heads/main".into(),
            revision: "a".repeat(40),
            item_count: 1,
            shared_origin_note: "",
            error: None,
            staged: Staged::Git(crate::native_sources::git::StagedConnection::for_test(
                snapshot.clone(),
                locator.clone(),
                "Pane Git Parts".into(),
                generation,
            )),
        })));
        flow.begin_save_for_test();
    } else {
        panic!("expected AddConnection dialog");
    }
    h.state_mut().finish_connection_save(
        &ctx,
        SaveOutcome::Ready { source_id: "git-pane-1".into(), source: source.clone(), locator: locator.clone(), generation },
    );
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().views.view(detached_view).and_then(|v| v.library.as_ref()).and_then(|s| s.source.as_deref()), Some("git-pane-1"));
    assert!(h.state().views.view(main_view).and_then(|v| v.library.as_ref()).is_none());

    // Case 2: Caption-menu route (Action::AddConnection) also captures the initiating detached
    // Library pane, and closing that pane before Save keeps the registration without changing
    // another open Library pane.
    let other_view = h.state_mut().place_library_view(&ctx, main_view, Placement::Beside).unwrap();
    h.state_mut().select_library_source(Some(other_view), "git-pane-1".into());
    h.state_mut().bind_editor_host(detached_host);
    h.state_mut().library_source_action(&ctx, Action::AddConnection, None, None).unwrap();
    h.state_mut().bind_editor_host(main_host);
    let generation = h.state().session.libraries().generation();
    if let Dialog::AddConnection(flow) = &mut h.state_mut().dialog {
        assert_eq!(flow.view(), Some(detached_view));
    } else {
        panic!("expected AddConnection dialog from Action::AddConnection");
    }
    // Close the initiating detached window before Save finishes.
    h.state_mut().close_editor_host(detached_host, &ctx);
    assert!(h.state().views.owner(detached_view).is_none());
    let mut flow = crate::native_sources::connection::Flow::for_provider(Provider::Git).with_view(detached_view);
    flow.on_preview_outcome(PreviewOutcome::Ready(Box::new(Preview {
        library_name: "Pane Git Parts".into(),
        library_id: "git-pane".into(),
        origin: "https://example.invalid/pane.git".into(),
        folder: String::new(),
        reference: "refs/heads/main".into(),
        revision: "a".repeat(40),
        item_count: 1,
        shared_origin_note: "",
        error: None,
        staged: Staged::Git(crate::native_sources::git::StagedConnection::for_test(snapshot, locator.clone(), "Pane Git Parts".into(), generation)),
    })));
    flow.begin_save_for_test();
    h.state_mut().dialog = Dialog::AddConnection(Box::new(flow));
    h.state_mut().finish_connection_save(&ctx, SaveOutcome::Ready { source_id: "git-pane-2".into(), source, locator, generation });
    assert!(h.state().library_sources.registered.iter().any(|r| r.source == "git-pane-2"));
    assert_eq!(
        h.state().views.view(other_view).and_then(|v| v.library.as_ref()).and_then(|s| s.source.as_deref()),
        Some("git-pane-1"),
        "closing the initiating pane must not alter another Library pane's selection"
    );
}

/// Read-only cameras own wheel and drag only over their canvas, remain independent,
/// and reset for another revision/item without touching the project or source records.
#[test]
fn geometry_navigation_is_independent_and_resets_on_selection() {
    let mut h = fixture(1800.);
    let ctx = h.ctx.clone();
    let id = h.state().views.active.id();
    h.state_mut().run_window_command(&ctx, "app.library_browse", &json!({"view":id.0,"source":"example-parts","type":3,"item":"resistor"})).unwrap();
    h.run();
    let before = h.state().session.inspect();
    for (label, symbol) in [("Symbol preview", true), ("Footprint preview", false)] {
        let initial = if symbol {
            h.state().views.active.library.as_ref().unwrap().symbol_camera.clone()
        } else {
            h.state().views.active.library.as_ref().unwrap().footprint_camera.clone()
        };
        click(&mut h, &format!("Zoom in {label}"));
        let zoomed = if symbol {
            h.state().views.active.library.as_ref().unwrap().symbol_camera.clone()
        } else {
            h.state().views.active.library.as_ref().unwrap().footprint_camera.clone()
        };
        assert_ne!(zoomed, initial);
        let canvas = h.get_by_label(label).rect();
        h.hover_at(canvas.center() + egui::vec2(15., 10.));
        h.run();
        h.event(egui::Event::MouseWheel {
            source: egui::MouseWheelSource::Unknown,
            phase: egui::TouchPhase::Move,
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0., 80.),
            modifiers: egui::Modifiers::NONE,
        });
        h.run();
        assert_eq!(h.get_by_label(label).rect(), canvas, "wheel over geometry must not scroll the inspector");
        let wheeled = if symbol {
            h.state().views.active.library.as_ref().unwrap().symbol_camera.clone()
        } else {
            h.state().views.active.library.as_ref().unwrap().footprint_camera.clone()
        };
        assert_ne!(wheeled, zoomed);
        h.drag_at(canvas.center());
        h.run();
        h.hover_at(canvas.center() + egui::vec2(35., 20.));
        h.run();
        h.drop_at(canvas.center() + egui::vec2(35., 20.));
        h.run();
        let panned = if symbol {
            h.state().views.active.library.as_ref().unwrap().symbol_camera.clone()
        } else {
            h.state().views.active.library.as_ref().unwrap().footprint_camera.clone()
        };
        assert_ne!(panned, wheeled);
        let state = h.state().views.active.library.as_ref().unwrap();
        assert_eq!(if symbol { &state.footprint_camera } else { &state.symbol_camera }, &crate::library_preview::Camera::default());
        click(&mut h, &format!("Fit {label}"));
        let state = h.state().views.active.library.as_ref().unwrap();
        assert_eq!(state.symbol_camera, crate::library_preview::Camera::default());
        assert_eq!(state.footprint_camera, crate::library_preview::Camera::default());
    }
    click(&mut h, "Zoom in Symbol preview");
    h.state_mut().run_window_command(&ctx, "app.library_browse", &json!({"view":id.0,"source":"example-parts","type":3,"item":"connector"})).unwrap();
    h.run();
    assert_eq!(h.state().views.active.library.as_ref().unwrap().symbol_camera, crate::library_preview::Camera::default());
    assert_eq!(h.state().session.inspect(), before);
}

/// Floating resizing uses shared edge sashes, supports keyboard adjustment and
/// Escape, and retains sizes through docking and local layout serialization.
#[test]
fn floating_preview_resizes_expands_and_restores() {
    use crate::workspace_panels::PROPERTIES;
    let mut h = fixture(1800.);
    let before = h.state().session.inspect();
    click(&mut h, "Preview position");
    click(&mut h, "Float");
    let left = h.get_by_label("Resize Preview width from left").rect();
    let old_right = h.get_by_label("Resize Preview width").rect().right();
    h.drag_at(left.center());
    h.run();
    h.hover_at(left.center() - egui::vec2(60., 0.));
    h.run();
    h.drop_at(left.center() - egui::vec2(60., 0.));
    h.run();
    assert!(h.state().views.active.panels[PROPERTIES].saved_state().size.unwrap()[0] > 480.);
    assert!((h.get_by_label("Resize Preview width").rect().right() - old_right).abs() < 1.0);
    let width = h.get_by_label("Resize Preview width").rect();
    h.drag_at(width.center());
    h.run();
    h.hover_at(width.center() - egui::vec2(140., 0.));
    h.run();
    h.drop_at(width.center() - egui::vec2(140., 0.));
    h.run();
    let size = h.state().views.active.panels[PROPERTIES].saved_state().size.unwrap();
    assert!(size[0] > 300. && size[0] < 400.);
    let height = h.get_by_label("Resize Preview height").rect();
    h.drag_at(height.center());
    h.run();
    h.hover_at(height.center() + egui::vec2(0., 90.));
    h.run();
    h.drop_at(height.center() + egui::vec2(0., 90.));
    h.run();
    let state = h.state().views.active.panels[PROPERTIES].saved_state();
    assert!(state.size.unwrap()[1] > 500.);
    let height = h.get_by_label("Resize Preview height").rect();
    h.drag_at(height.center());
    h.run();
    h.hover_at(height.center() + egui::vec2(0., 40.));
    h.run();
    h.key_press(egui::Key::Escape);
    h.run();
    h.drop_at(height.center());
    h.run();
    assert_eq!(h.state().views.active.panels[PROPERTIES].saved_state(), state);
    h.get_by_label("Resize Preview width").click();
    h.run();
    h.key_press(egui::Key::ArrowRight);
    h.run();
    assert!(h.state().views.active.panels[PROPERTIES].saved_state().size.unwrap()[0] > state.size.unwrap()[0]);
    let saved = h.state().views.active.panels[PROPERTIES].saved_state();
    let decoded: pcbcraft_chrome::workspace::panels::PanelState = serde_json::from_value(serde_json::to_value(saved).unwrap()).unwrap();
    assert!(decoded.valid());
    assert_eq!(decoded, saved);
    click(&mut h, "Preview position");
    click(&mut h, "Dock right");
    click(&mut h, "Preview position");
    click(&mut h, "Float");
    assert_eq!(h.state().views.active.panels[PROPERTIES].saved_state().size, saved.size);
    click(&mut h, "Preview position");
    click(&mut h, "Expand Preview");
    let expanded = h.state().views.active.panels[PROPERTIES].saved_state().size.unwrap();
    assert!(expanded[0] > 1700. && expanded[1] > 650.);
    assert!(h.get_by_label("Resize Preview width").rect().right() < 1800.);
    click(&mut h, "Preview position");
    click(&mut h, "Reset Preview size");
    assert!(h.state().views.active.panels[PROPERTIES].saved_state().size.is_none());
    assert_eq!(h.state().session.inspect(), before);
}

/// Left-sash arrows move that edge in the named direction while anchoring the right edge.
#[test]
fn review_left_sash_keyboard_direction() {
    let mut h = fixture(1800.);
    click(&mut h, "Preview position");
    click(&mut h, "Float");
    h.get_by_label("Resize Preview width from left").click();
    h.run();
    let left = h.get_by_label("Resize Preview width from left").rect().left();
    let right = h.get_by_label("Resize Preview width").rect().right();
    h.key_press(egui::Key::ArrowLeft);
    h.run();
    assert!(h.get_by_label("Resize Preview width from left").rect().left() < left);
    assert!((h.get_by_label("Resize Preview width").rect().right() - right).abs() < 1.);
    h.key_press(egui::Key::ArrowRight);
    h.run();
    assert!((h.get_by_label("Resize Preview width from left").rect().left() - left).abs() < 1.);
    assert!((h.get_by_label("Resize Preview width").rect().right() - right).abs() < 1.);
}

/// Existing local arrangements omit size; invalid dimensions must not grant a
/// floating card an unbounded or non-finite layout rectangle.
#[test]
fn panel_sizes_accept_old_layouts_and_reject_invalid_dimensions() {
    use pcbcraft_chrome::workspace::panels::PanelState;
    let old: PanelState = serde_json::from_value(json!({"position":"floating","at":[12,24]})).unwrap();
    assert!(old.valid());
    assert!(old.size.is_none());
    for size in [[-1., 100.], [100., 0.], [f32::INFINITY, 100.], [100., f32::NAN], [100_001., 100.]] {
        assert!(!PanelState { size: Some(size), ..old }.valid());
    }
}

/// Live clients address the same independent cameras and floating card state as GUI
/// controls. Invalid compound requests publish neither navigation nor browsing changes.
#[test]
fn preview_commands_share_state_and_reject_partial_updates() {
    let mut h = fixture(1800.);
    let ctx = h.ctx.clone();
    let id = h.state().views.active.id();
    let before = h.state().session.inspect();
    h.state_mut()
        .run_window_command(
            &ctx,
            "app.library_browse",
            &json!({"view":id.0,"source":"example-parts","type":3,"item":"resistor","preview":"symbol","zoom_percent":125}),
        )
        .unwrap();
    h.run();
    let state = h.state().views.active.library.as_ref().unwrap();
    assert_eq!(state.inspect()["previews"]["symbol"]["zoom_percent"], json!(125.0));
    assert_eq!(state.footprint_camera, crate::library_preview::Camera::default());
    let saved = state.inspect();
    for extra in [json!({"zoom_percent":0}), json!({"pan_x":10}), json!({"fit":true,"zoom_percent":125}), json!({"pan_x":100001,"pan_y":0})] {
        let mut request = json!({"view":id.0,"source":"example-parts","type":3,"item":"connector","query":"should not commit","preview":"symbol"});
        request.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        assert!(h.state_mut().run_window_command(&ctx, "app.library_browse", &request).is_err());
        assert_eq!(h.state().views.active.library.as_ref().unwrap().inspect(), saved);
    }
    h.state_mut().run_window_command(&ctx, "app.library_browse", &json!({"view":id.0,"preview":"symbol","pan_x":25,"pan_y":-10})).unwrap();
    h.run();
    assert_eq!(h.state().views.active.library.as_ref().unwrap().inspect()["previews"]["symbol"]["pan"], json!([25.0, -10.0]));
    click(&mut h, "Fit Symbol preview");
    assert_eq!(h.state().views.active.library.as_ref().unwrap().symbol_camera, crate::library_preview::Camera::default());
    h.state_mut()
        .run_window_command(
            &ctx,
            "view.set_panel_position",
            &json!({"view":id.0,"panel":"preview","position":"floating","x":100,"y":50,"width":620,"height":600}),
        )
        .unwrap();
    h.run();
    use crate::workspace_panels::PROPERTIES;
    let panel = h.state().views.active.panels[PROPERTIES].saved_state();
    assert_eq!(panel.size, Some([620., 600.]));
    assert!(
        h.state_mut()
            .run_window_command(
                &ctx,
                "view.set_panel_position",
                &json!({"view":id.0,"panel":"preview","position":"floating","width":-1,"height":500})
            )
            .is_err()
    );
    assert_eq!(h.state().views.active.panels[PROPERTIES].saved_state(), panel);
    assert_eq!(h.state().session.inspect(), before);
}

/// Workspace titles and picker order follow the host catalogue. Floating cards share a
/// width while adapting their heights to the ribbon; narrow chooser buttons share both dimensions.
#[test]
fn workspace_names_order_and_consistent_tile_widths() {
    let order: Vec<_> = crate::WORKSPACES.entries.iter().map(|e| (e.id, e.title)).collect();
    assert_eq!(&order[..3], &[("schematic", "Schematic"), ("board", "PCB Layout"), ("library", "Parts Library")]);
    for width in [1800., 620., 520.] {
        let mut h = fixture(width);
        let ctx = h.ctx.clone();
        let mut expected: Option<egui::Vec2> = None;
        for key in ["schematic", "board", "library", "symbol_editor", "footprint_editor", "manufacturing"] {
            h.state_mut().enter_workspace(&ctx, key, Placement::Here).unwrap();
            h.run();
            let tile = h.get_by_label("Choose workspace").rect();
            let size = tile.size();
            if key == "manufacturing" {
                let title = h
                    .output()
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) if text.galley.job.text == "Manufacturing" && tile.contains(text.pos) => Some(text),
                        _ => None,
                    })
                    .expect("the workspace tile paints its Manufacturing label");
                assert_eq!(title.galley.rows.len(), 1, "width={width}");
            }
            if let Some(expected) = expected {
                assert_eq!(size.x, expected.x, "{key}, width={width}");
                if width < 600. {
                    assert_eq!(size.y, expected.y, "compact {key}, width={width}");
                }
            } else {
                expected = Some(size);
            }
        }
        click(&mut h, "Choose workspace");
        assert!(h.get_by_label("PCB Layout").rect().top() < h.get_by_label("Parts Library").rect().top());
        assert!(h.get_by_label("Parts Library").rect().top() < h.get_by_label("Symbol Editor").rect().top());
    }
}

/// Compact panel style joins the library's Browser, Items and Preview columns to the window
/// edges and each other; Floating restores PCBcraft's card insets without changing the source.
#[test]
fn compact_panel_style_joins_library_columns() {
    use pcbcraft_chrome::workspace::PanelStyle;
    let mut h = fixture(1800.);
    let before = h.state().session.inspect();
    let rects = |h: &Harness<'_, PcbApp>| ["Built-in", "Collapse Browser", "Move Preview"].map(|label| h.get_by_label(label).rect());
    let [row, browser, preview] = rects(&h);
    h.state_mut().preferences.panel_style = PanelStyle::Compact;
    h.run();
    let [compact_row, compact_browser, compact_preview] = rects(&h);
    assert!(compact_row.left() < row.left() - 8.0, "the Browser meets the window edge: {row:?} {compact_row:?}");
    assert!(compact_browser.top() < browser.top() - 8.0, "the Browser meets the ribbon: {browser:?} {compact_browser:?}");
    assert!(compact_preview.top() < preview.top() - 4.0, "Preview meets the ribbon: {preview:?} {compact_preview:?}");
    assert!(compact_preview.right() > preview.right() + 4.0, "Preview meets the window edge: {preview:?} {compact_preview:?}");
    h.state_mut().preferences.panel_style = PanelStyle::Floating;
    h.run();
    assert_eq!(rects(&h), [row, browser, preview]);
    assert_eq!(h.state().session.inspect(), before);
}

/// Parts Library uses the shared project file lifecycle, including when no project is open.
#[test]
fn parts_library_file_menu_matches_the_project_state() {
    for project_open in [false, true] {
        let mut app = PcbApp::default();
        app.preferences.theme = if project_open { crate::ThemeChoice::Dark } else { crate::ThemeChoice::Light };
        if project_open {
            app.run("project.new", &json!({"name":"Catalog project"}));
        }
        app.place_library_workspace(&egui::Context::default(), Placement::Here).unwrap();
        let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_ui_state(|ui, app| app.frame(ui), app);
        h.run();
        h.get_by_label(if project_open { "Catalog project" } else { "Parts Library" });
        click(&mut h, "File");
        h.get_by_label("Open…");
        h.get_by_label("Preferences…");
        for label in ["Save As…", "Close Project"] {
            assert_eq!(h.get_by_label(label).accesskit_node().is_disabled(), !project_open, "{label}");
        }
        h.key_press(egui::Key::Escape);
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT), egui::Key::S);
        h.run();
        assert_eq!(matches!(h.state().dialog, Dialog::SaveEncoding), project_open);
    }
}

/// Collapsing a split layout that hides a library pane cancels its pending adoption immediately
/// and never publishes on restore, preserving snapshot, revision and Undo/Redo history.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn collapsing_split_pane_cancels_pending_library_apply_without_publishing_on_restore() {
    use std::{
        sync::{atomic::Ordering, mpsc},
        time::Duration,
    };

    let mut h = adoption_fixture();
    let ctx = h.ctx.clone();
    let lib_view = h.state().views.active.id();
    h.state_mut().split_editors(&ctx, true);
    let other = h.state().views.hosts[&h.state().views.main].layout.views().into_iter().find(|id| *id != lib_view).unwrap();
    h.state_mut().run_window_command(&ctx, "app.set_workspace", &json!({"view": other.0, "workspace": "schematic"})).unwrap();
    h.state_mut().finish_view_actions(&ctx);
    assert!(h.state().views.view(other).unwrap().library.is_none());
    h.state_mut().activate_editor(&ctx, lib_view);
    h.run();

    let editor_thread = std::thread::current().id();
    let (entered, worker) = mpsc::sync_channel(1);
    let (resume, released) = mpsc::sync_channel(1);
    let (observed, canceled) = mpsc::sync_channel(1);
    crate::adoption_work::on_next_start(Box::new(move |signal| {
        entered.send(std::thread::current().id()).unwrap();
        released.recv_timeout(Duration::from_secs(5)).unwrap();
        observed.send(signal.load(Ordering::Relaxed)).unwrap();
    }));

    let session = &mut h.state_mut().session;
    let before = session.snapshot().unwrap();
    session.record_local_edit("before split collapse undo");
    session.record_local_edit("before split collapse redo");
    session.apply("edit.undo", &Value::Null).unwrap();
    let _ = session.take_local_history_step();
    let state = session.inspect();

    click(&mut h, "Apply reviewed updates");
    assert_ne!(worker.recv_timeout(Duration::from_secs(5)).unwrap(), editor_thread);
    assert_eq!(h.state().session.inspect(), state);

    // Focus the sibling pane and collapse the split so the library pane is hidden.
    h.state_mut().activate_editor(&ctx, other);
    h.state_mut().split_editors(&ctx, false);
    h.run();
    resume.send(()).unwrap();
    assert!(canceled.recv_timeout(Duration::from_secs(5)).unwrap());

    // Restore the split layout: the canceled Apply must stay canceled and never publish.
    h.state_mut().split_editors(&ctx, true);
    h.run();
    h.get_by_label("Apply reviewed updates");
    assert!(h.query_by_label("Preparing library adoption…").is_none());
    assert!(h.query_by_label("Library revisions adopted").is_none());

    let session = &mut h.state_mut().session;
    assert_eq!(session.inspect(), state);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    for (command, marker) in
        [("edit.redo", "before split collapse redo"), ("edit.undo", "before split collapse redo"), ("edit.undo", "before split collapse undo")]
    {
        session.apply(command, &Value::Null).unwrap();
        assert_eq!(session.take_local_history_step().unwrap().edit.downcast_ref::<&str>(), Some(&marker));
    }
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));

    // A fresh Apply from the restored pane still commits cleanly.
    h.state_mut().activate_editor(&ctx, lib_view);
    h.run();
    click(&mut h, "Apply reviewed updates");
    wait_for_adoption_ui(&mut h, "Library revisions adopted");
    assert_eq!(h.state().session.project().unwrap().components().next().unwrap().definition.revision(), 2);
}

/// Reloading available revisions runs asynchronously off the UI thread and canceling mid-flight
/// preserves the already-loaded list, selection and filled preview without editing the project.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn reload_available_revisions_runs_asynchronously_and_can_be_canceled() {
    use std::{
        sync::{atomic::Ordering, mpsc},
        time::Duration,
    };

    let mut h = adoption_fixture();
    let editor_thread = std::thread::current().id();
    let (entered, worker) = mpsc::sync_channel(1);
    let (resume, released) = mpsc::sync_channel(1);
    let (observed, canceled) = mpsc::sync_channel(1);
    crate::adoption_work::on_next_start(Box::new(move |signal| {
        entered.send(std::thread::current().id()).unwrap();
        released.recv_timeout(Duration::from_secs(5)).unwrap();
        observed.send(signal.load(Ordering::Relaxed)).unwrap();
    }));

    let before = h.state().session.snapshot().unwrap();
    let state = h.state().session.inspect();
    h.get_by_label("Reload available revisions").click();
    h.step();
    assert_ne!(worker.recv_timeout(Duration::from_secs(5)).unwrap(), editor_thread);
    h.step();
    h.get_by_label("Loading available revisions…");
    h.get_by_label("Cancel preparation").click();
    h.step();
    resume.send(()).unwrap();
    assert!(canceled.recv_timeout(Duration::from_secs(5)).unwrap());
    h.run();

    // Canceling reload preserves the loaded list and previously confirmed preview.
    h.get_by_label("Available library revisions");
    h.get_by_label("Review selected updates");
    h.get_by_label("Apply reviewed updates");
    assert_eq!(h.state().session.inspect(), state);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    // A subsequent reload finishes cleanly.
    click(&mut h, "Reload available revisions");
    wait_for_adoption_ui(&mut h, "Available library revisions");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// The real desktop harness in browser-preparation mode drives cooperative Discovery (plus
/// mid-flight Cancel), Preview and Apply across multiple frames on a real open project.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn browser_editor_discovery_preview_and_apply_yield_across_frames_on_open_project() {
    use pcbcraft_engine::{authoring::publishing::new_library, library::parts::Reference, part_instances::PLACE_PART};

    let _browser = crate::adoption_work::force_browser_mode();
    let mut h = fixture(1800.);

    // Install a compact multi-package generic part whose cold validation and save check span
    // multiple WORK_BUDGET slices.
    let manifest = new_library("browser-coop", "Browser coop", "MIT OR Apache-2.0").unwrap();
    let terminals: Vec<Value> = (1..=64).map(|i| json!({"id": i.to_string(), "name": format!("P{i}"), "electrical_type": "passive"})).collect();
    let pins: Vec<Value> =
        (1..=64).map(|i| json!({"terminal": i.to_string(), "at_nm": [((i as i64) % 16) * 2_540_000, ((i as i64) / 16) * 2_540_000]})).collect();
    let points: Vec<Value> = (0..64).map(|i| json!([(i as i64) * 100_000, ((i % 7) as i64) * 100_000])).collect();
    let drawing: Vec<Value> = (0..64).map(|_| json!({"type":"polyline","points_nm":points})).collect();
    let symbol = json!({
        "format": pcbcraft_engine::library::SYMBOL_FORMAT_V6,
        "id": "wide-sym",
        "revision": 1,
        "name": "Wide symbol",
        "reference_prefix": "U",
        "default_value": "IC",
        "terminals": terminals,
        "units": [{"id": "a", "drawing": drawing, "pins": pins}]
    });
    let pads: Vec<Value> = (1..=64)
        .map(|i| {
            json!({
                "number": i.to_string(),
                "center": {"x_nm": (i as i64) * 1_000_000, "y_nm": 0},
                "width_nm": 400_000,
                "height_nm": 400_000,
                "rotation": 0,
                "shape": "circle",
                "copper": "component_side"
            })
        })
        .collect();
    let footprint = json!({
        "format": "pcbcraft-footprint/1",
        "library": "browser-coop",
        "id": "wide-fp",
        "revision": 1,
        "name": "Wide footprint",
        "license": "MIT OR Apache-2.0",
        "source": {"kind": "original", "reference": "Browser cooperative test", "locator": "synthetic"},
        "pads": pads,
        "graphics": [{"purpose": "courtyard", "center": {"x_nm": 32_000_000, "y_nm": 0}, "width_nm": 66_000_000, "height_nm": 2_000_000, "rotation": 0}]
    });
    let mapping: serde_json::Map<String, Value> = (1..=64).map(|i| (i.to_string(), json!([i.to_string()]))).collect();
    let packages: serde_json::Map<String, Value> = (0..64)
        .map(|pkg| {
            (
                format!("pkg-{pkg:03}"),
                json!({
                    "name": format!("Package {pkg}"),
                    "footprint": {"library": "browser-coop", "id": "wide-fp", "revision": 1},
                    "mapping": mapping
                }),
            )
        })
        .collect();
    let part_r1 = json!({
        "format": "pcbcraft-part/1",
        "library": "browser-coop",
        "id": "wide-part",
        "revision": 1,
        "name": "Wide generic part",
        "license": "MIT OR Apache-2.0",
        "source": {"kind": "original", "reference": "Browser cooperative test", "locator": "synthetic"},
        "symbol": {"library": "browser-coop", "id": "wide-sym", "revision": 1},
        "packages": packages
    });
    let mut part_r2 = part_r1.clone();
    part_r2["revision"] = json!(2);
    part_r2["name"] = json!("Wide generic part renamed");
    let mut docs = sources::Documents::from([
        ("library.json".into(), manifest),
        ("symbols/wide-sym.json".into(), symbol.to_string()),
        ("footprints/wide-fp.json".into(), footprint.to_string()),
        ("parts/wide-part-r1.json".into(), part_r1.to_string()),
    ]);
    h.state_mut().session.install_library_source("browser-coop", Arc::new(sources::NativeSource::load(&docs).unwrap())).unwrap();
    let r1_ref = Reference { library: "browser-coop".into(), id: "wide-part".into(), revision: 1 };
    let digest = sources::part_digest(h.state().session.libraries().resolve_part(&r1_ref).unwrap());
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            PLACE_PART,
            &json!({"library":"browser-coop","definition":"wide-part","definition_revision":1,"definition_digest":digest,
                "x_nm":0,"y_nm":0,"expected_revision":revision}),
        )
        .unwrap();
    docs.insert("parts/wide-part-r2.json".into(), part_r2.to_string());
    h.state_mut().session.install_library_source("browser-coop", Arc::new(sources::NativeSource::load(&docs).unwrap())).unwrap();
    h.run();

    let before = h.state().session.snapshot().unwrap();
    let instance = before.components().next().unwrap();
    let label = format!("{} ({})", instance.reference(), instance.id());

    // 1. Start Discovery in browser mode -> yields mid-flight -> Cancel returns cleanly to browser.
    h.get_by_label("Review library updates").click();
    h.step();
    h.step();
    h.get_by_label("Loading available revisions…");
    h.get_by_label("Cancel preparation").click();
    h.run();
    h.get_by_label("Review library updates");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    // 2. Fresh Discovery completes across multiple browser frames.
    h.get_by_label("Review library updates").click();
    h.step();
    let mut discover_frames = 0usize;
    while h.query_by_label("Available library revisions").is_none() {
        discover_frames += 1;
        assert!(discover_frames <= 64, "browser discovery did not complete");
        h.step();
    }
    assert!(discover_frames > 1, "expected multi-frame browser discovery, got {discover_frames}");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    // 3. Preview completes across multiple browser frames without mutating the project.
    click(&mut h, &label);
    h.get_by_label("Preview selected updates").click();
    h.step();
    let mut preview_frames = 0usize;
    while h.query_by_label("Review selected updates").is_none() {
        preview_frames += 1;
        assert!(preview_frames <= 64, "browser preview did not complete");
        h.step();
    }
    assert!(preview_frames > 1, "expected multi-frame browser preview, got {preview_frames}");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

    // 4. Apply completes across multiple browser frames and publishes revision 2.
    h.get_by_label("Apply reviewed updates").click();
    h.step();
    let mut apply_frames = 0usize;
    while h.query_by_label("Library revisions adopted").is_none() {
        apply_frames += 1;
        assert!(apply_frames <= 64, "browser apply did not complete");
        h.step();
    }
    assert!(apply_frames > 1, "expected multi-frame browser apply, got {apply_frames}");
    let part = h.state().session.project().unwrap().components().next().unwrap().part.as_ref().unwrap();
    assert_eq!(part.resolved.definition.revision, 2);
}

/// Large adoption candidate and change lists use bounded row virtualization instead of laying out
/// every row on every frame.
#[test]
fn adoption_review_virtualizes_large_candidate_and_change_lists() {
    use egui::accesskit::Role;
    use pcbcraft_engine::persistence::{ENTRY_POINT, decode_documents, encode_documents};

    let mut h = fixture(1800.);
    place_reviewable_symbol(h.state_mut(), true);
    let mut saved = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let mut project: Value = serde_json::from_slice(&saved[ENTRY_POINT]).unwrap();
    let sheet_path = project["sheets"][0]["file"].as_str().unwrap().to_owned();
    let mut sheet: Value = serde_json::from_slice(&saved[&sheet_path]).unwrap();

    let template_component = project["components"][0].clone();
    let template_symbol = sheet["symbols"][0].clone();
    let prefix = template_component["reference"].as_str().unwrap().trim_end_matches(|c: char| c.is_ascii_digit()).to_owned();
    let mut next_id = project["numeric_id_high_water"].as_u64().unwrap_or(100).max(100);
    let components = project["components"].as_array_mut().unwrap();
    let symbols = sheet["symbols"].as_array_mut().unwrap();
    for ordinal in 2..=4096u64 {
        let comp_id = next_id;
        let sym_id = next_id + 1;
        next_id += 2;
        let mut comp = template_component.clone();
        comp["id"] = json!(comp_id);
        comp["reference_number"] = json!(ordinal);
        comp["reference"] = json!(format!("{prefix}{ordinal}"));
        components.push(comp);
        let mut sym = template_symbol.clone();
        sym["id"] = json!(sym_id);
        sym["component"] = json!(comp_id);
        sym["x_nm"] = json!(((ordinal % 64) as i64) * 10_000_000);
        sym["y_nm"] = json!(((ordinal / 64) as i64) * 10_000_000);
        symbols.push(sym);
    }
    project["numeric_id_high_water"] = json!(next_id);
    saved.insert(ENTRY_POINT.into(), serde_json::to_vec(&project).unwrap());
    saved.insert(sheet_path, serde_json::to_vec(&sheet).unwrap());
    let large = decode_documents(&saved).unwrap();
    assert_eq!(large.components().count(), 4096);
    h.state_mut().session.open_snapshot(large);
    h.run();

    click(&mut h, "Review library updates");
    wait_for_adoption_ui(&mut h, "Available library revisions");
    let visible_checkboxes = h.query_all_by_role(Role::CheckBox).count();
    assert!(visible_checkboxes > 0 && visible_checkboxes < 64, "expected virtualized candidate checkboxes (< 64), rendered {visible_checkboxes}");

    // Select all 4,096 candidates and preview: the resulting 4,096-row change list must stay
    // virtualized as well.
    h.state_mut().views.active.library.as_mut().unwrap().adoption.as_mut().unwrap().select_all_for_test();
    h.run();
    click(&mut h, "Preview selected updates");
    wait_for_adoption_ui(&mut h, "Review selected updates");
    let visible_labels = h.query_all_by_role(Role::Label).count();
    assert!(visible_labels > 0 && visible_labels < 256, "expected virtualized change rows (< 256 labels), rendered {visible_labels}");
    assert!(crate::tests::fully_visible(&h, "Apply reviewed updates"), "Apply reviewed updates must remain inside the viewport");
}

/// Paginated change rows with long wrapped notes scroll inside a bounded viewport at 1280 × 800
/// so Back/Reload stay fixed in the header, Apply/Undo stay fixed in the footer, content has
/// consistent margins, and field changes align in Field / Before / After columns under the note.
#[test]
fn adoption_review_scrolls_long_notes_without_clipping_action_buttons() {
    use pcbcraft_engine::{
        authoring::{
            Item as Draft, Kind as DraftKind,
            publishing::{new_library, prepare},
        },
        library::revision_change::{Change, Reason},
    };

    let mut h = fixture(1280.);
    h.set_size(egui::vec2(1280., 800.));
    let manifest = new_library("review-scroll", "Review scroll", "MIT OR Apache-2.0").unwrap();
    let first = prepare(Arc::new(Draft::new(DraftKind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
    let mut documents = first.documents().clone();
    let mut next = first.item().as_ref().clone();
    next.name = "GUI renamed symbol".into();
    let later = prepare(Arc::new(next), &manifest, 1, Some(1), false).unwrap();
    let (path, native) = later.documents().iter().next().unwrap();
    let long_note = format!("Release detail {}", "wrapped change note ".repeat(45).trim_end());
    let change = Change { reason: Reason::ErrorFix, note: long_note };
    documents.insert(format!("{}.pcrelease.json", path.strip_suffix(".json").unwrap()), change.encode_record(native).unwrap());
    documents.insert("library.json".into(), manifest);
    {
        let app = h.state_mut();
        app.session.install_library_source("review-scroll", Arc::new(sources::NativeSource::load(&documents).unwrap())).unwrap();
        let item = first.item();
        let symbol = app.session.libraries().symbol(&item.library, &item.id, item.revision).unwrap();
        let digest = sources::symbol_digest(&symbol).unwrap();
        for i in 0..10_i64 {
            app.session
                .apply(
                    pcbcraft_engine::PLACE_SYMBOL,
                    &json!({"library":symbol.library,"definition":symbol.id,
                        "definition_revision":symbol.revision(),"definition_digest":digest,
                        "x_nm":i * 10_000_000,"y_nm":0,"expected_revision":app.session.revision()}),
                )
                .unwrap();
        }
    }
    h.run();

    let pane_clip = |h: &Harness<'_, PcbApp>| {
        let anchor = h.get_by_label("Back to Parts Library").rect().center();
        let clip = h
            .output()
            .shapes
            .iter()
            .rev()
            .find_map(|s| match &s.shape {
                egui::Shape::Rect(r)
                    if r.fill == pcbcraft_chrome::Tokens::get().canvas && r.rect.contains(anchor) && s.clip_rect.contains(anchor) =>
                {
                    Some(s.clip_rect)
                }
                _ => None,
            })
            .expect("adoption pane background paints with the pane clip rect");
        assert!(clip.bottom() < 800.0, "expected pane clip rect above the status bar, got {clip:?}");
        clip
    };
    let top_reason_rect = |h: &Harness<'_, PcbApp>| {
        h.query_all_by_label("Publisher note r2 — Error fix")
            .map(|n| n.rect())
            .min_by(|a, b| a.top().total_cmp(&b.top()))
            .expect("at least one change reason label is rendered")
    };

    let before = h.state().session.snapshot().unwrap();
    click(&mut h, "Review library updates");
    wait_for_adoption_ui(&mut h, "Available library revisions");
    h.state_mut().views.active.library.as_mut().unwrap().adoption.as_mut().unwrap().select_all_for_test();
    h.run();
    click(&mut h, "Preview selected updates");
    wait_for_adoption_ui(&mut h, "Review selected updates");
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    h.get_by_label("Change page 1 of 2");

    let preview_clip = pane_clip(&h);
    let back = h.get_by_label("Back to Parts Library").rect();
    let reload = h.get_by_label("Reload available revisions").rect();
    assert!((back.center().y - reload.center().y).abs() < 2.0, "Back and Reload must stay grouped on one header row");
    let apply = h.get_by_label("Apply reviewed updates").rect();
    assert!(preview_clip.contains_rect(apply), "Apply reviewed updates clipped outside pane: apply={apply:?}, clip={preview_clip:?}");
    assert!(crate::tests::fully_visible(&h, "Apply reviewed updates"));
    assert!(apply.top() > back.bottom(), "Apply button must sit in the footer below the header");

    let preview_row_before = top_reason_rect(&h);
    assert!(
        preview_row_before.left() >= preview_clip.left() + 16.0,
        "content must keep consistent left margin: row={preview_row_before:?}, clip={preview_clip:?}"
    );
    assert!(preview_clip.contains_rect(preview_row_before), "first preview change row should start inside pane clip");
    let note_label = format!("Release detail {}", "wrapped change note ".repeat(45).trim_end());
    let note_rect =
        h.query_all_by_label(&note_label).map(|n| n.rect()).min_by(|a, b| a.top().total_cmp(&b.top())).expect("wrapped publisher note is rendered");
    assert!(note_rect.height() > 24.0, "long publisher note should wrap across multiple lines: {note_rect:?}");
    assert!(note_rect.right() <= preview_clip.right() - 16.0, "wrapped note must keep right margin: {note_rect:?}, clip={preview_clip:?}");
    let field_col = h.query_all_by_label("Field").map(|n| n.rect()).min_by(|a, b| a.top().total_cmp(&b.top())).unwrap();
    let before_col = h.query_all_by_label("Before").map(|n| n.rect()).min_by(|a, b| a.top().total_cmp(&b.top())).unwrap();
    let after_col = h.query_all_by_label("After").map(|n| n.rect()).min_by(|a, b| a.top().total_cmp(&b.top())).unwrap();
    assert!(field_col.top() >= note_rect.bottom(), "field columns must sit underneath the publisher note");
    assert!(field_col.right() < before_col.left() && before_col.right() < after_col.left(), "Field/Before/After columns must be side by side");

    h.hover_at(preview_row_before.center());
    h.run();
    h.event(egui::Event::MouseWheel {
        source: egui::MouseWheelSource::Unknown,
        phase: egui::TouchPhase::Move,
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -160.0),
        modifiers: egui::Modifiers::NONE,
    });
    h.run();
    let preview_row_after = top_reason_rect(&h);
    assert!(
        preview_row_after.top() < preview_row_before.top() - 20.0,
        "preview change rows should scroll inside bounded viewport: before={preview_row_before:?}, after={preview_row_after:?}"
    );
    assert_eq!(h.get_by_label("Back to Parts Library").rect(), back, "scrolling preview must not shift header Back button");
    assert_eq!(h.get_by_label("Reload available revisions").rect(), reload, "scrolling preview must not shift header Reload button");
    assert_eq!(h.get_by_label("Apply reviewed updates").rect(), apply, "scrolling preview changes must not shift Apply button");

    crate::tests::same_frame_click(&mut h, apply.center());
    wait_for_adoption_ui(&mut h, "Library revisions adopted");
    assert_eq!(h.state().session.project().unwrap().components().count(), 10);
    assert!(h.state().session.project().unwrap().components().all(|c| c.definition.revision() == 2));
    h.get_by_label("Change page 1 of 2");

    let result_clip = pane_clip(&h);
    let undo = h.get_by_label("Undo adoption").rect();
    assert!(result_clip.contains_rect(undo), "Undo adoption clipped outside pane: undo={undo:?}, clip={result_clip:?}");
    assert!(crate::tests::fully_visible(&h, "Undo adoption"));
    assert!(undo.top() > back.bottom(), "Undo button must sit in the footer below the header");

    let result_row_before = top_reason_rect(&h);
    assert!(result_row_before.left() >= result_clip.left() + 16.0, "result content must keep consistent left margin");
    assert!(result_clip.contains_rect(result_row_before), "first result change row should start inside pane clip");
    let result_note_rect = h
        .query_all_by_label(&note_label)
        .map(|n| n.rect())
        .min_by(|a, b| a.top().total_cmp(&b.top()))
        .expect("result wrapped publisher note is rendered");
    assert!(result_note_rect.height() > 24.0, "result publisher note should wrap across multiple lines: {result_note_rect:?}");
    assert!(result_note_rect.right() <= result_clip.right() - 16.0, "result note must keep right margin");
    let result_field_col = h.query_all_by_label("Field").map(|n| n.rect()).min_by(|a, b| a.top().total_cmp(&b.top())).unwrap();
    let result_before_col = h.query_all_by_label("Before").map(|n| n.rect()).min_by(|a, b| a.top().total_cmp(&b.top())).unwrap();
    let result_after_col = h.query_all_by_label("After").map(|n| n.rect()).min_by(|a, b| a.top().total_cmp(&b.top())).unwrap();
    assert!(result_field_col.top() >= result_note_rect.bottom(), "result field columns must sit underneath the publisher note");
    assert!(result_field_col.right() < result_before_col.left() && result_before_col.right() < result_after_col.left());
    h.hover_at(result_row_before.center());
    h.run();
    h.event(egui::Event::MouseWheel {
        source: egui::MouseWheelSource::Unknown,
        phase: egui::TouchPhase::Move,
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -160.0),
        modifiers: egui::Modifiers::NONE,
    });
    h.run();
    let result_row_after = top_reason_rect(&h);
    assert!(
        result_row_after.top() < result_row_before.top() - 20.0,
        "result change rows should scroll inside bounded viewport: before={result_row_before:?}, after={result_row_after:?}"
    );
    assert_eq!(h.get_by_label("Back to Parts Library").rect(), back, "scrolling result must not shift header Back button");
    assert_eq!(h.get_by_label("Reload available revisions").rect(), reload, "scrolling result must not shift header Reload button");
    assert_eq!(h.get_by_label("Undo adoption").rect(), undo, "scrolling result changes must not shift Undo button");

    crate::tests::same_frame_click(&mut h, undo.center());
    h.get_by_label("Review library updates");
    assert!(h.query_by_label("Library revisions adopted").is_none());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// In a 25% top/bottom split pane at 1280 × 800, the outer review body scrolls so publisher
/// notes, aligned Field / Before / After values, and refusal text (including its publisher note)
/// below the selection controls remain reachable without resizing while header and footer stay fixed.
#[test]
fn adoption_review_in_short_split_pane_scrolls_to_notes_fields_and_refusal() {
    use pcbcraft_engine::{
        authoring::{
            Item as Draft, Kind as DraftKind,
            publishing::{new_library, prepare},
        },
        library::revision_change::{Change, Reason},
    };

    let mut h = fixture(1280.);
    h.set_size(egui::vec2(1280., 800.));
    let manifest = new_library("short-split", "Short split", "MIT OR Apache-2.0").unwrap();
    let first = prepare(Arc::new(Draft::new(DraftKind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
    let mut documents = first.documents().clone();
    let mut next = first.item().as_ref().clone();
    next.name = "Short split renamed symbol".into();
    let later = prepare(Arc::new(next), &manifest, 1, Some(1), false).unwrap();
    let (path, native) = later.documents().iter().next().unwrap();
    let long_note = format!("Short pane note {}", "wrapped detail ".repeat(20).trim_end());
    let change = Change { reason: Reason::ErrorFix, note: long_note.clone() };
    documents.insert(format!("{}.pcrelease.json", path.strip_suffix(".json").unwrap()), change.encode_record(native).unwrap());

    // Add a second symbol whose r2 changes reference_prefix so Preview returns a real refusal
    // carrying its publisher note beside the refusal reason.
    let mut incompatible_draft = Draft::new(DraftKind::Symbol).unwrap();
    incompatible_draft.name = "Short split incompatible symbol".into();
    incompatible_draft.reference_prefix = "J".into();
    let bad_first = prepare(Arc::new(incompatible_draft), &manifest, 0, None, false).unwrap();
    documents.extend(bad_first.documents().clone());
    let mut bad_next = bad_first.item().as_ref().clone();
    bad_next.reference_prefix = "K".into();
    let bad_later = prepare(Arc::new(bad_next), &manifest, 1, Some(1), false).unwrap();
    let (bad_path, bad_native) = bad_later.documents().iter().next().unwrap();
    let refusal_note = "Refusal note for incompatible prefix change";
    let bad_change = Change { reason: Reason::Specification, note: refusal_note.into() };
    documents.insert(format!("{}.pcrelease.json", bad_path.strip_suffix(".json").unwrap()), bad_change.encode_record(bad_native).unwrap());
    documents.insert("library.json".into(), manifest);
    {
        let app = h.state_mut();
        app.session.install_library_source("short-split", Arc::new(sources::NativeSource::load(&documents).unwrap())).unwrap();
        let item = first.item();
        let symbol = app.session.libraries().symbol(&item.library, &item.id, item.revision).unwrap();
        let digest = sources::symbol_digest(&symbol).unwrap();
        for i in 0..10_i64 {
            app.session
                .apply(
                    pcbcraft_engine::PLACE_SYMBOL,
                    &json!({"library":symbol.library,"definition":symbol.id,
                        "definition_revision":symbol.revision(),"definition_digest":digest,
                        "x_nm":i * 10_000_000,"y_nm":0,"expected_revision":app.session.revision()}),
                )
                .unwrap();
        }
        let bad_item = bad_first.item();
        let bad_symbol = app.session.libraries().symbol(&bad_item.library, &bad_item.id, bad_item.revision).unwrap();
        let bad_digest = sources::symbol_digest(&bad_symbol).unwrap();
        app.session
            .apply(
                pcbcraft_engine::PLACE_SYMBOL,
                &json!({"library":bad_symbol.library,"definition":bad_symbol.id,
                    "definition_revision":bad_symbol.revision(),"definition_digest":bad_digest,
                    "x_nm":100_000_000,"y_nm":0,"expected_revision":app.session.revision()}),
            )
            .unwrap();
    }
    h.run();

    click(&mut h, "Review library updates");
    wait_for_adoption_ui(&mut h, "Available library revisions");
    h.state_mut().views.active.library.as_mut().unwrap().adoption.as_mut().unwrap().select_matching_for_test("U");
    h.run();
    click(&mut h, "Preview selected updates");
    wait_for_adoption_ui(&mut h, "Review selected updates");

    // Shrink the open ten-update preview to a 25% top/bottom split at 1280 × 800.
    let ctx = h.ctx.clone();
    let lib_view = h.state().views.active.id();
    h.state_mut().run_window_command(&ctx, "view.open_beside", &json!({"view": lib_view.0, "side": "bottom"})).unwrap();
    h.state_mut().finish_view_actions(&ctx);
    let other = h.state().views.hosts[&h.state().views.main].layout.views().into_iter().find(|id| *id != lib_view).unwrap();
    h.state_mut().run_window_command(&ctx, "app.set_workspace", &json!({"view": other.0, "workspace": "schematic"})).unwrap();
    h.state_mut().finish_view_actions(&ctx);
    h.state_mut().activate_editor(&ctx, lib_view);
    h.run();
    let divider = h.get_by_label("Resize editor panes").rect().center();
    h.drag_at(divider);
    h.run();
    h.hover_at(divider + egui::vec2(0.0, -300.0));
    h.run();
    h.drop_at(divider + egui::vec2(0.0, -300.0));
    h.run();

    let pane_rect = h.state().views.hosts[&h.state().views.main].rects.iter().find(|(id, _)| *id == lib_view).unwrap().1;
    assert!(pane_rect.height() <= 170.0, "expected 25% top/bottom split pane <= 170 pt tall, got {pane_rect:?}");

    let back = h.get_by_label("Back to Parts Library").rect();
    let reload = h.get_by_label("Reload available revisions").rect();
    let apply = h.get_by_label("Apply reviewed updates").rect();
    assert!(pane_rect.contains_rect(back) && pane_rect.contains_rect(reload), "header actions must stay inside short split pane");
    assert!(pane_rect.contains_rect(apply), "footer Apply must stay inside short split pane");
    let body_top = back.bottom() + 4.0;
    let body_bottom = apply.top() - 4.0;
    assert!(body_bottom > body_top + 20.0, "short split pane should keep a usable body band: top={body_top}, bottom={body_bottom}");

    let scroll_body = |h: &mut Harness<'_, PcbApp>, point: egui::Pos2, delta_y: f32| {
        h.hover_at(point);
        h.run();
        h.event(egui::Event::MouseWheel {
            source: egui::MouseWheelSource::Unknown,
            phase: egui::TouchPhase::Move,
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, delta_y),
            modifiers: egui::Modifiers::NONE,
        });
        h.run();
    };

    // Scroll down without resizing until the publisher note and changed field value enter the visible band.
    let preview_center = egui::pos2(pane_rect.center().x, (body_top + body_bottom) * 0.5);
    let mut reached_note = false;
    let mut reached_field = false;
    for _ in 0..48 {
        if let Some(r) = h.query_all_by_label(&long_note).map(|n| n.rect()).min_by(|a, b| a.top().total_cmp(&b.top()))
            && r.bottom() > body_top
            && r.top() < body_bottom
        {
            assert!(r.left() >= pane_rect.left() + 16.0 && r.right() <= pane_rect.right() - 16.0, "note margins broken: {r:?}");
            reached_note = true;
        }
        if let Some(r) = h.query_all_by_label("Short split renamed symbol").map(|n| n.rect()).min_by(|a, b| a.top().total_cmp(&b.top()))
            && r.bottom() > body_top
            && r.top() < body_bottom
        {
            assert!(r.left() >= pane_rect.left() + 16.0 && r.right() <= pane_rect.right() - 16.0, "field margins broken: {r:?}");
            reached_field = true;
        }
        if reached_note && reached_field {
            break;
        }
        scroll_body(&mut h, preview_center, -40.0);
    }
    assert!(reached_note, "scrolling short split pane must bring publisher note into view without resizing");
    assert!(reached_field, "scrolling short split pane must bring field values into view without resizing");
    assert_eq!(h.get_by_label("Back to Parts Library").rect(), back, "header Back must stay fixed while body scrolls");
    assert_eq!(h.get_by_label("Reload available revisions").rect(), reload, "header Reload must stay fixed while body scrolls");
    assert_eq!(h.get_by_label("Apply reviewed updates").rect(), apply, "footer Apply must stay fixed while body scrolls");

    // Trigger a real refusal in the same 25% split pane without resizing, then scroll to reach it.
    h.state_mut().views.active.library.as_mut().unwrap().adoption.as_mut().unwrap().select_matching_for_test("J");
    h.run();
    let refusal_body_bottom = pane_rect.bottom();
    let refusal_center = egui::pos2(pane_rect.center().x, (body_top + refusal_body_bottom) * 0.5);
    let mut preview_button = None;
    for _ in 0..32 {
        let rect = h.get_by_label("Preview selected updates").rect();
        if rect.top() >= body_top && rect.bottom() <= refusal_body_bottom {
            preview_button = Some(rect);
            break;
        }
        scroll_body(&mut h, refusal_center, if rect.top() < body_top { 40.0 } else { -40.0 });
    }
    let preview_button = preview_button.expect("Preview selected updates must remain reachable by scrolling in the short split pane");
    crate::tests::same_frame_click(&mut h, preview_button.center());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        h.run();
        if h.state().views.active.library.as_ref().and_then(|l| l.adoption.as_ref()).is_some_and(|a| a.refusal_for_test().is_some()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let refusal_text =
        h.state().views.active.library.as_ref().and_then(|l| l.adoption.as_ref()).and_then(|a| a.refusal_for_test()).unwrap().to_owned();
    assert!(refusal_text.contains("changes the reference prefix"), "expected incompatible prefix refusal, got {refusal_text}");
    assert!(refusal_text.contains(refusal_note), "refusal must retain publisher note, got {refusal_text}");

    let mut reached_refusal = false;
    for _ in 0..48 {
        if h.query_all_by_label(&refusal_text).map(|n| n.rect()).any(|r| {
            r.bottom() > body_top && r.top() < refusal_body_bottom && r.left() >= pane_rect.left() + 16.0 && r.right() <= pane_rect.right() - 16.0
        }) {
            reached_refusal = true;
            break;
        }
        scroll_body(&mut h, refusal_center, -40.0);
    }
    assert!(reached_refusal, "scrolling short split pane must bring refusal text into view without resizing");
    assert_eq!(h.get_by_label("Back to Parts Library").rect(), back, "header Back must stay fixed while scrolling refusal");
}

/// Clicking Back to Parts Library finishes the click frame cleanly without falling through
/// into an exhausted rect, requests an immediate repaint, and restores the Parts Library
/// browser in the full pane on the next frame.
#[test]
fn adoption_review_back_closes_review_and_restores_parts_library_browser() {
    let mut h = adoption_fixture();
    h.state_mut().message = Some("Pending adoption notice".into());
    h.run();

    let pos = h.get_by_label("Back to Parts Library").rect().center();
    h.hover_at(pos);
    h.run();
    let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    h.input_mut().events.extend([button(true), button(false)]);
    h.step();

    assert!(h.state().views.active.library.as_ref().unwrap().adoption.is_none(), "Back must close the adoption review");
    assert_eq!(h.state().message, None, "Back must clear the adoption notice");
    assert!(
        h.query_by_label("Native Parts Demo").is_none(),
        "Back must not fall through to render the Parts Library browser into the exhausted pane rect on the same frame"
    );
    assert_eq!(
        h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay,
        std::time::Duration::ZERO,
        "Back must request an immediate repaint so the Parts Library browser appears on the next frame"
    );

    h.run();
    assert!(h.query_by_label("Back to Parts Library").is_none());
    assert!(h.query_by_label("Review selected updates").is_none());
    assert!(crate::tests::fully_visible(&h, "Review library updates"), "Parts Library browser must render cleanly in the pane");
    let source = h.get_by_label("Native Parts Demo").rect();
    assert!(source.is_positive() && source.height() > 0.0, "Parts Library tree must render with positive bounds: {source:?}");
}

/// Library notices sit in the painted status bar at the bottom of the window, not in the
/// unpainted band under the ribbon, and the next Parts Library action replaces an old one
/// so it no longer looks current (#614).
#[test]
fn library_notice_is_in_the_status_bar_and_replaced_by_the_next_action() {
    let mut h = fixture(1400.);
    h.state_mut().library_editors.notice = Some("Old library error".into());
    h.run();
    let notice = h.get_by_label("Old library error").rect();
    assert!(notice.top() > 950. - 48., "notice drawn at {notice:?}, not in the bottom status bar");
    click(&mut h, "Native Parts Demo");
    click(&mut h, "Refresh library");
    assert_eq!(h.state().library_editors.notice(), None);
    assert!(h.query_by_label("Old library error").is_none());
}

/// Switching from the Symbol Editor to Parts Library is a successful action, so an older
/// library error from the editor does not follow into Parts Library and look current there
/// (#729). A refused switch keeps the notice and shows its own error.
#[test]
fn successful_workspace_switch_replaces_an_old_library_notice() {
    let mut h = fixture(1400.);
    let ctx = h.ctx.clone();
    h.state_mut().enter_workspace(&ctx, "symbol_editor", pcbcraft_chrome::workspace::Placement::Here).unwrap();
    h.state_mut().library_editors.notice = Some("Old library error".into());
    h.run();
    assert!(h.query_by_label("Old library error").is_some());

    let index = |key: &str| crate::WORKSPACES.entries.iter().position(|entry| entry.id == key).unwrap();
    // A refused switch: an open dialog blocks workspace navigation.
    h.state_mut().dialog = crate::Dialog::LibraryClose(None);
    h.state_mut().pick_workspace(
        &ctx,
        pcbcraft_chrome::workspace::WorkspacePick { index: index("schematic"), placement: pcbcraft_chrome::workspace::Placement::Here },
    );
    h.run();
    assert_eq!(h.state().library_editors.notice(), Some("Old library error"));
    assert!(h.state().message.is_some());
    h.state_mut().dialog = crate::Dialog::None;

    h.state_mut().pick_workspace(
        &ctx,
        pcbcraft_chrome::workspace::WorkspacePick { index: index("library"), placement: pcbcraft_chrome::workspace::Placement::Here },
    );
    h.run();
    assert!(h.state().views.active.library.is_some(), "Parts Library is active");
    assert_eq!(h.state().library_editors.notice(), None);
    assert_eq!(h.state().message, None);
    assert!(h.query_by_label("Old library error").is_none());
}

/// Delete part names why it is unavailable in its tooltip and enables only for an idle,
/// writable, non-conflicting part selection in Browse with no open authoring tab (#707).
#[cfg(any(unix, windows))]
#[test]
#[allow(clippy::unwrap_used)]
fn delete_part_tooltip_names_the_refusal() {
    let (_temp, mut app, key) = crate::native_sources::items::tests::fixture();
    assert_eq!(app.delete_item_refusal(DeleteTool::Part, true, true), None);
    assert!(app.delete_item_refusal(DeleteTool::Part, false, true).unwrap().contains("Wait"));
    assert!(app.delete_item_refusal(DeleteTool::Part, true, false).unwrap().contains("writable folder library"));
    let record = app.session.libraries().item(&key).unwrap().part().unwrap();
    let id =
        app.library_editors.open_part(pcbcraft_engine::part_authoring::Record::Part((*record).clone()), true, Some("deletable-item".into())).unwrap();
    assert!(app.delete_item_refusal(DeleteTool::Part, true, true).unwrap().contains("authoring tab"));
    app.library_editors.close_part(id, false).unwrap();
    assert_eq!(app.delete_item_refusal(DeleteTool::Part, true, true), None);
    // Browse keeps its selection while an unrelated draft is shown in the pane.
    app.views.active.library.as_mut().unwrap().part_document = Some(u64::MAX);
    assert!(app.delete_item_refusal(DeleteTool::Part, true, true).unwrap().contains("in Browse"));
    app.views.active.library.as_mut().unwrap().part_document = None;
    assert_eq!(app.delete_item_refusal(DeleteTool::Part, true, true), None);
    app.views.active.library.as_mut().unwrap().selected = None;
    assert!(app.delete_item_refusal(DeleteTool::Part, true, true).unwrap().contains("symbols and footprints are kept"));
}

/// Delete symbol enables only for an idle, writable symbol selection in Browse with no open
/// document or part draft using it, and its tooltips never repeat a Delete part tooltip (#707).
#[cfg(any(unix, windows))]
#[test]
#[allow(clippy::unwrap_used)]
fn delete_symbol_tooltip_names_the_refusal() {
    let (_temp, mut app, key) = crate::native_sources::items::tests::symbol_fixture();
    assert_eq!(app.delete_item_refusal(DeleteTool::Symbol, true, true), None);
    assert!(app.delete_item_refusal(DeleteTool::Part, true, true).unwrap().contains("generic or orderable part"));
    for (idle, editable) in [(false, true), (true, false)] {
        let symbol = app.delete_item_refusal(DeleteTool::Symbol, idle, editable).unwrap();
        assert!(symbol.starts_with("Delete symbol"), "{symbol}");
        assert_ne!(Some(symbol), app.delete_item_refusal(DeleteTool::Part, idle, editable));
    }
    let reference = pcbcraft_engine::library::parts::Reference { library: key.library.clone(), id: key.id.clone(), revision: 1 };
    let draft = app.library_editors.open_part(pcbcraft_engine::part_authoring::Record::new_part(Some(reference)).unwrap(), false, None).unwrap();
    assert!(app.delete_item_refusal(DeleteTool::Symbol, true, true).unwrap().contains("part drafts"));
    app.library_editors.close_part(draft, true).unwrap();
    app.views.active.library.as_mut().unwrap().selected = None;
    assert!(app.delete_item_refusal(DeleteTool::Symbol, true, true).unwrap().contains("Select a symbol"));
}

/// **Delete footprint** is enabled for a selected footprint and names why it is not for a
/// part draft with a package using it or no selection. Its tooltips start with the tool's
/// name and never repeat a Delete part or Delete symbol tooltip (#707).
#[cfg(any(unix, windows))]
#[test]
#[allow(clippy::unwrap_used, clippy::panic)]
fn delete_footprint_tooltip_names_the_refusal() {
    let (_temp, mut app, key) = crate::native_sources::items::tests::footprint_fixture();
    assert_eq!(app.delete_item_refusal(DeleteTool::Footprint, true, true), None);
    assert!(app.delete_item_refusal(DeleteTool::Symbol, true, true).unwrap().contains("Select a symbol"));
    for (idle, editable) in [(false, true), (true, false)] {
        let footprint = app.delete_item_refusal(DeleteTool::Footprint, idle, editable).unwrap();
        assert!(footprint.starts_with("Delete footprint"), "{footprint}");
        for other in [DeleteTool::Part, DeleteTool::Symbol] {
            assert_ne!(Some(footprint), app.delete_item_refusal(other, idle, editable));
        }
    }
    let mut record = pcbcraft_engine::part_authoring::Record::new_part(None).unwrap();
    let pcbcraft_engine::part_authoring::Record::Part(part) = &mut record else { panic!() };
    let footprint = pcbcraft_engine::library::parts::Reference { library: key.library.clone(), id: key.id.clone(), revision: 1 };
    part.packages.insert(
        "default".into(),
        pcbcraft_engine::library::parts::Package {
            name: "Default".into(),
            footprint,
            mapping: Default::default(),
            unconnected_pads: Vec::new(),
            model: None,
        },
    );
    let draft = app.library_editors.open_part(record, false, None).unwrap();
    assert!(app.delete_item_refusal(DeleteTool::Footprint, true, true).unwrap().contains("part drafts"));
    app.library_editors.close_part(draft, true).unwrap();
    app.views.active.library.as_mut().unwrap().selected = None;
    assert!(app.delete_item_refusal(DeleteTool::Footprint, true, true).unwrap().contains("Select a footprint"));
}

/// The New and Item ribbon tools still open what they did before the tools were addressed by
/// group and index (#707). Library and Export open native file dialogs and are left out.
#[cfg(any(unix, windows))]
#[test]
#[allow(clippy::unwrap_used)]
fn ribbon_new_and_item_tools_open_their_documents() {
    let opened = |label: &str| {
        let (_temp, app, _) = crate::native_sources::items::tests::symbol_fixture();
        let mut h =
            Harness::builder().with_max_steps(64).with_size(egui::vec2(1800., 1000.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        h.get_by_label(label).click();
        h.run();
        let app = h.state();
        let active = app.library_editors.active;
        (
            app.message.clone(),
            active.and_then(|_| app.library_editors.active_kind()),
            active.and_then(|id| app.library_editors.published_drawing(id)),
            app.library_editors.parts.len(),
        )
    };
    let (message, kind, _, _) = opened("New symbol");
    assert_eq!((message, kind), (None, Some(pcbcraft_engine::authoring::Kind::Symbol)));
    let (message, kind, _, _) = opened("New footprint");
    assert_eq!((message, kind), (None, Some(pcbcraft_engine::authoring::Kind::Footprint)));
    let (message, _, _, parts) = opened("New generic part");
    assert_eq!((message, parts), (None, 1));
    let (message, kind, published, _) = opened("Edit library item");
    assert_eq!((message, kind), (None, Some(pcbcraft_engine::authoring::Kind::Symbol)));
    assert!(published.is_some(), "Edit keeps the published identity");
    let (message, kind, published, _) = opened("Edit a copy under a new identity");
    assert_eq!((message, kind), (None, Some(pcbcraft_engine::authoring::Kind::Symbol)));
    assert!(published.is_none(), "Edit copy starts a new identity");
}

/// Sources and catalog shortcuts use the same successful navigation boundary as the
/// workspace picker, so an older notice from the editor does not follow them.
#[test]
fn direct_library_navigation_replaces_an_old_library_notice() {
    let mut h = fixture(1400.);
    let ctx = h.ctx.clone();
    h.state_mut().enter_workspace(&ctx, "symbol_editor", pcbcraft_chrome::workspace::Placement::Here).unwrap();
    h.state_mut().library_editors.notice = Some("Old library notice".into());
    h.run();
    assert!(h.query_by_label("Old library notice").is_some());

    h.state_mut().open_library_workspace(&ctx);
    h.run();
    assert!(h.state().views.active.library.is_some());
    assert_eq!(h.state().library_editors.notice(), None);
    assert!(h.query_by_label("Old library notice").is_none());
}

/// A live client names the folder for new, add and relocate, so no picker opens. The form's
/// ID rules and the folder picker's rule still apply: a new or empty folder becomes the library itself
/// and an occupied one is refused with nothing written. Calls without `path` keep the picker flow.
#[test]
fn library_source_path_creates_adds_and_relocates_without_a_picker() {
    use pcbcraft_engine::authoring::publishing;
    use std::time::{Duration, Instant};
    let ctx = egui::Context::default();
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    app.place_library_workspace(&ctx, Placement::Here).unwrap();
    let view = app.views.active.id().0;
    let temp = tempfile::tempdir().unwrap();
    let wait = |app: &mut PcbApp| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while (app.library_editors.publisher.busy() || app.library_sources.busy()) && Instant::now() < deadline {
            app.poll_library_publication(&ctx);
            app.poll_library_sources(&ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!app.library_editors.publisher.busy() && !app.library_sources.busy(), "library worker did not finish");
    };
    let source_at = |app: &PcbApp, path: &std::path::Path| {
        app.library_sources.registered.iter().find(|r| r.path == path.to_str().unwrap()).map(|r| r.source.clone())
    };
    let run = |app: &mut PcbApp, params: Value| app.run_window_command(&ctx, "app.library_source", &params);

    // New: an existing empty folder becomes the library root, with no subfolder. The name
    // defaults to the folder name and the ID follows it, as the form does.
    let made = temp.path().join("Agent Parts");
    std::fs::create_dir(&made).unwrap();
    run(&mut app, json!({"view":view,"action":"new","path":made.to_str().unwrap(),"license":"CC0-1.0"})).unwrap();
    wait(&mut app);
    assert!(matches!(app.dialog, Dialog::None));
    let made_source = source_at(&app, &made).expect("new library is registered");
    let loaded = app.session.libraries().inspect();
    let entry = loaded.as_array().unwrap().iter().find(|s| s["source"] == made_source.as_str()).unwrap();
    assert_eq!((entry["library"].as_str(), entry["name"].as_str()), (Some("agent-parts"), Some("Agent Parts")));
    let manifest = std::fs::read(made.join("library.json")).unwrap();

    // New: a path that does not exist yet is created and becomes the library root.
    let fresh = temp.path().join("fresh");
    run(&mut app, json!({"view":view,"action":"new","path":fresh.to_str().unwrap(),"name":"Fresh parts","library_id":"fresh"})).unwrap();
    wait(&mut app);
    assert!(matches!(app.dialog, Dialog::None));
    assert!(source_at(&app, &fresh).is_some());
    assert!(fresh.join("library.json").is_file());

    // The form's rules: a bad or taken ID writes nothing; an occupied folder is refused unchanged.
    let other = temp.path().join("other");
    assert!(run(&mut app, json!({"view":view,"action":"new","path":other.to_str().unwrap(),"library_id":"Bad ID"})).is_err());
    assert!(run(&mut app, json!({"view":view,"action":"new","path":other.to_str().unwrap(),"library_id":"agent-parts"})).is_err());
    assert!(!other.exists());
    run(&mut app, json!({"view":view,"action":"new","path":made.to_str().unwrap(),"library_id":"again"})).unwrap();
    wait(&mut app);
    assert!(app.library_editors.notice.is_some());
    assert_eq!(std::fs::read(made.join("library.json")).unwrap(), manifest);
    assert_eq!(app.library_sources.registered.len(), 2);
    let occupied = temp.path().join("occupied");
    std::fs::create_dir(&occupied).unwrap();
    std::fs::write(occupied.join("notes.txt"), "keep").unwrap();
    app.library_editors.notice = None;
    run(&mut app, json!({"view":view,"action":"new","path":occupied.to_str().unwrap(),"library_id":"occupied"})).unwrap();
    wait(&mut app);
    assert!(app.library_editors.notice.is_some());
    let left: Vec<_> = std::fs::read_dir(&occupied).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(left, ["notes.txt"]);
    assert_eq!(std::fs::read_to_string(occupied.join("notes.txt")).unwrap(), "keep");
    assert!(source_at(&app, &occupied).is_none());
    assert_eq!(app.library_sources.registered.len(), 2);

    // Add registers an existing library folder named by path.
    let shelf = temp.path().join("shelf");
    pcbcraft_storage::library::publishing::create(&shelf, &publishing::new_library("shelf", "Shelf", "MIT OR Apache-2.0").unwrap()).unwrap();
    run(&mut app, json!({"view":view,"action":"add","path":shelf.to_str().unwrap()})).unwrap();
    wait(&mut app);
    assert!(matches!(app.dialog, Dialog::None));
    assert!(source_at(&app, &shelf).is_some());

    // Add with a path naming an empty folder keeps the load error: no Create library here
    // form opens for a live client, and nothing is written or registered.
    let empty = temp.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    run(&mut app, json!({"view":view,"action":"add","path":empty.to_str().unwrap()})).unwrap();
    wait(&mut app);
    assert!(matches!(app.dialog, Dialog::None));
    assert_eq!(std::fs::read_dir(&empty).unwrap().count(), 0);
    assert!(source_at(&app, &empty).is_none());

    // Relocate points the same registration at a moved copy.
    let moved = temp.path().join("moved");
    pcbcraft_storage::library::publishing::create(&moved, &String::from_utf8(manifest).unwrap()).unwrap();
    run(&mut app, json!({"view":view,"action":"relocate","source":made_source,"path":moved.to_str().unwrap()})).unwrap();
    wait(&mut app);
    assert_eq!(source_at(&app, &moved), Some(made_source.clone()));
    assert!(source_at(&app, &made).is_none());

    // Path rules: absolute only, only for new/add/relocate; metadata only for new with a path.
    let count = app.library_sources.registered.len();
    for params in [
        json!({"view":view,"action":"add","path":"relative/folder"}),
        json!({"view":view,"action":"refresh","source":made_source,"path":moved.to_str().unwrap()}),
        json!({"view":view,"action":"new","name":"No path"}),
        json!({"view":view,"action":"add","path":shelf.to_str().unwrap(),"license":"MIT"}),
    ] {
        assert!(run(&mut app, params.clone()).is_err(), "{params}");
    }
    assert_eq!(app.library_sources.registered.len(), count);

    // Without path the picker flow is unchanged.
    run(&mut app, json!({"view":view,"action":"new"})).unwrap();
    assert!(matches!(app.dialog, Dialog::NewLibrary(_)));
    app.dialog = Dialog::None;
    run(&mut app, json!({"view":view,"action":"add"})).unwrap();
    assert!(matches!(app.dialog, Dialog::AddLibrary(None)));
}

/// `app.library_source` refresh with a `source` and no `view` reloads that folder from disk
/// when no pane shows the Library workspace. Every other action still needs a view.
#[test]
fn library_source_refresh_runs_without_a_library_pane() {
    use pcbcraft_engine::authoring::publishing;
    use std::time::{Duration, Instant};
    let ctx = egui::Context::default();
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    app.place_library_workspace(&ctx, Placement::Here).unwrap();
    let view = app.views.active.id().0;
    let temp = tempfile::tempdir().unwrap();
    let wait = |app: &mut PcbApp| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.library_sources.busy() && Instant::now() < deadline {
            app.poll_library_sources(&ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!app.library_sources.busy(), "library worker did not finish");
    };
    let name = |app: &PcbApp, source: &str| {
        let loaded = app.session.libraries().inspect();
        loaded.as_array().unwrap().iter().find(|s| s["source"] == source).and_then(|s| s["name"].as_str().map(str::to_owned))
    };
    let shelf = temp.path().join("shelf");
    pcbcraft_storage::library::publishing::create(&shelf, &publishing::new_library("shelf", "Shelf", "MIT OR Apache-2.0").unwrap()).unwrap();
    let run = |app: &mut PcbApp, params: Value| app.run_window_command(&ctx, "app.library_source", &params);
    run(&mut app, json!({"view":view,"action":"add","path":shelf.to_str().unwrap()})).unwrap();
    wait(&mut app);
    let source = app.library_sources.registered.iter().find(|r| r.path == shelf.to_str().unwrap()).unwrap().source.clone();
    assert_eq!(name(&app, &source).as_deref(), Some("Shelf"));

    // Leave the Library workspace, then change the library on disk as a script would.
    app.run_window_command(&ctx, "view.set_workspace", &json!({"view":view,"workspace":"schematic"})).unwrap();
    assert_eq!(app.workspace_key(), "schematic");
    std::fs::write(shelf.join("library.json"), publishing::new_library("shelf", "Shelf on disk", "MIT OR Apache-2.0").unwrap()).unwrap();
    run(&mut app, json!({"action":"refresh","source":source})).unwrap();
    wait(&mut app);
    assert_eq!(name(&app, &source).as_deref(), Some("Shelf on disk"));

    for (params, reason) in [
        (json!({"action":"refresh"}), "needs source"),
        (json!({"action":"remove","source":source}), "view is required"),
        (json!({"action":"refresh","source":source,"path":shelf.to_str().unwrap()}), "refresh takes only source"),
        (json!({"action":"refresh","source":"no-such-source"}), "Unknown library source"),
    ] {
        let error = run(&mut app, params.clone()).unwrap_err();
        assert!(error.contains(reason), "{params}: {error}");
    }
    assert_eq!(name(&app, &source).as_deref(), Some("Shelf on disk"));
}

#[test]
#[allow(clippy::unwrap_used)]
fn basic_components_starts_with_complete_chip_parts() {
    let mut h = fixture(1800.);
    assert_eq!(h.state().views.active.library.as_ref().unwrap().kind, kind_index(Kind::Part));
    for family in ["resistor", "capacitor"] {
        for size in ["0402", "0603", "0805", "1206"] {
            h.get_by_label(&format!("Generic part basic-components/smd-{family}-{size} r1"));
        }
    }
    click(&mut h, "Native Parts Demo");
    assert_eq!(h.state().views.active.library.as_ref().unwrap().kind, 0);
    click(&mut h, "Built-in");
    click(&mut h, "Basic components");
    assert_eq!(h.state().views.active.library.as_ref().unwrap().kind, kind_index(Kind::Part));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
#[allow(clippy::unwrap_used)]
fn library_header_matches_git_identity_before_reporting_offline_cached() {
    use crate::native_sources::git::{CacheLease, PREFIX};
    use pcbcraft_storage::library::git::{Selection, fetch};
    use std::sync::atomic::AtomicBool;

    let root = tempfile::tempdir().unwrap();
    let remote = root.path().join("upstream");
    let cache = root.path().join("snapshots");
    let empty_config = root.path().join("empty.gitconfig");
    std::fs::create_dir(&remote).unwrap();
    std::fs::write(&empty_config, "").unwrap();
    let run_git = |args: &[&str]| {
        let mut command = std::process::Command::new("git");
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().to_ascii_uppercase().starts_with("GIT_") {
                command.env_remove(key);
            }
        }
        let output = command
            .current_dir(&remote)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_SYSTEM", &empty_config)
            .env("GIT_CONFIG_GLOBAL", &empty_config)
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    };
    run_git(&["init", "--quiet", "--template="]);
    for (rel, text) in [
        ("library.json", include_str!("../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../examples/native-parts/parts/resistor.json")),
    ] {
        let path = remote.join("native").join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    run_git(&["add", "."]);
    run_git(&["commit", "-q", "-m", "Initial"]);
    run_git(&["branch", "-M", "stable"]);

    let selection = Selection { origin: remote.to_str().unwrap().into(), reference: "refs/heads/stable".into(), folder: "native".into() };
    let cancel = AtomicBool::new(false);
    let (_, snapshot) = fetch(&cache, selection, None, &cancel, |_| {}).unwrap();
    let commit = snapshot.commit.clone();
    std::fs::remove_dir_all(&remote).unwrap();

    let locator = format!("{PREFIX}{}", serde_json::to_string(&snapshot).unwrap());
    let saved = json!([{"source": "git-shared", "path": locator, "name": "Native Parts Demo"}]).to_string();

    let mut app = PcbApp { library_sources: crate::native_sources::Sources::restore(Some(saved)), ..Default::default() };
    app.set_git_test_cache(cache.clone());
    app.set_git_cache_lease(Some(CacheLease::open(cache).unwrap()));
    // Load a live non-Git source under the same ID before startup completes.
    let live_docs = pcbcraft_engine::library::sources::Documents::from([
        ("library.json".into(), json!({"format":"pcbcraft-library/1","id":"live-temp","name":"Live Temp Library","license":"MIT"}).to_string()),
        (
            "symbols/resistor.json".into(),
            include_str!("../../../../examples/native-parts/symbols/resistor.json").replace("native-parts-demo", "live-temp"),
        ),
    ]);
    app.session.execute(pcbcraft_engine::library::sources::LOAD, &json!({"source": "git-shared", "documents": live_docs})).unwrap();

    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).with_max_steps(40).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    h.state_mut().run_window_command(&ctx, "app.set_workspace", &json!({"view": view, "workspace": "library"})).unwrap();
    h.state_mut().views.active.library.as_mut().unwrap().source = Some("git-shared".into());
    h.run();

    // The live occupant is displayed without falsely attributing "Available offline (cached)"
    // to the saved Git snapshot.
    assert!(h.query_by_label(&format!("Revision {commit} (refs/heads/stable) · Available offline (cached)")).is_none());
    assert!(h.query_by_label("Loaded in session").is_some());
    assert!(h.query_by_label(&format!("Saved Git connection: Revision {commit} (refs/heads/stable) · Superseded by live source")).is_some());

    // Removing the live occupant via the engine lets the saved Git snapshot restore offline, and
    // only then does the header report it as "Available offline (cached)".
    h.state_mut().session.execute(pcbcraft_engine::library::sources::REMOVE, &json!({"source": "git-shared"})).unwrap();
    let start = std::time::Instant::now();
    loop {
        h.step();
        if !h.state().library_sources.busy() && h.state().session.libraries().has_available_source("git-shared") {
            break;
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(10), "timed out waiting for offline restore after live occupant removal");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    h.run();
    assert!(h.query_by_label(&format!("Revision {commit} (refs/heads/stable) · Available offline (cached)")).is_some());
}

/// Copy a library folder tree, for a test that changes it on disk.
#[allow(clippy::unwrap_used)]
fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A live `app.library_source` refresh with `wait: true` replies only once the source has
/// reloaded, with its counts, or with the load error, with or without a Library pane; `wait` is
/// refused for other actions and for a source with no registered folder, which would open the
/// picker.
#[test]
#[allow(clippy::unwrap_used)]
fn waited_library_refresh_replies_with_counts_or_the_load_error() {
    use std::time::{Duration, Instant};
    let ctx = egui::Context::default();
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    app.place_library_workspace(&ctx, Placement::Here).unwrap();
    let view = app.views.active.id().0;
    let temp = tempfile::tempdir().unwrap();
    let shelf = temp.path().join("shelf");
    copy_tree(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts")), &shelf);
    app.run_window_command(&ctx, "app.library_source", &json!({"view":view,"action":"add","path":shelf.to_str().unwrap()})).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.library_sources.busy() && Instant::now() < deadline {
        app.poll_library_sources(&ctx);
        std::thread::sleep(Duration::from_millis(2));
    }
    let source = app.library_sources.registered.iter().find(|r| r.path == shelf.to_str().unwrap()).unwrap().source.clone();
    let catalog_row = |app: &PcbApp| app.session.libraries().inspect().as_array().unwrap().iter().find(|s| s["source"] == source).cloned().unwrap();
    let footprints = catalog_row(&app)["footprints"].as_u64().unwrap();
    assert!(footprints > 0);

    // Drive one waited refresh through the live path and return its reply.
    let refresh = |app: &mut PcbApp, params: Value| {
        let body = json!({"method":"engine.execute","params":{"command":"app.library_source","params":params,"inspect":false}});
        let (replies, _cancel) = app.begin_test_live_request(&ctx, body);
        let held = app.library_sources.busy();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(reply) = replies.try_recv() {
                return (held, reply);
            }
            assert!(Instant::now() < deadline, "the waited refresh never replied");
            app.poll_remote_library_waits(&ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
    };

    // One footprint fewer on disk: the reply carries the reloaded counts, not the old ones. A
    // script refreshes without a Library pane, so this one names no view.
    let removed = std::fs::read_dir(shelf.join("footprints")).unwrap().next().unwrap().unwrap().path();
    std::fs::remove_file(&removed).unwrap();
    let (held, reply) = refresh(&mut app, json!({"action":"refresh","source":source,"wait":true}));
    assert!(held, "the reply was not held while the source reloaded: {reply}");
    let loaded = &reply["result"]["library_source"];
    assert_eq!(loaded["state"], "available", "{reply}");
    assert_eq!(loaded["source"], source.as_str());
    assert_eq!(loaded["footprints"], footprints - 1, "{reply}");
    assert_eq!(loaded["footprints"], catalog_row(&app)["footprints"]);
    assert_eq!(loaded["models"], catalog_row(&app)["models"]);
    assert!(!app.library_sources.busy());

    // A folder that no longer reads as a library: the error is the load failure.
    std::fs::remove_file(shelf.join("library.json")).unwrap();
    let (_, reply) = refresh(&mut app, json!({"view":view,"action":"refresh","source":source,"wait":true}));
    let error = reply["error"].as_str().unwrap_or_default();
    assert!(error.contains("did not reload"), "{reply}");
    assert_eq!(reply["code"], "unavailable", "{reply}");

    for (params, reason) in [
        (json!({"view":view,"action":"remove","source":source,"wait":true}), "wait applies only to refresh"),
        (json!({"view":view,"action":"refresh","source":"no-such-source","wait":true}), "registered on this desktop"),
        (json!({"action":"refresh","source":"no-such-source","wait":true}), "Unknown library source"),
    ] {
        let error = app.run_window_command(&ctx, "app.library_source", &params).unwrap_err();
        assert!(error.contains(reason), "{params}: {error}");
    }
    assert!(app.library_sources.registered.iter().any(|r| r.source == source), "a refused wait must not remove the source");
}

/// An app with a copy of the native parts example added as a registered library folder: the
/// app, the folder's temporary parent and the source ID.
#[allow(clippy::unwrap_used)]
fn app_with_registered_shelf(ctx: &egui::Context) -> (PcbApp, tempfile::TempDir, String) {
    use std::time::{Duration, Instant};
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    app.place_library_workspace(ctx, Placement::Here).unwrap();
    let view = app.views.active.id().0;
    let temp = tempfile::tempdir().unwrap();
    let shelf = temp.path().join("shelf");
    copy_tree(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts")), &shelf);
    app.run_window_command(ctx, "app.library_source", &json!({"view":view,"action":"add","path":shelf.to_str().unwrap()})).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.library_sources.busy() && Instant::now() < deadline {
        app.poll_library_sources(ctx);
        std::thread::sleep(Duration::from_millis(2));
    }
    let source = app.library_sources.registered.iter().find(|r| r.path == shelf.to_str().unwrap()).unwrap().source.clone();
    (app, temp, source)
}

/// A refresh without a Library pane needs a folder registered on this desktop with or without
/// `wait`: a source in the catalog without one (loaded through the engine) is refused before any
/// read starts, so it can never open a folder picker nobody can answer (review of #1819).
#[test]
#[allow(clippy::unwrap_used)]
fn view_less_refresh_needs_a_registered_folder_with_or_without_wait() {
    let ctx = egui::Context::default();
    let mut app = PcbApp::default();
    app.run("project.new", &json!({}));
    let source = pcbcraft_storage::library::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts"))).unwrap();
    app.session.install_library_source("loaded-only", Arc::new(source)).unwrap();
    assert!(app.session.libraries().has_available_source("loaded-only"));
    for params in [json!({"action":"refresh","source":"loaded-only"}), json!({"action":"refresh","source":"loaded-only","wait":true})] {
        let error = app.run_window_command(&ctx, "app.library_source", &params).unwrap_err();
        assert!(error.contains("registered on this desktop") && error.contains("ask for a folder"), "{params}: {error}");
        assert!(!app.library_sources.busy(), "{params}: no read or picker may start");
        assert!(matches!(app.dialog, Dialog::None), "{params}");
    }
    assert!(app.session.libraries().has_available_source("loaded-only"), "the refused refresh leaves the source alone");
}

/// A waited refresh reports the outcome of the read it started, even when another read of the
/// same source starts before the reply is built and shows `Loading…` (review of #1819).
#[test]
#[allow(clippy::unwrap_used)]
fn waited_refresh_reports_its_own_read_after_another_read_starts() {
    use std::time::{Duration, Instant};
    let ctx = egui::Context::default();
    let (mut app, _temp, source) = app_with_registered_shelf(&ctx);
    let footprints = app.session.libraries().inspect().as_array().unwrap().iter().find(|s| s["source"] == source).unwrap()["footprints"].clone();
    let body = json!({"method":"engine.execute","params":{"command":"app.library_source",
        "params":{"action":"refresh","source":source,"wait":true},"inspect":false}});
    let (replies, _cancel) = app.begin_test_live_request(&ctx, body);
    let (ticket, _) = app.library_sources.running_read().unwrap();
    // Finish this refresh's read without answering it yet, then start another read.
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.library_sources.finished_reads() < ticket {
        assert!(Instant::now() < deadline, "the refresh never finished");
        app.poll_library_sources(&ctx);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(replies.try_recv().is_err(), "nothing answered the request yet");
    let release = app.library_sources.hold_refresh_for_test(&source, app.session.libraries().generation());
    assert_eq!(app.library_sources.statuses.get(&source).map(String::as_str), Some("Loading…"));
    app.poll_remote_library_waits(&ctx);
    let reply = replies.try_recv().unwrap();
    assert_eq!(reply["result"]["library_source"]["state"], "available", "{reply}");
    assert_eq!(reply["result"]["library_source"]["footprints"], footprints, "{reply}");
    release();
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.library_sources.busy() {
        assert!(Instant::now() < deadline, "the second read never finished");
        app.poll_library_sources(&ctx);
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Refresh without a Library pane reloads only a local folder: it never fetches a registered Git
/// connection, takes no Git target fields, and `wait` is refused for Git connections and for the
/// `git` and `cancel_git` actions before anything starts (review of #1819).
#[test]
#[allow(clippy::unwrap_used)]
fn view_less_and_waited_refresh_never_start_git_work() {
    let ctx = egui::Context::default();
    let (mut app, _temp, shelf) = app_with_registered_shelf(&ctx);
    let view = app.views.active.id().0;
    let locator = format!(
        "{}{}",
        crate::native_sources::git::PREFIX,
        json!({
            "selection": {"origin": "https://example.invalid/shelf.git", "reference": "refs/heads/main", "folder": ""},
            "commit": "a".repeat(40),
            "object": "a".repeat(40),
            "digest": "b".repeat(64)
        })
    );
    app.library_sources.registered.push(crate::native_sources::Registration {
        source: "git-shelf".into(),
        path: locator,
        name: "Git shelf".into(),
        writable: false,
    });
    let git = json!({"origin":"https://example.invalid/other.git","reference":"refs/heads/main"});
    for (params, reason) in [
        (json!({"action":"refresh","source":"git-shelf"}), "`git-shelf` is a Git connection, so refresh it from a Library pane"),
        (json!({"action":"refresh","source":"git-shelf","wait":true}), "`git-shelf` is a Git connection, so refresh it from a Library pane"),
        (json!({"view":view,"action":"refresh","source":"git-shelf","wait":true}), "wait applies only to refreshing a local library folder"),
        (json!({"view":view,"action":"git","origin":git["origin"],"reference":git["reference"],"wait":true}), "wait applies only to refresh"),
        (json!({"view":view,"action":"cancel_git","wait":true}), "wait applies only to refresh"),
        (json!({"action":"refresh","source":shelf,"origin":git["origin"]}), "origin, reference and folder to git"),
        (json!({"action":"refresh","source":shelf,"reference":git["reference"]}), "origin, reference and folder to git"),
        (json!({"action":"refresh","source":shelf,"folder":"parts"}), "origin, reference and folder to git"),
    ] {
        let error = app.run_window_command(&ctx, "app.library_source", &params).unwrap_err();
        assert!(error.contains(reason), "{params}: {error}");
        assert!(!app.library_sources.busy(), "{params}: no read or fetch may start");
        assert!(matches!(app.dialog, Dialog::None), "{params}");
    }
    assert_eq!(app.library_sources.registered.iter().filter(|r| r.source == "git-shelf" || r.source == shelf).count(), 2);
}

/// A waited refresh's counts come from the read it started, as its state does: a second refresh
/// of the same source that finishes, with one footprint fewer, before the held reply is built
/// doesn't change the first reply. The catalog itself has the second read's count (review of
/// #1819).
#[test]
#[allow(clippy::unwrap_used)]
fn waited_refresh_counts_come_from_its_own_read() {
    use std::time::{Duration, Instant};
    let ctx = egui::Context::default();
    let (mut app, temp, source) = app_with_registered_shelf(&ctx);
    let footprints = |app: &PcbApp| {
        app.session.libraries().inspect().as_array().unwrap().iter().find(|s| s["source"] == source).unwrap()["footprints"].as_u64().unwrap()
    };
    let before = footprints(&app);
    let finish = |app: &mut PcbApp| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.library_sources.busy() {
            assert!(Instant::now() < deadline, "the read never finished");
            app.poll_library_sources(&ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    let body = json!({"method":"engine.execute","params":{"command":"app.library_source",
        "params":{"action":"refresh","source":source,"wait":true},"inspect":false}});
    let (replies, _cancel) = app.begin_test_live_request(&ctx, body);
    finish(&mut app);
    assert!(replies.try_recv().is_err(), "nothing answered the request yet");
    // A second refresh, without wait, rereads the folder with one footprint removed.
    let shelf = temp.path().join("shelf");
    let removed = std::fs::read_dir(shelf.join("footprints")).unwrap().next().unwrap().unwrap().path();
    std::fs::remove_file(&removed).unwrap();
    app.run_window_command(&ctx, "app.library_source", &json!({"action":"refresh","source":source})).unwrap();
    finish(&mut app);
    assert_eq!(footprints(&app), before - 1, "the second read reloaded the folder");
    app.poll_remote_library_waits(&ctx);
    let reply = replies.try_recv().unwrap();
    assert_eq!(reply["result"]["library_source"]["state"], "available", "{reply}");
    assert_eq!(reply["result"]["library_source"]["footprints"], before, "{reply}");

    // An ordinary waited refresh reports the folder as it is now.
    let body = json!({"method":"engine.execute","params":{"command":"app.library_source",
        "params":{"action":"refresh","source":source,"wait":true},"inspect":false}});
    let (replies, _cancel) = app.begin_test_live_request(&ctx, body);
    finish(&mut app);
    app.poll_remote_library_waits(&ctx);
    let reply = replies.try_recv().unwrap();
    assert_eq!(reply["result"]["library_source"]["state"], "available", "{reply}");
    assert_eq!(reply["result"]["library_source"]["footprints"], before - 1, "{reply}");
}

/// A waited refresh of a folder that no longer loads reports that read's own failure while the
/// library last loaded stays in use, and a waited retry after the folder returns reports the
/// reloaded library and ends the failed read.
#[test]
#[allow(clippy::unwrap_used)]
fn waited_refresh_failure_keeps_the_last_loaded_library_until_a_retry_succeeds() {
    use std::time::{Duration, Instant};
    const NOTE: &str = "Showing the library as last loaded. Refresh to try again.";
    let ctx = egui::Context::default();
    let (mut app, temp, source) = app_with_registered_shelf(&ctx);
    let row = |app: &PcbApp| app.session.libraries().inspect().as_array().unwrap().iter().find(|s| s["source"] == source).cloned().unwrap();
    let loaded = row(&app);
    let refresh = |app: &mut PcbApp| {
        let body = json!({"method":"engine.execute","params":{"command":"app.library_source",
            "params":{"action":"refresh","source":source,"wait":true},"inspect":false}});
        let (replies, _cancel) = app.begin_test_live_request(&ctx, body);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(reply) = replies.try_recv() {
                return reply;
            }
            assert!(Instant::now() < deadline, "the waited refresh never replied");
            app.poll_remote_library_waits(&ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
    };

    // The folder stops loading as a library: the reply is this read's failure, with the note.
    let manifest = temp.path().join("shelf/library.json");
    let aside = temp.path().join("library.json.aside");
    std::fs::rename(&manifest, &aside).unwrap();
    let reply = refresh(&mut app);
    assert_eq!(reply["code"], "unavailable", "{reply}");
    let error = reply["error"].as_str().unwrap_or_default();
    assert!(error.contains("did not reload") && error.ends_with(NOTE), "{reply}");
    assert!(app.session.libraries().has_available_source(&source), "the library last loaded stays in use");
    assert_eq!(row(&app), loaded);
    assert!(app.library_sources.kept_last_loaded(app.session.libraries(), &source));
    let followed = crate::window_commands::inspect_editor(&app)["library_sources"]["sources"][source.as_str()].clone();
    assert!(followed.as_str().is_some_and(|status| status.ends_with(NOTE)), "{followed}");

    // The folder returns with one footprint fewer: the retry reports the folder as it is now, not
    // the library that was kept, and nothing of the failure stays.
    let removed = std::fs::read_dir(temp.path().join("shelf/footprints")).unwrap().next().unwrap().unwrap().path();
    std::fs::remove_file(&removed).unwrap();
    std::fs::rename(&aside, &manifest).unwrap();
    let reply = refresh(&mut app);
    let reloaded = &reply["result"]["library_source"];
    let footprints = loaded["footprints"].as_u64().unwrap() - 1;
    assert_eq!(reloaded["state"], "available", "{reply}");
    assert_eq!(reloaded["footprints"], footprints, "{reply}");
    assert_eq!(row(&app)["footprints"], footprints);
    assert_eq!(app.library_sources.statuses[&source], "Available");
    assert!(!app.library_sources.kept_last_loaded(app.session.libraries(), &source));
}

/// With no project open, a refresh of a registered local folder can be followed in
/// `inspect_editor.library_sources`: `reading` names the source while it reloads, then is
/// null, and its status goes from `Loading…` to `Available` (review of #1819).
#[test]
#[allow(clippy::unwrap_used)]
fn folder_refresh_is_followed_in_inspect_editor_without_a_project() {
    use std::time::{Duration, Instant};
    let ctx = egui::Context::default();
    let mut app = PcbApp::default();
    assert!(app.session.project().is_none());
    let temp = tempfile::tempdir().unwrap();
    let shelf = temp.path().join("shelf");
    copy_tree(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-parts")), &shelf);
    app.library_sources.registered.push(crate::native_sources::Registration {
        source: "shelf".into(),
        path: shelf.to_str().unwrap().into(),
        name: "Shelf".into(),
        writable: true,
    });
    let release = app.library_sources.hold_refresh_for_test("shelf", app.session.libraries().generation());
    let status = |app: &PcbApp| crate::window_commands::inspect_editor(app)["library_sources"].clone();
    assert_eq!(status(&app), json!({"reading":"shelf","sources":{"shelf":"Loading…"}}));
    release();
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.library_sources.busy() {
        assert!(Instant::now() < deadline, "the held read never finished");
        app.poll_library_sources(&ctx);
        std::thread::sleep(Duration::from_millis(2));
    }
    app.run_window_command(&ctx, "app.library_source", &json!({"action":"refresh","source":"shelf"})).unwrap();
    assert_eq!(status(&app)["reading"], "shelf");
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.library_sources.busy() {
        assert!(Instant::now() < deadline, "the refresh never finished");
        app.poll_library_sources(&ctx);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(status(&app), json!({"reading":null,"sources":{"shelf":"Available"}}));
    assert!(app.session.project().is_none());
}
