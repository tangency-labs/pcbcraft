//! Import Artwork dialog: Home, the File menu and the Draw ribbon open it, its controls publish
//! live targets, the preview is a dry run, and Import adds the artwork as one undo step.

use super::*;
use pcbcraft_chrome::units::Unit;
use pcbcraft_engine::{board::setup::LayerPurpose, schematic::Point};

/// A 20 mm × 10 mm rectangle in millimetre user units.
const RECT: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="20mm" height="10mm" viewBox="0 0 20 10"><rect width="20" height="10"/></svg>"#;
/// An open path, which can't become a board outline.
const OPEN: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="20mm" height="10mm" viewBox="0 0 20 10"><path d="M0 0 L20 0 L20 10"/></svg>"#;

/// Check that live automation can discover a control.
fn assert_handle(h: &mut Harness<'_, PcbApp>, handle: &str) {
    let ctx = h.ctx.clone();
    let targets = h.state_mut().automation_command(&ctx, "ui.handles", &json!({"window":0})).unwrap();
    assert!(targets["handles"].as_array().unwrap().iter().any(|target| target["name"] == handle), "missing {handle} in {targets}");
}

/// Resolve a live handle to its displayed position and send an ordinary pointer click.
fn click_handle(h: &mut Harness<'_, PcbApp>, handle: &str) {
    let ctx = h.ctx.clone();
    let point = h.state_mut().automation_command(&ctx, "ui.at", &json!({"window":0,"handle":handle})).unwrap();
    let at = egui::pos2(point["x"].as_f64().unwrap() as f32, point["y"].as_f64().unwrap() as f32);
    h.hover_at(at);
    h.run_steps(1);
    let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([button(true), button(false)]);
    h.run_steps(2);
    h.run();
}

/// A new project with a board, observed by live automation, in millimetres.
fn project<'a>() -> Harness<'a, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400.0, 1200.0));
    h.state_mut().automation.observing = true;
    h.state_mut().preferences.units = Unit::Mm;
    h.state_mut().run("project.new", &json!({"create_board": true}));
    h.run();
    h
}

/// Hand the open dialog a file as the picker would, and return the dialog's target scope.
fn load(h: &mut Harness<'_, PcbApp>, name: &str, text: &str) -> String {
    let Dialog::ArtworkImport(edit) = &mut h.state_mut().dialog else { panic!("Import Artwork isn't open") };
    edit.load_text(name, text);
    let scope = format!("artwork_import:{}", edit.view.0);
    h.run();
    scope
}

/// Drawings on the board's Board Outline layers.
fn outline_drawings(h: &Harness<'_, PcbApp>) -> Vec<Vec<Point>> {
    let project = h.state().session.project().unwrap();
    let board = project.boards().next().unwrap();
    let outline: Vec<uuid::Uuid> = board.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Outline).map(|layer| layer.id).collect();
    board.drawings().into_iter().filter(|drawing| outline.contains(&drawing.layer)).map(|drawing| drawing.points).collect()
}

/// Home › Import Artwork… switches to PCB Layout and opens the dialog; the previewed outline
/// follows the anchor choice without changing the project, and Import replaces the outline in
/// one undo step.
#[test]
fn home_import_previews_then_replaces_the_outline_in_one_undo_step() {
    let mut h = project();
    h.state_mut().show_home();
    h.run();
    assert_handle(&mut h, "home:import_artwork");
    click_handle(&mut h, "home:import_artwork");
    assert!(!h.state().home);
    assert_eq!(h.state().views.active.workspace, Workspace::Board);
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();

    let scope = load(&mut h, "outline.svg", RECT);
    for control in [
        "browse",
        "path",
        "load",
        "format",
        "layer",
        "units",
        "scale",
        "anchor",
        "x",
        "y",
        "tolerance",
        "mirror",
        "replace_outline",
        "skip_unsupported",
        "ok",
        "cancel",
    ] {
        assert_handle(&mut h, &format!("{scope}:{control}"));
    }
    assert!(h.query_by_label_contains("Preview: 1 drawing, 20 mm × 10 mm. One file unit is 1 mm (").is_some());
    assert_eq!(h.state().session.revision(), revision, "the preview is a dry run");

    click_handle(&mut h, &format!("{scope}:anchor"));
    click_handle(&mut h, &format!("{scope}:anchor:center"));
    click_handle(&mut h, &format!("{scope}:replace_outline"));
    click_handle(&mut h, &format!("{scope}:ok"));
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.revision(), revision + 1);
    let outlines = outline_drawings(&h);
    assert_eq!(outlines.len(), 1, "{outlines:?}");
    let xs: Vec<i64> = outlines[0].iter().map(|point| point.x_nm).collect();
    let ys: Vec<i64> = outlines[0].iter().map(|point| point.y_nm).collect();
    assert_eq!((xs.iter().min(), xs.iter().max()), (Some(&-10_000_000), Some(&10_000_000)));
    assert_eq!((ys.iter().min(), ys.iter().max()), (Some(&-5_000_000), Some(&5_000_000)));

    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_same_content(&before, &h.state().session.snapshot().unwrap());
}

/// The File menu and the Draw ribbon open the same dialog. An open contour on Board Outline
/// shows the engine's refusal, keeps Import disabled and changes nothing.
#[test]
fn file_menu_and_ribbon_open_the_dialog_and_refusals_change_nothing() {
    let mut h = project();
    click(&mut h, "File");
    assert_handle(&mut h, "file:import_artwork");
    click_handle(&mut h, "file:import_artwork");
    assert!(matches!(h.state().dialog, Dialog::ArtworkImport(_)));
    let scope = load(&mut h, "open.svg", OPEN);
    let revision = h.state().session.revision();
    assert!(h.query_by_label_contains("an open contour runs from").is_some());
    assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Import").accesskit_node().is_disabled(), "Import stays disabled");
    assert_eq!(h.state().session.revision(), revision);
    click_handle(&mut h, &format!("{scope}:cancel"));
    assert!(matches!(h.state().dialog, Dialog::None));

    click_tab(&mut h, "Draw");
    click(&mut h, "Import SVG or DXF artwork or a board outline");
    assert!(matches!(h.state().dialog, Dialog::ArtworkImport(_)));
}

/// The handle's published target, if it is drawn and not clipped away.
fn target(h: &mut Harness<'_, PcbApp>, handle: &str) -> Option<Value> {
    let ctx = h.ctx.clone();
    let targets = h.state_mut().automation_command(&ctx, "ui.handles", &json!({"window":0})).unwrap();
    targets["handles"].as_array().unwrap().iter().find(|target| target["name"] == handle).cloned()
}

/// In a window shorter than the dialog, Import and Cancel stay in the fixed footer, inside the
/// window, while the fields scroll; a reopened dialog starts scrolled back to its file row.
#[test]
fn footer_stays_visible_in_a_short_window_and_reopening_scrolls_to_the_top() {
    let mut h = project();
    let size = egui::vec2(1000.0, 560.0);
    h.set_size(size);
    h.state_mut().open_artwork_import();
    h.run();
    let scope = load(&mut h, "outline.svg", RECT);
    for control in ["ok", "cancel"] {
        let handle = format!("{scope}:{control}");
        let found = target(&mut h, &handle).unwrap_or_else(|| panic!("{handle} isn't visible"));
        let ctx = h.ctx.clone();
        let at = h.state_mut().automation_command(&ctx, "ui.at", &json!({"window":0,"handle":handle})).unwrap();
        let y = at["y"].as_f64().unwrap() as f32;
        assert!(y > 0.0 && y < size.y, "{handle} at y {y} is outside the {size:?} window: {found}");
    }
    assert_eq!(target(&mut h, &format!("{scope}:ok")).unwrap()["enabled"], true, "the previewed import can run");

    // Scroll the body down until the file row is clipped away.
    let ctx = h.ctx.clone();
    let field = h.state_mut().automation_command(&ctx, "ui.at", &json!({"window":0,"handle":format!("{scope}:browse")})).unwrap();
    h.hover_at(egui::pos2(field["x"].as_f64().unwrap() as f32, field["y"].as_f64().unwrap() as f32));
    h.run();
    h.event(egui::Event::MouseWheel {
        source: egui::MouseWheelSource::Unknown,
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, -40.0),
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::NONE,
    });
    h.run();
    assert!(target(&mut h, &format!("{scope}:browse")).is_none(), "the body scrolled past the file row");
    assert!(target(&mut h, &format!("{scope}:ok")).is_some(), "Import stays in the footer while the body scrolls");

    click_handle(&mut h, &format!("{scope}:cancel"));
    assert!(matches!(h.state().dialog, Dialog::None));
    h.state_mut().open_artwork_import();
    h.run();
    assert!(target(&mut h, &format!("{scope}:browse")).is_some(), "a reopened dialog starts at its file row");
}
