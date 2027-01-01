//! Drives the real window through its accessibility tree, with clicks and keys, no GPU needed.

use egui::{Key, Modifiers};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::{Value, json};

use super::*;

mod annotation_review;
mod arrange_circle;
mod artwork_import;
#[cfg(not(target_arch = "wasm32"))]
mod assembly_export;
#[cfg(not(target_arch = "wasm32"))]
mod autosave;
#[cfg(not(target_arch = "wasm32"))]
mod board_mass;
#[cfg(not(target_arch = "wasm32"))]
mod board_statistics;
mod decoupling_ties;
mod footprint_array;
// The browser build has no Assistant, which both tests expect.
#[cfg(not(target_arch = "wasm32"))]
mod app_bar_utilities;
mod board_arcs;
mod board_colors;
mod board_dimension;
mod board_dimensions;
mod board_drawing;
mod board_dxf;
mod board_fill;
pub(crate) use board_fill::board as fill_harness;
mod board_code;
mod board_layers;
mod board_loop_removal;
mod board_nudge;
mod board_outline_corners;
mod board_outline_dimensions;
pub(crate) mod board_pair_route;
mod board_properties;
mod board_ratsnest;
mod board_ratsnest_nets;
mod board_reference_settings;
mod board_technical_curves;
mod board_test_points;
mod board_track_group;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use board_ratsnest_nets::{ratsnest_nets, two_nets as two_nets_harness};
mod board_tracks;
mod board_update;
mod board_via_nets;
pub(super) mod board_views;
mod board_waivers;
mod board_zones;
#[cfg(not(target_arch = "wasm32"))]
mod browser_folds;
#[cfg(not(target_arch = "wasm32"))]
mod cli_open;
// Command search runs through the live MCP dispatcher, which the browser build has not.
#[cfg(not(target_arch = "wasm32"))]
mod command_search;
mod component_table;
mod copy_layout;
mod designator_locks;
#[cfg(not(target_arch = "wasm32"))]
mod detached_editors;
mod dialog_footers;
mod dialog_labels;
mod display_units;
#[cfg(not(target_arch = "wasm32"))]
mod easyeda_import;
mod editor_views;
mod enter_places;
#[cfg(not(target_arch = "wasm32"))]
mod example_projects;
mod fabrication_check;
mod footprint_assignment;
#[cfg(not(target_arch = "wasm32"))]
mod frame_rate;
mod grab;
mod grid_snap;
mod grid_spacing;
mod group_grab;
pub(super) mod hierarchy;
#[cfg(not(target_arch = "wasm32"))]
mod home_gerber_viewer;
mod inspection_selection;
mod issue_report;
#[cfg(not(target_arch = "wasm32"))]
mod kicad_import;
mod label_pins;
#[cfg(not(target_arch = "wasm32"))]
pub(super) mod manufacturing;
mod mirror;
mod multiple_sheets;
mod multiunit;
mod net_appearance;
#[cfg(not(target_arch = "wasm32"))]
mod net_inspector_query;
mod net_labels;
mod no_connect;
mod optional_board;
mod panel_docking;
mod pin_pad_counterparts;
mod power_tree;
mod preview_style;
mod project_template;
mod rating_rules;
#[cfg(not(target_arch = "wasm32"))]
mod recent_projects;
mod redo_shortcut;
mod replace_text;
mod ribbon;
mod save_changes;
mod selection_filters;
mod selection_move;
mod sheet_graphics;
mod sheet_parameters;
mod sheet_split;
mod sheet_text;
mod split_editors;
#[cfg(not(target_arch = "wasm32"))]
mod symbol_alignment;
mod symbol_overlap;
mod tool_modes;
mod unit_swap;
mod wire_cleanup;
mod zoom;

/// Compare restored authored state while preserving the allocation metadata retained by Undo.
/// Rejected commands, cancelled gestures and no-ops must still use exact snapshot comparisons.
pub(crate) fn assert_same_content(expected: &Arc<pcbcraft_engine::Project>, actual: &Arc<pcbcraft_engine::Project>) {
    let mut expected = pcbcraft_engine::persistence::encode_documents(expected.clone()).unwrap();
    let mut actual = pcbcraft_engine::persistence::encode_documents(actual.clone()).unwrap();
    let normalize = |documents: &mut pcbcraft_engine::persistence::Documents| {
        let mut entry: Value = serde_json::from_slice(&documents["project.json"]).unwrap();
        let watermark = entry.as_object_mut().unwrap().remove("numeric_id_high_water").and_then(|value| value.as_u64()).unwrap_or(0);
        documents.insert("project.json".into(), serde_json::to_vec(&entry).unwrap());
        watermark
    };
    let previous_watermark = normalize(&mut expected);
    let current_watermark = normalize(&mut actual);
    assert!(current_watermark >= previous_watermark);
    assert_eq!(actual, expected);
}

/// Reveal the focused pane's actions before inspecting or clicking a header button.
pub(super) fn hover_focused_header(h: &mut Harness<'_, PcbApp>) {
    let app = h.state();
    let id = app.views.active.id();
    let pane = app.views.hosts[&app.views.host].rects.iter().find(|(key, _)| *key == id).unwrap().1;
    let header = h.get_all_by_label(&app.view_title(id)).find(|node| pane.contains(node.rect().center())).unwrap().rect();
    h.hover_at(header.center());
    h.run();
}

/// Start editor-control fixtures in explicit one-shot placement without the filter overlay.
/// Tool-mode tests exercise shipped repeating defaults separately.
/// Filter tests opt in explicitly; startup tests exercise the real constructor and visible defaults.
pub(super) fn harness<'a>() -> Harness<'a, PcbApp> {
    let mut app = PcbApp::default();
    app.parts.set_repeat(false);
    for view in app.views.all_mut() {
        view.filters_open = false;
    }
    let mut harness =
        Harness::builder().with_max_steps(64).with_size(egui::vec2(1000.0, 700.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    harness.run();
    harness
}

/// Every fill and stroke colour of the shapes a frame painted, including nested shapes, mesh
/// vertices and text, for checking which palette really reached the screen.
pub(crate) fn painted_colors(output: &egui::FullOutput) -> Vec<egui::Color32> {
    fn walk(shape: &egui::Shape, out: &mut Vec<egui::Color32>) {
        let solid = |color: &egui::epaint::ColorMode| match color {
            egui::epaint::ColorMode::Solid(color) => Some(*color),
            egui::epaint::ColorMode::UV(_) => None,
        };
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| walk(shape, out)),
            egui::Shape::Rect(rect) => out.extend([rect.fill, rect.stroke.color]),
            egui::Shape::Circle(circle) => out.extend([circle.fill, circle.stroke.color]),
            egui::Shape::Ellipse(ellipse) => out.extend([ellipse.fill, ellipse.stroke.color]),
            egui::Shape::LineSegment { stroke, .. } => out.push(stroke.color),
            egui::Shape::Path(path) => out.extend([Some(path.fill), solid(&path.stroke.color)].into_iter().flatten()),
            egui::Shape::Mesh(mesh) => out.extend(mesh.vertices.iter().map(|vertex| vertex.color)),
            egui::Shape::Text(text) => out.extend([Some(text.fallback_color), text.override_text_color].into_iter().flatten()),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for clipped in &output.shapes {
        walk(&clipped.shape, &mut out);
    }
    out
}

/// Exercise the same constructor used by both launchers, with no saved application settings.
pub(super) fn startup_harness<'a>() -> Harness<'a, PcbApp> {
    let mut harness = Harness::builder().with_max_steps(64).with_size(egui::vec2(1000.0, 700.0)).build_eframe(|cc| PcbApp::new(cc));
    harness.run();
    harness
}

/// Copy the `examples/dual-led` folder project into a new temporary directory and return the
/// directory, which must be kept alive while the copy is in use, and the copy's `project.json`.
/// Opening a folder takes its save lock without waiting, so tests that run in parallel must not
/// open the shared example folder itself: whichever opens second fails to lock it and keeps its
/// previous project.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn dual_led_copy() -> (tempfile::TempDir, std::path::PathBuf) {
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/dual-led");
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("dual-led");
    let mut pending = vec![(source, root.clone())];
    while let Some((from, to)) = pending.pop() {
        std::fs::create_dir(&to).unwrap();
        for entry in std::fs::read_dir(&from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                pending.push((entry.path(), target));
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }
    (dir, root.join("project.json"))
}

/// Click the named control and run the frame that handles the action. A control that is not
/// fully visible, such as a tool past the end of a narrow ribbon or one scrolled under the
/// ribbon's left edge, is first scrolled into view as a person would; fully visible controls are
/// clicked at once, so no extra frame can change the UI.
pub(super) fn click(harness: &mut Harness<'_, PcbApp>, label: &str) {
    queue_click(harness, label);
    harness.run();
}

/// Toggle the Net Inspector from its home on the View tab's Panels group, then return to the
/// first ribbon tab.
pub(super) fn toggle_net_inspector(harness: &mut Harness<'_, PcbApp>) {
    click(harness, "View");
    click_ribbon(harness, "Toggle Net Inspector", "Panels", "Nets");
    click(harness, "Capture");
}

/// Hover a point, then press and release the primary button there in one frame, as a native
/// click arrives; the harness queue would otherwise split the two over separate frames.
pub(super) fn same_frame_click(harness: &mut Harness<'_, PcbApp>, at: egui::Pos2) {
    harness.hover_at(at);
    harness.run();
    let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    harness.input_mut().events.extend([button(true), button(false)]);
    harness.run();
}

/// Bring the named control into view and queue its click so the caller can wait for the result.
pub(super) fn queue_click(harness: &mut Harness<'_, PcbApp>, label: &str) {
    let layout = label.strip_prefix("Arrangement ").filter(|name| *name != "name");
    if (layout.is_some() || label == "New arrangement") && harness.query_by_label(label).is_none() {
        harness.get_by_label("File").click();
        harness.run();
        harness.get_by_label("Layouts").hover();
        harness.run();
    }
    let label = if let Some(name) = layout {
        harness.get_by_role_and_label(egui::Role::RadioButton, name).hover();
        harness.run();
        "Activate"
    } else {
        label
    };
    if !fully_visible(harness, label) {
        harness.get_by_label(label).scroll_to_me();
        harness.run();
    }
    harness.get_by_label(label).click();
}

/// Run a ribbon command by its description when its button is on the row. Otherwise the
/// narrow ribbon has folded it, into its group's drop-down or the » menu: reveal it by its
/// target name `toolbar:GROUP:LABEL`, which opens the menu holding it, and pick its row.
pub(super) fn click_ribbon(harness: &mut Harness<'_, PcbApp>, description: &str, group: &str, label: &str) {
    if harness.query_by_label(description).is_some() {
        harness.get_by_label(description).click();
    } else {
        pcbcraft_chrome::automation::request_reveal(&harness.ctx, egui::ViewportId::ROOT, &format!("toolbar:{group}:{label}"));
        harness.run();
        harness.get_all_by_label(label).last().unwrap_or_else(|| panic!("{group}: no {label} row")).click();
    }
    harness.run();
}

/// Click the theme card `name` in Preferences. The filter buttons above the cards share the
/// names Light and Dark, so the card is found by its radio role.
fn click_theme_card(harness: &mut Harness<'_, PcbApp>, name: &str) {
    harness.get_by_role_and_label(egui::accesskit::Role::RadioButton, name).click();
    harness.run();
}

/// Whether a ribbon command is enabled, read from its button on the row or, when the ribbon
/// folds it, from its published folded target `toolbar:GROUP:LABEL`. Folded commands are
/// collected only while UI automation observes the window, so this turns observing on.
pub(super) fn ribbon_enabled(harness: &mut Harness<'_, PcbApp>, description: &str, group: &str, label: &str) -> bool {
    if let Some(node) = harness.query_by_label(description) {
        return !node.accesskit_node().is_disabled();
    }
    harness.state_mut().automation.observing = true;
    harness.run();
    let name = format!("toolbar:{group}:{label}");
    let targets = pcbcraft_chrome::automation::targets(&harness.ctx);
    pcbcraft_chrome::automation::folded(&harness.ctx, &targets)
        .into_iter()
        .find(|folded| folded.name == name)
        .unwrap_or_else(|| panic!("{name} is neither on the ribbon nor folded"))
        .enabled
}

/// Close a settings form with its footer button, which shares its name with the title bar's X.
pub(super) fn click_footer_close(harness: &mut Harness<'_, PcbApp>) {
    harness.get_all_by_role_and_label(egui::Role::Button, "Close").last().unwrap().click();
    harness.run();
}

/// Select an actual ribbon tab when a Browser row has the same visible label.
pub(super) fn click_tab(harness: &mut Harness<'_, PcbApp>, label: &str) {
    harness.get_by_role_and_label(egui::Role::Tab, label).click();
    harness.run();
}

/// Whether the named control lies wholly inside the window and inside every enclosing container
/// that clips its children. Scroll areas report their visible viewport through
/// `pcbcraft_chrome::workspace::describe_scroll_viewport`; one that doesn't is judged by the
/// window alone.
pub(super) fn fully_visible(harness: &Harness<'_, PcbApp>, label: &str) -> bool {
    let node = harness.get_by_label(label);
    let rect = node.rect();
    let ppp = f64::from(harness.ctx.pixels_per_point());
    let mut ancestor = node.accesskit_node().parent();
    let mut visible = harness.ctx.content_rect().contains_rect(rect);
    while let Some(container) = ancestor {
        if container.clips_children()
            && let Some(bounds) = container.bounding_box()
        {
            let clip = egui::Rect::from_min_max(
                egui::pos2((bounds.x0 / ppp) as f32, (bounds.y0 / ppp) as f32),
                egui::pos2((bounds.x1 / ppp) as f32, (bounds.y1 / ppp) as f32),
            );
            visible &= clip.contains_rect(rect);
        }
        ancestor = container.parent();
    }
    visible
}

/// Open a Browser row through its explicit context action, retaining ordinary click semantics.
pub(super) fn open_browser_row(harness: &mut Harness<'_, PcbApp>, label: &str, action: &str) {
    harness.get_by_label(label).scroll_to_me();
    harness.run();
    harness.get_by_label(label).click_secondary();
    harness.run();
    click(harness, action);
}

/// Open the menu before activating its item in a separate frame.
fn choose(harness: &mut Harness<'_, PcbApp>, menu: &str, item: &str) {
    click(harness, menu);
    click(harness, item);
}

/// Select a catalog item and confirm it before using the canvas placement tool.
fn select_symbol(harness: &mut Harness<'_, PcbApp>, name: &str) {
    harness.get_by_label(name).scroll_to_me();
    harness.run();
    harness.get_by_label(name).click();
    harness.run();
    click(harness, "Place");
}

/// Create through the File menu, then give editing fixtures their fixed zoom and origin.
/// Startup tests use the Home card directly to exercise the shipped initial framing.
fn new_project(harness: &mut Harness<'_, PcbApp>) {
    choose(harness, "File", "New Project");
    harness.state_mut().views.active.camera = canvas_camera::Camera::default();
    harness.run();
}

/// Home's schematic start card, distinct from the New Project navigation row.
pub(super) fn new_project_tile<'h>(harness: &'h Harness<'_, PcbApp>) -> egui_kittest::Node<'h> {
    harness.get_by_label("New Schematic")
}

/// Empty the focused name field: select all of it, then delete the selection.
fn clear_name(harness: &mut Harness<'_, PcbApp>) {
    harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
    harness.key_press(Key::Backspace);
    harness.run();
}

/// An empty workspace reached outside Home identifies the missing project.
#[test]
fn the_empty_workspace_reports_no_project() {
    let harness = harness();
    harness.get_by_label("No project open. Choose File, then New Project.");
    assert!(harness.state().session().project().is_none());
}

/// The first frame shows the Home actions, and cancelling Open does not enter the empty editor.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn startup_opens_home_and_cancelled_dialogs_leave_it_visible() {
    let mut harness = startup_harness();
    harness.get_by_label(&format!("v{}", display_version()));
    new_project_tile(&harness);
    harness.get_by_label("Open Project");
    assert!(harness.state().session().project().is_none());
    assert!(harness.query_by_label("Fit schematic").is_none());
    assert!(harness.query_by_label("Close Parts Catalog").is_none());
    assert!(harness.query_by_label("No project open. Choose File, then New Project.").is_none());
    assert!(harness.get_by_label("Save").accesskit_node().is_disabled());

    click(&mut harness, "Open Project");
    recent_projects::finish_file(&mut harness);
    assert_eq!(harness.state().files.inspect(harness.state().session())["last"]["status"], "cancelled");
    assert!(matches!(harness.state().dialog, Dialog::None));
    new_project_tile(&harness);
    assert!(harness.state().home);
    assert!(harness.state().session().project().is_none());
}

/// Build the app as the desktop launcher does, splash included, stepping at 60 frames a second.
/// Construction runs only a few frames, so the splash is still on its first stack.
fn splash_harness<'a>() -> Harness<'a, PcbApp> {
    Harness::builder().with_step_dt(1.0 / 60.0).with_max_steps(4).with_size(egui::vec2(1000.0, 700.0)).build_eframe(|cc| {
        let mut app = PcbApp::new(cc);
        app.set_launch_splash(true);
        app
    })
}

/// Step frames until the splash has gone, and return the input clock when it went.
fn until_the_splash_leaves(harness: &mut Harness<'_, PcbApp>) -> f64 {
    for _ in 0..600 {
        if harness.state().launch_splash.is_none() {
            return harness.ctx.input(|input| input.time);
        }
        harness.step();
    }
    panic!("the splash never left");
}

/// The desktop launcher's splash covers Home and is named for assistive technology; a click
/// skips it mid-stack, and once it has faded Home is the same as a launch without it.
#[test]
fn the_launch_splash_covers_home_until_skipped() {
    let mut harness = splash_harness();
    assert!(harness.state().launch_splash.is_some());
    harness.get_by_label("Loading PCBCraft").click();
    let left = until_the_splash_leaves(&mut harness);
    assert!(left < f64::from(pcbcraft_chrome::loading_mark::COMPLETE_SECONDS), "the skip did not wait for the stack: {left} s");
    harness.run();
    assert!(harness.query_by_label("Loading PCBCraft").is_none());
    assert!(harness.state().home);
    new_project_tile(&harness);
}

/// A shortcut pressed during the splash only skips it, so nothing opens unseen behind it. The
/// same shortcut works as usual once the splash has gone.
#[test]
fn a_shortcut_during_the_launch_splash_only_skips_it() {
    let mut harness = splash_harness();
    harness.step();
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Comma);
    let left = until_the_splash_leaves(&mut harness);
    assert!(left < f64::from(pcbcraft_chrome::loading_mark::COMPLETE_SECONDS), "the key did not skip the splash: left after {left} s");
    assert!(matches!(harness.state().dialog, Dialog::None), "the shortcut reached the window behind the splash");
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Comma);
    harness.run();
    assert!(matches!(harness.state().dialog, Dialog::Preferences(_)));
}

/// Without a skip the splash plays the stack once, holds the logo and leaves by itself.
#[test]
fn the_launch_splash_leaves_after_one_stack() {
    let mut harness = splash_harness();
    let left = until_the_splash_leaves(&mut harness);
    let complete = f64::from(pcbcraft_chrome::loading_mark::COMPLETE_SECONDS);
    assert!(left > complete && left < complete + 1.0, "left after {left} s");
}

/// Creating a project from the initial Home page enters an Untitled schematic through the shared
/// command at once, with no naming dialog. Parts can be placed and undone before any save.
#[test]
fn startup_new_project_enters_the_workspace() {
    let mut harness = startup_harness();
    new_project_tile(&harness).click();
    harness.run();
    assert!(matches!(harness.state().dialog, Dialog::None));
    harness.get_by_label("Fit schematic");
    assert!(harness.query_by_label("Close Parts Catalog").is_none());
    harness.key_press(Key::A);
    harness.run();
    harness.get_by_label("Close Parts Catalog");
    harness.get_by_label("Resistor");
    assert!(harness.query_by_label("Open Project").is_none());
    assert_eq!(harness.state().session().project().unwrap().name, "Untitled");
    assert!(!harness.state().home);
    harness.get_by_label("Unsaved changes");
}

/// New schematics frame their paper without a Fit action, using the settled editor viewport.
/// Initial framing remains presentation state rather than an extra authored edit.
#[test]
fn startup_new_schematic_fits_its_paper() {
    for (size, theme) in [(egui::vec2(1000.0, 700.0), preferences::ThemeChoice::Dark), (egui::vec2(1400.0, 900.0), preferences::ThemeChoice::Light)] {
        let mut h = startup_harness();
        h.set_size(size);
        h.state_mut().preferences.theme = theme;
        h.run();
        new_project_tile(&h).click();
        h.run();
        let canvas = h.get_by_label("Schematic canvas").rect();
        let [min, max] = h.state().session().project().unwrap().page().unwrap().corners();
        let camera = &h.state().views.active.camera;
        let paper = egui::Rect::from_two_pos(camera.screen(min, canvas), camera.screen(max, canvas));
        assert!(canvas.contains_rect(paper), "{paper:?} inside {canvas:?}");
        assert!(paper.width() > canvas.width() / 2.0 || paper.height() > canvas.height() / 2.0);
        assert_eq!(h.state().session().revision(), 1);
    }
}

/// The inspector never reserves space for the empty workspace, even after undoing project creation.
#[test]
fn the_empty_workspace_stays_centered_after_undo_with_the_inspector_open() {
    let mut harness = harness();
    let empty = "No project open. Choose File, then New Project.";
    let original = harness.get_by_label(empty).rect().center();
    toggle_net_inspector(&mut harness);
    assert!(harness.query_by_label("Collapse Net Inspector").is_none());

    new_project(&mut harness);
    toggle_net_inspector(&mut harness);
    harness.get_by_label("Collapse Net Inspector");
    click(&mut harness, "Undo");

    assert!(harness.query_by_label("Collapse Net Inspector").is_none());
    assert_eq!(harness.get_by_label(empty).rect().center(), original);
}

/// Creating from the menu opens Untitled without a dialog and leaves Parts available through A.
#[test]
fn a_person_makes_a_project_through_the_menu() {
    let mut harness = harness();
    new_project(&mut harness);
    assert_eq!(harness.state().session().project().unwrap().name, "Untitled");
    assert!(matches!(harness.state().dialog, Dialog::None));
    assert!(harness.query_by_label("Close Parts Catalog").is_none());
    harness.key_press(Key::A);
    harness.run();
    harness.get_by_label("Close Parts Catalog");
}

/// Save As stays disabled without a project and opens the format chooser once a project exists.
#[test]
fn compact_file_menu_keeps_save_as_accessible() {
    let mut harness = harness();
    harness.set_size(egui::vec2(420.0, 520.0));
    harness.run();
    harness.get_by_label("File").click();
    harness.run();
    let save_as = harness.get_by_label("Save As…");
    assert!(save_as.accesskit_node().is_disabled());
    assert!(save_as.rect().right() <= 420.0);
    save_as.click();
    harness.run();
    assert!(matches!(harness.state().dialog, Dialog::None));
    harness.key_press(Key::Escape);
    harness.run();

    new_project(&mut harness);
    choose(&mut harness, "File", "Save As…");
    harness.get_by_label("Project folder…");
    harness.get_by_label("Packed project (.pc)…");
}

/// The brand and File trigger share the same centerline as the quick actions.
#[test]
fn app_bar_brand_aligns_with_the_controls() {
    let harness = harness();
    let center = |label| harness.get_by_label(label).rect().center().y;
    let file = center("File");
    assert!((center("PCBCraft") - file).abs() <= 1.0);
    assert!((center("Save Project") - file).abs() <= 1.0);
    assert!((center("Preferences") - file).abs() <= 1.0);
}

/// Open Home from the app bar's house button and wait for the page to draw.
fn open_home(harness: &mut Harness<'_, PcbApp>) {
    click(harness, "Home");
    assert!(harness.state().home);
}

/// Home replaces the ribbon and canvas without touching the project, and Escape or the back row
/// return to the same unsaved schematic.
#[test]
fn home_hides_the_workspace_and_returns_to_the_same_project() {
    let mut harness = harness();
    new_project(&mut harness);
    let revision = harness.state().session().revision();
    open_home(&mut harness);
    assert!(harness.query_by_label("Fit schematic").is_none());
    assert!(harness.query_all_by_label("Start").any(|node| node.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)));
    harness.get_by_label("Unsaved changes");

    harness.key_press(Key::Escape);
    harness.run();
    assert!(!harness.state().home);
    harness.get_by_label("Fit schematic");

    open_home(&mut harness);
    click(&mut harness, "Back to Untitled");
    assert!(!harness.state().home);
    assert_eq!(harness.state().session().revision(), revision);
    assert_eq!(harness.state().session().project().unwrap().name, "Untitled");
}

/// The canvas keys stay with the hidden schematic, and undo still reaches the shared history.
#[test]
fn canvas_keys_do_nothing_on_home() {
    let mut harness = harness();
    new_project(&mut harness);
    open_home(&mut harness);
    harness.key_press(Key::A);
    harness.run();
    assert!(matches!(harness.state().dialog, Dialog::None));
    harness.key_press(Key::W);
    harness.run();
    assert!(harness.state().views.active.schematic.tool.is_none());
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    harness.run();
    assert!(harness.state().session().project().is_none());
    harness.get_by_label("Back to the workspace");
}

/// The New Schematic tile and New Project navigation row run `project.new` and show the new Untitled
/// schematic. Over unsaved work they first ask, as Open does: Cancel keeps the project and Home,
/// and discarding starts a new document whose replacement undo brings back. Ctrl+N asks too.
#[test]
fn home_new_project_tile_creates_the_project_and_returns_to_it() {
    let mut harness = harness();
    open_home(&mut harness);
    assert!(harness.get_by_label("Save").accesskit_node().is_disabled());
    new_project_tile(&harness).click();
    harness.run();
    assert!(!harness.state().home);
    assert!(matches!(harness.state().dialog, Dialog::None), "nothing to lose, so no question");
    assert_eq!(harness.state().session().project().unwrap().name, "Untitled");
    harness.get_by_label("Fit schematic");
    let first = harness.state().session().snapshot().unwrap();

    open_home(&mut harness);
    let area = |node: &egui_kittest::Node<'_>| node.rect().area();
    let rail = |harness: &mut Harness<'_, PcbApp>| {
        harness.query_all_by_label("New Project").min_by(|a, b| area(a).total_cmp(&area(b))).unwrap().click();
        harness.run();
    };
    rail(&mut harness);
    harness.get_by_label("Untitled has unsaved changes. If you don't save, they are lost.");
    click(&mut harness, "Cancel");
    assert!(harness.state().home);
    assert!(Arc::ptr_eq(&harness.state().session().snapshot().unwrap(), &first));

    rail(&mut harness);
    click(&mut harness, "Don't Save");
    assert!(!harness.state().home);
    let second = harness.state().session().snapshot().unwrap();
    assert_eq!(second.name, "Untitled");
    assert!(!second.same_document(&first));
    click(&mut harness, "Undo");
    assert!(Arc::ptr_eq(&harness.state().session().snapshot().unwrap(), &first));

    harness.key_press_modifiers(Modifiers::COMMAND, Key::N);
    harness.run();
    assert!(matches!(harness.state().dialog, Dialog::SaveChanges(unsaved::Then::New)));
    click(&mut harness, "Cancel");
    assert!(Arc::ptr_eq(&harness.state().session().snapshot().unwrap(), &first));
}

/// Save As on Home returns to the workspace with the format chooser, and Preferences opens over Home.
#[test]
fn home_rows_reach_the_save_and_preferences_dialogs() {
    let mut harness = harness();
    new_project(&mut harness);
    open_home(&mut harness);
    harness.get_by_label("Open Project");
    let preferences = harness.query_all_by_label("Preferences").max_by(|a, b| a.rect().top().total_cmp(&b.rect().top())).unwrap();
    preferences.click();
    harness.run();
    assert!(matches!(harness.state().dialog, Dialog::Preferences(_)));
    assert!(harness.state().home);
    click(&mut harness, "Cancel");

    click(&mut harness, "Save As…");
    assert!(!harness.state().home);
    harness.get_by_label("Project folder…");
}

/// The PCB card targets the new board, preserving the requested workspace through Cancel
/// and Don't Save. Returning to New Schematic explicitly chooses the new sheet.
#[test]
fn home_new_pcb_opens_an_empty_board_and_preserves_the_unsaved_decision() {
    let mut h = startup_harness();
    click(&mut h, "New PCB");
    let app = h.state();
    assert!(!app.home);
    assert_eq!(app.views.active.workspace, Workspace::Board);
    let first = app.session.snapshot().unwrap();
    assert_eq!(app.views.active.board.target, Some(first.board_target().unwrap()));
    assert_eq!(first.board_view(first.board_target().unwrap()).unwrap().footprints().count(), 0);
    assert_eq!(app.session.revision(), 1, "workspace selection adds no document edit");
    h.get_by_label("PCB canvas");

    open_home(&mut h);
    click(&mut h, "New PCB");
    assert!(matches!(h.state().dialog, Dialog::SaveChanges(unsaved::Then::NewBoard)));
    click(&mut h, "Cancel");
    assert!(h.state().home);
    assert!(Arc::ptr_eq(&h.state().session.snapshot().unwrap(), &first));
    click(&mut h, "New PCB");
    click(&mut h, "Don't Save");
    let second = h.state().session.snapshot().unwrap();
    assert!(!second.same_document(&first));
    assert_eq!(h.state().views.active.board.target, Some(second.board_target().unwrap()));
    h.get_by_label("PCB canvas");

    open_home(&mut h);
    new_project_tile(&h).click();
    h.run();
    click(&mut h, "Don't Save");
    assert_eq!(h.state().views.active.workspace, Workspace::Schematic);
    h.get_by_label("Schematic canvas");
}

/// Start cards stay bounded on wide screens and wrap without overflowing compact pages.
#[test]
fn home_start_cards_are_compact_and_wrap_with_the_window() {
    let mut h = startup_harness();
    for width in [1920.0, 1000.0, 420.0] {
        h.set_size(egui::vec2(width, 1000.0));
        h.run();
        let cards = ["New Schematic", "New PCB", "Open Project"].map(|label| h.get_by_label(label).rect());
        for card in cards {
            assert!(card.width() <= Tokens::get().file_tile_max_width + 0.1, "{width}: {card:?}");
            assert!(card.height() <= 68.1 && card.right() <= width, "{width}: {card:?}");
        }
        if width == 1920.0 {
            assert_eq!(cards[0].top(), cards[2].top());
        } else {
            assert!(cards[2].top() > cards[0].top());
        }
    }
}

/// At narrow widths the navigation sits above the tiles, and both stay inside the window.
#[test]
fn narrow_home_stacks_the_navigation_above_the_tiles() {
    let mut harness = harness();
    harness.set_size(egui::vec2(420.0, 700.0));
    harness.run();
    open_home(&mut harness);
    let back = harness.get_by_label("Back to the workspace").rect();
    let tile = new_project_tile(&harness).rect();
    assert!(back.right() <= 420.0 && tile.right() <= 420.0, "{back:?} {tile:?}");
    assert!(back.bottom() < tile.top(), "{back:?} should sit above {tile:?}");
}

/// Help under the ? button holds About, Keyboard Shortcuts, Report an Issue and Connect AI
/// assistants, as SolidCraft's does. File has no connection row, and ends with Preferences.
#[test]
fn the_help_menu_holds_about_shortcuts_issues_and_ai_connection() {
    let mut harness = harness();
    click(&mut harness, "File");
    assert!(harness.query_by_label("Local MCP…").is_none());
    assert!(harness.query_by_label("Connect AI assistants…").is_none());
    harness.key_press(Key::Escape);
    harness.run();

    // File ends with Preferences and Keyboard Shortcuts above Quit, as SolidCraft's does.
    choose(&mut harness, "File", "Preferences…");
    harness.get_by_role_and_label(egui::accesskit::Role::Slider, "Interface scale");
    click(&mut harness, "OK");
    choose(&mut harness, "File", "Keyboard Shortcuts…");
    harness.get_by_label("Draw wire");
    click(&mut harness, "OK");

    choose(&mut harness, "Help", "Keyboard Shortcuts");
    assert!(matches!(harness.state().dialog, Dialog::Preferences(_)));
    harness.get_by_label("Draw wire");
    click(&mut harness, "OK");

    choose(&mut harness, "Help", "Report an Issue…");
    assert!(matches!(harness.state().dialog, Dialog::Report(_)));
    click(&mut harness, "Close");

    choose(&mut harness, "Help", "Connect AI assistants…");
    assert!(matches!(harness.state().dialog, Dialog::LocalMcp { .. }));
    harness.get_by_label("Enable local connection");
}

/// The workspace picker closes on Escape or selection and enables Simulation only on desktop.
#[test]
fn the_workspace_tile_opens_a_picker_with_desktop_simulation() {
    let mut harness = harness();
    harness.set_size(egui::vec2(1000.0, 900.0));
    harness.run();
    let picker_open = |harness: &Harness<'_, PcbApp>| harness.query_by_label("PCB Layout").is_some();
    click(&mut harness, "Choose workspace");
    assert!(picker_open(&harness));
    harness.get_by_label("Symbol and footprint definitions keep their own histories while schematic and PCB views share the project.");
    assert_eq!(harness.get_by_label("Simulation").accesskit_node().is_disabled(), crate::IN_BROWSER);
    assert!(!harness.get_by_label("Schematic").accesskit_node().is_disabled());

    if crate::IN_BROWSER {
        harness.get_by_label("Simulation").click();
        harness.run();
        assert!(picker_open(&harness), "a disabled row keeps the picker open");
    }
    harness.key_press(Key::Escape);
    harness.run();
    assert!(!picker_open(&harness));

    click(&mut harness, "Choose workspace");
    harness.get_by_label("Schematic").click();
    harness.run();
    assert!(!picker_open(&harness));

    new_project(&mut harness);
    click(&mut harness, "Choose workspace");
    harness.key_press(Key::Enter);
    harness.run();
    assert!(!picker_open(&harness), "Enter picks the current workspace");
    assert!(harness.state().session().project().unwrap().symbols().is_empty());
    harness.get_by_label("Draw wire (W)");
}

/// Enter on the focused workspace tile opens the picker and leaves it open: the key that opened
/// it doesn't also pick the current workspace. A second Enter picks Schematic and closes it.
#[test]
fn enter_on_the_workspace_tile_opens_the_picker() {
    let mut harness = harness();
    harness.get_by_label("Choose workspace").focus();
    harness.run();
    harness.key_press(Key::Enter);
    harness.run();
    assert!(harness.query_by_label("PCB Layout").is_some(), "the opening Enter keeps the picker open");
    harness.key_press(Key::Enter);
    harness.run();
    assert!(harness.query_by_label("PCB Layout").is_none());
}

/// The Wire tool reaches a multi-pin symbol's pins where the library draws them, so the
/// header's pin 4 connects to an LED's anode through the shared command.
#[test]
fn the_wire_tool_connects_multi_pin_library_symbols() {
    let mut harness = harness();
    new_project(&mut harness);
    let grid = pcbcraft_engine::schematic::GRID_NM;
    for (definition, x_nm) in [("header-4", 0), ("led", 20 * grid)] {
        let revision = harness.state().session().revision();
        harness
            .state_mut()
            .session
            .apply(PLACE_SYMBOL, &json!({"definition": definition, "x_nm": x_nm, "y_nm": 0, "expected_revision": revision}))
            .unwrap();
    }
    harness.run();
    click(&mut harness, "Draw wire (W)");
    click_pin(&mut harness, 0, 3);
    click_pin(&mut harness, 1, 0);
    let wires = harness.state().session().inspect()["project"]["schematic"]["wires"].clone();
    assert_eq!(wires[0]["from"], json!({"symbol": "symbol-2", "terminal": "4"}));
    assert_eq!(wires[0]["to"], json!({"symbol": "symbol-3", "terminal": "1"}));
}

/// Below 380 points the ? button gives way, and Home's rail still reaches the same rows.
#[test]
fn narrow_bars_reach_help_rows_from_home() {
    let mut harness = harness();
    harness.set_size(egui::vec2(320.0, 640.0));
    harness.run();
    assert!(harness.query_by_label("Help").is_none());
    open_home(&mut harness);
    harness.get_by_label("About PCBCraft");
    click(&mut harness, "Connect AI assistants…");
    assert!(matches!(harness.state().dialog, Dialog::LocalMcp { .. }));
}

/// The full app bar opens the issue form, and the compact bar keeps the window controls accessible.
#[test]
fn integrated_titlebar_keeps_window_controls_accessible() {
    let mut harness = harness();
    assert!(harness.query_by_label("Maximize window").is_none());
    harness.state_mut().integrated_titlebar = true;
    new_project(&mut harness);
    harness.state_mut().run("project.rename", &json!({"name": "Two resistors"}));
    harness.run();
    let bar_bottom = harness.get_by_label("File").rect().bottom();
    let title = harness.query_all_by_label("Two resistors").find(|node| node.rect().bottom() <= bar_bottom).unwrap();
    assert!(title.rect().width() < 120.0);
    let report = harness.get_by_label("Report a bug");
    assert!(report.rect().right() < harness.get_by_label(&format!("v{}", display_version())).rect().left());
    report.click();
    harness.run();
    assert!(matches!(harness.state().dialog, Dialog::Report(_)));
    click(&mut harness, "Close");

    harness.set_size(egui::vec2(320.0, 520.0));
    harness.run();

    let preferences = harness.get_by_label("Preferences").rect();
    let minimize = harness.get_by_label("Minimize window").rect();
    let close = harness.get_by_label("Close window").rect();
    assert!(preferences.right() < minimize.left());
    assert!(close.right() <= 320.0);
    assert!(harness.get_by_label("Unsaved changes").rect().right() <= preferences.left());

    harness.get_by_label("Maximize window").click();
    harness.step();
    let commands = &harness.output().viewport_output[&egui::ViewportId::ROOT].commands;
    assert!(commands.contains(&egui::ViewportCommand::Maximized(true)));
}

/// Where the OS draws the window buttons, the bar paints none of its own and starts after them.
/// The room follows the UI scale and closes in full screen, where the OS hides its buttons.
#[test]
fn system_window_buttons_replace_the_painted_controls() {
    let room = 76.0;
    for (width, zoom) in [(1000.0, 1.0), (320.0, 2.0)] {
        let mut h = harness();
        h.state_mut().integrated_titlebar = true;
        new_project(&mut h);
        h.ctx.set_zoom_factor(zoom);
        // The pass that adopts a new scale derives its own size, so resize after it.
        h.run();
        h.set_size(egui::vec2(width, 520.0));
        h.run();
        h.get_by_label("Close window");
        let painted = h.get_by_label("Home").rect().left();

        h.state_mut().system_window_buttons = true;
        h.run();
        for label in ["Close window", "Maximize window", "Minimize window"] {
            assert!(h.query_by_label(label).is_none(), "{label} at {width}");
        }
        let windowed = h.get_by_label("Home").rect().left();
        assert!(windowed >= room / zoom, "{windowed} at {width}");
        assert!(h.get_by_label("Preferences").rect().right() <= width);

        h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().fullscreen = Some(true);
        h.run();
        assert!((h.get_by_label("Home").rect().left() - painted).abs() < 0.1, "full screen at {width}");
        assert!(h.query_by_label("Close window").is_none());
    }
}

/// Project titles use free bar space and truncate only when utilities need the room.
#[test]
fn project_title_uses_available_space_without_covering_controls() {
    let mut h = harness();
    h.state_mut().integrated_titlebar = true;
    new_project(&mut h);
    let name = "Dual LED · transistor flasher demonstration";
    h.state_mut().run("project.rename", &json!({"name": name}));
    let t = pcbcraft_chrome::Tokens::get();
    let mut wide_width = 0.;
    for width in [1280., 640.] {
        h.set_size(egui::vec2(width, 700.));
        h.run();
        let bar_bottom = h.get_by_label("File").rect().bottom();
        let title = h.query_all_by_label(name).find(|node| node.rect().bottom() <= bar_bottom).unwrap().rect();
        let natural = h.ctx.fonts_mut(|fonts| fonts.layout_no_wrap(name.into(), pcbcraft_chrome::fonts::semibold(t.font_button), t.text)).size().x;
        if width == 1280. {
            assert!(title.width() >= natural - 1., "{title:?} cannot show {natural} points of text");
            wide_width = title.width();
        } else {
            assert!(title.width() < wide_width);
        }
        let controls_left = ["Assistant", "Preferences", "Help", "Report a bug"]
            .into_iter()
            .filter_map(|label| h.query_by_label(label))
            .map(|node| node.rect().left())
            .fold(width, f32::min);
        let layout = h.get_by_label("View layout").rect();
        assert!(title.right() < layout.left());
        assert!(layout.right() <= controls_left);
        assert!(h.get_by_label("Unsaved changes").rect().right() < controls_left);
        assert!(h.get_by_label("Close window").rect().right() <= width);
    }
}

/// A dirty project keeps its marker when the title no longer fits beside the utilities.
#[test]
fn narrow_app_bar_keeps_the_unsaved_marker() {
    let mut harness = harness();
    let name = "Narrow schematic";
    new_project(&mut harness);
    harness.get_by_label("Unsaved changes");

    // The desktop minimum of 640 pixels leaves 320 logical points at 200% UI scale.
    let width = 320.0;
    harness.set_size(egui::vec2(width, 520.0));
    harness.run();
    let app_bar_bottom = harness.get_by_label("File").rect().bottom();
    assert!(harness.query_all_by_label(name).all(|node| node.rect().top() > app_bar_bottom));
    let marker = harness.get_by_label("Unsaved changes").rect();
    let preferences = harness.get_by_label("Preferences").rect();
    assert!(marker.right() <= preferences.left(), "{marker:?} overlaps {preferences:?}");
    assert!(preferences.right() <= width, "{preferences:?} extends past the window");
    // About moves from the narrow bar to the Home rail, which keeps it inside the window.
    assert!(harness.query_by_label("About PCBCraft").is_none());
    open_home(&mut harness);
    assert!(harness.get_by_label("About PCBCraft").rect().right() <= width);
    harness.key_press(Key::Escape);
    harness.run();

    click(&mut harness, "Undo");
    assert!(harness.query_by_label("Unsaved changes").is_none());
}

/// Undo and Redo from the app bar produce the same project state as the engine commands.
#[test]
fn app_bar_actions_reach_the_same_state_as_commands_an_agent_runs() {
    let mut harness = harness();
    new_project(&mut harness);
    click(&mut harness, "Undo");
    click(&mut harness, "Redo");
    let mut session = Session::default();
    session.execute("project.new", &Value::Null).unwrap();
    session.execute("edit.undo", &Value::Null).unwrap();
    session.execute("edit.redo", &Value::Null).unwrap();
    assert_equivalent_sessions(harness.state().session(), &session);
}

#[test]
fn a_bad_name_stays_in_the_dialog_with_the_reason() {
    let mut harness = harness();
    new_project(&mut harness);
    let revision = harness.state().session().revision();
    choose(&mut harness, "File", "Rename Project…");
    clear_name(&mut harness);
    harness.get_by_label("OK").click();
    harness.run();
    harness.get_by_label("the name can't be empty");
    assert_eq!(harness.state().session().revision(), revision);
    assert_eq!(harness.state().session().project().unwrap().name, "Untitled");
}

#[test]
fn cancelling_changes_nothing() {
    let mut harness = harness();
    new_project(&mut harness);
    let revision = harness.state().session().revision();
    choose(&mut harness, "File", "Rename Project…");
    harness.get_by_label("Name").type_text(" board");
    harness.run();
    harness.get_by_label("Cancel").click();
    harness.run();
    assert_eq!(harness.state().session().revision(), revision);
    assert_eq!(harness.state().session().project().unwrap().name, "Untitled");
    assert!(harness.query_by_label("Cancel").is_none());
}

/// Renaming edits the project name independently of parts search and shares undo history.
#[test]
fn rename_starts_from_the_current_name_and_can_be_undone() {
    let mut harness = harness();
    new_project(&mut harness);
    choose(&mut harness, "File", "Rename Project…");
    assert_eq!(harness.get_by_label("Name").value().as_deref(), Some("Untitled"));
    harness.get_by_label("Name").type_text(" v2");
    harness.run();
    harness.get_by_label("OK").click();
    harness.run();
    assert_eq!(harness.state().session().project().unwrap().name, "Untitled v2");
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    harness.run();
    assert_eq!(harness.state().session().project().unwrap().name, "Untitled");
}

#[test]
fn undo_and_redo_keys_match_kicad_and_do_nothing_when_there_is_nothing_to_do() {
    let mut harness = harness();
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    harness.run();
    assert_eq!(harness.state().session().revision(), 0);
    new_project(&mut harness);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    harness.run();
    assert!(harness.state().session().project().is_none());
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Y);
    harness.run();
    assert!(harness.state().session().project().is_some());
}

#[test]
fn typing_ctrl_z_in_a_name_field_does_not_undo_the_project() {
    let mut harness = harness();
    new_project(&mut harness);
    choose(&mut harness, "File", "Rename Project…");
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    harness.run();
    assert_eq!(harness.state().session().project().unwrap().name, "Untitled");
}

/// The right-side app bar controls reach both dialogs and apply theme and scale changes.
#[test]
fn preferences_change_the_palette_and_the_scale_and_the_about_box_opens() {
    let mut harness = harness();
    click(&mut harness, "Preferences");
    click_theme_card(&mut harness, "Light");
    assert_eq!(harness.state().preferences().theme, ThemeChoice::Light);
    assert_eq!(harness.ctx.global_style().visuals.panel_fill, Tokens::light().panel);
    // The theme browser sits above the scale, so it may be below the fold.
    harness.get_by_label("125%").scroll_to_me();
    harness.run();
    harness.get_by_label("125%").click();
    harness.run();
    assert_eq!(harness.state().preferences().scale_percent, 125);
    assert_eq!(harness.ctx.zoom_factor(), 1.25);
    click(&mut harness, "OK");
    assert!(matches!(harness.state().dialog, Dialog::None));
    assert_eq!(harness.state().preferences().scale_percent, 125);
    choose(&mut harness, "Help", "About PCBCraft");
    harness.get_by_label(&format!("PCBCraft {}", display_version()));
    if let Some(revision) = BUILD_SHA {
        harness.get_by_label(&format!("Commit {revision}"));
    }
    harness.get_by_label("Close").click();
    harness.run();
    assert!(harness.query_by_label("Close").is_none());
}

/// Hiding Lines through Preferences retains that choice for the ribbon's next Show Grid.
#[test]
fn preferences_grid_off_retains_previous_line_style() {
    use pcbcraft_chrome::grid;
    let mut h = harness();
    click(&mut h, "Preferences");
    click(&mut h, "Lines");
    assert!(h.state().preferences.grid_visible(true));
    click(&mut h, "Off");
    assert!(!h.state().preferences.grid_visible(true));
    assert_eq!(h.state().preferences.board_grid_style, grid::Style::Lines);
    click(&mut h, "OK");
    h.state_mut().preferences.set_grid_visible(true, true);
    assert!(h.state().preferences.grid_visible(true));
    assert_eq!(h.state().preferences.board_grid_style, grid::Style::Lines);
}

/// Scale edits keep the slider's geometry stable until the pointer is released or the typed
/// number is confirmed. Cancel can still restore a scale that was previewed in the app.
#[test]
fn preferences_scale_applies_after_release_or_numeric_confirmation() {
    let mut h = harness();
    click(&mut h, "Preferences");
    let role = egui::accesskit::Role::Slider;
    h.get_by_role_and_label(role, "Interface scale").scroll_to_me();
    h.run();
    let rect = h.get_by_role_and_label(role, "Interface scale").rect();
    let press = rect.center();
    let end = press + egui::vec2(rect.width() * 0.1, 0.0);
    let pointer = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.hover_at(press);
    h.run();
    h.event(pointer(press, true));
    h.run();
    assert_eq!(h.state().preferences().scale_percent, 100);
    h.event(egui::Event::PointerMoved(end));
    h.run();
    let slider = h.get_by_role_and_label(role, "Interface scale");
    let preview = slider.accesskit_node().numeric_value().unwrap() as u16;
    assert!(preview > 100);
    assert_eq!(slider.rect(), rect);
    assert_eq!(h.state().preferences().scale_percent, 100);
    assert_eq!(h.ctx.zoom_factor(), 1.0);
    h.event(pointer(end, false));
    h.run();
    assert_eq!(h.state().preferences().scale_percent, preview);
    assert_eq!(h.ctx.zoom_factor(), f32::from(preview) / 100.0);
    click(&mut h, "Cancel");
    assert_eq!(h.ctx.zoom_factor(), 1.0);

    click(&mut h, "Preferences");
    h.get_by_role_and_label(egui::accesskit::Role::SpinButton, "Interface scale").scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::SpinButton, "Interface scale").click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.event(egui::Event::Text("125".into()));
    h.run();
    assert_eq!(h.ctx.zoom_factor(), 1.0);
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.ctx.zoom_factor(), 1.25);
    assert!(matches!(h.state().dialog, Dialog::Preferences(_)));
}

/// Cancel, Esc and the close button put back what was there when Preferences opened, and
/// Apply moves that point forward.
#[test]
fn preferences_cancel_restores_and_apply_keeps() {
    let mut harness = harness();
    click(&mut harness, "Preferences");
    click_theme_card(&mut harness, "Light");
    assert_eq!(harness.state().preferences().theme, ThemeChoice::Light);
    click(&mut harness, "Cancel");
    assert_eq!(harness.state().preferences().theme, ThemeChoice::Dark);
    assert_eq!(harness.ctx.global_style().visuals.panel_fill, Tokens::dark().panel);

    click(&mut harness, "Preferences");
    assert!(harness.get_by_label("Apply").accesskit_node().is_disabled());
    click(&mut harness, "110%");
    click(&mut harness, "Apply");
    // At 110% a pointer click misses the card, so choose it from the keyboard.
    harness.get_by_role_and_label(egui::accesskit::Role::RadioButton, "Light").focus();
    harness.run();
    harness.key_press(Key::Space);
    harness.run();
    assert_eq!(harness.state().preferences().theme, ThemeChoice::Light);
    harness.key_press(Key::Escape);
    harness.run();
    assert!(matches!(harness.state().dialog, Dialog::None));
    assert_eq!((harness.state().preferences().theme, harness.state().preferences().scale_percent), (ThemeChoice::Dark, 110));

    click(&mut harness, "Preferences");
    click_theme_card(&mut harness, "Light");
    click(&mut harness, "Close");
    assert_eq!(harness.state().preferences().theme, ThemeChoice::Dark);
}

/// In a narrow window the theme cards and the import button stay inside the window and can be
/// clicked. Choosing a card updates the same draft and Cancel restores the original theme.
#[test]
fn narrow_preferences_keep_theme_choices_available() {
    let mut h = harness();
    h.set_size(egui::vec2(340.0, 800.0));
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::Comma);
    h.run();
    // Theme cards are radio choices; the import action is a button.
    let radio = egui::accesskit::Role::RadioButton;
    let targets = [(radio, "System"), (radio, "Dark"), (radio, "Light"), (egui::accesskit::Role::Button, "Import theme file…")];
    for (role, label) in targets {
        h.get_by_role_and_label(role, label).scroll_to_me();
        h.run();
        let rect = h.get_by_role_and_label(role, label).rect();
        assert!(rect.width() > 0.0 && rect.left() >= 0.0 && rect.right() <= 340.0, "{label} at {rect:?}");
    }
    click_theme_card(&mut h, "Light");
    assert_eq!(h.state().preferences().theme, ThemeChoice::Light);
    click(&mut h, "Cancel");
    assert_eq!(h.state().preferences().theme, ThemeChoice::Dark);
}

/// The Theme heading counts the themes, and the filter buttons above the cards (Light, Dark,
/// Standard, High contrast and Imported) are live targets that limit the cards. A filter that
/// leaves no card says so, and its Clear filters link brings every card back.
#[test]
fn theme_filters_limit_the_cards_and_say_when_nothing_matches() {
    let mut h = harness();
    h.state_mut().automation.observing = true;
    click(&mut h, "Preferences");
    let total = pcbcraft_chrome::theme_picker::choices(&[], true).len();
    h.get_by_label(&format!("{total} themes"));
    let names: Vec<_> = pcbcraft_chrome::automation::targets(&h.ctx).into_iter().map(|target| target.name).collect();
    for filter in ["light", "dark", "standard", "high_contrast", "imported"] {
        let name = format!("preferences:theme_filter:{filter}");
        assert!(names.contains(&name), "{name} is not a live target: {names:?}");
    }
    let card = |h: &Harness<'_, PcbApp>, label: &str| h.query_by_role_and_label(egui::accesskit::Role::RadioButton, label).is_some();
    let filter = |h: &mut Harness<'_, PcbApp>, label: &str| {
        h.get_by_role_and_label(egui::accesskit::Role::Button, label).click();
        h.run();
    };
    assert!(card(&h, "Light") && card(&h, "Dark"));

    filter(&mut h, "Dark");
    assert!(card(&h, "Dark") && !card(&h, "Light"), "the Dark filter keeps only dark themes");

    // No theme is imported, so the Imported filter leaves nothing.
    filter(&mut h, "Imported");
    assert!(!card(&h, "Dark"));
    h.get_by_label("No theme matches these filters.");
    click(&mut h, "Clear filters");
    assert!(card(&h, "Light") && card(&h, "Dark"), "Clear filters shows every theme again");
    assert_eq!(h.state().preferences().theme, ThemeChoice::Dark, "filtering never changes the theme");
}

/// In a narrow window every filter button stays inside the window, so its label and count can be
/// read and clicked, and a click still filters the cards.
#[test]
fn narrow_preferences_keep_theme_filters_reachable() {
    let mut h = harness();
    h.set_size(egui::vec2(340.0, 800.0));
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::Comma);
    h.run();
    let button = egui::accesskit::Role::Button;
    for label in ["Light", "Dark", "Standard", "High contrast", "Imported"] {
        h.get_by_role_and_label(button, label).scroll_to_me();
        h.run();
        let rect = h.get_by_role_and_label(button, label).rect();
        assert!(rect.width() > 0.0 && rect.left() >= 0.0 && rect.right() <= 340.0, "{label} filter at {rect:?}");
    }
    h.get_by_role_and_label(button, "High contrast").click();
    h.run();
    assert!(h.query_by_role_and_label(egui::accesskit::Role::RadioButton, "Light").is_none(), "the High contrast filter hides the plain Light theme");
}

/// The layout switch shows the theme cards in one row or several. The selected card stays in
/// view, a filter and the theme in use stay as they were, and both buttons fit a narrow window.
#[test]
fn theme_cards_switch_between_carousel_and_grid() {
    let mut h = harness();
    h.state_mut().automation.observing = true;
    click(&mut h, "Preferences");
    let targets = |h: &Harness<'_, PcbApp>| pcbcraft_chrome::automation::targets(&h.ctx);
    let rows = |h: &Harness<'_, PcbApp>| {
        let cards = targets(h)
            .into_iter()
            .filter(|target| target.name.starts_with("preferences:theme:") && !target.name.ends_with(":remove") && target.rect.is_positive());
        cards.map(|card| card.rect.top().round() as i32).collect::<std::collections::BTreeSet<_>>().len()
    };
    let shown = |h: &Harness<'_, PcbApp>, id: &str| targets(h).iter().any(|target| target.name == format!("preferences:theme:{id}"));
    let switch = |h: &mut Harness<'_, PcbApp>, name: &str| {
        let name = format!("preferences:theme_layout:{name}");
        let at = targets(h).into_iter().find(|target| target.name == name).unwrap_or_else(|| panic!("no {name}")).rect.center();
        h.hover_at(at);
        h.drag_at(at);
        h.drop_at(at);
        h.run();
    };
    assert!(rows(&h) > 1, "the grid is the default");
    switch(&mut h, "carousel");
    assert_eq!(rows(&h), 1);
    assert!(shown(&h, "dark"), "the selected theme stays in view");
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Dark").click();
    h.run();
    switch(&mut h, "grid");
    assert!(rows(&h) > 1 && shown(&h, "dark") && !shown(&h, "light"), "the Dark filter still applies");
    assert_eq!(h.state().preferences().theme, ThemeChoice::Dark);

    h.set_size(egui::vec2(340.0, 800.0));
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Carousel").scroll_to_me();
    h.run();
    for label in ["Carousel", "Grid"] {
        let rect = h.get_by_role_and_label(egui::accesskit::Role::Button, label).rect();
        assert!(rect.width() > 0.0 && rect.left() >= 0.0 && rect.right() <= 340.0, "{label} at {rect:?}");
    }
}

/// Clear filters scrolls the selected theme back into view, as choosing a filter does: the cards
/// were not drawn while no theme matched, so the grid kept the scroll position it had.
#[test]
fn clearing_the_theme_filters_scrolls_the_selected_theme_into_view() {
    let mut h = harness();
    h.state_mut().automation.observing = true;
    click(&mut h, "Preferences");
    let visible = |h: &Harness<'_, PcbApp>, id: &str| {
        let name = format!("preferences:theme:{id}");
        pcbcraft_chrome::automation::targets(&h.ctx).iter().any(|target| target.name == name)
    };
    assert!(visible(&h, "dark"), "the selected theme shows when Preferences opens");
    // Scroll the grid to its last card, so the selected one is out of sight.
    let last = pcbcraft_chrome::theme_picker::choices(&[], true).pop().expect("there are themes").name;
    h.get_by_role_and_label(egui::accesskit::Role::RadioButton, &last).scroll_to_me();
    h.run();
    assert!(!visible(&h, "dark"), "scrolling to the last card hides the selected one");
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Imported").click();
    h.run();
    h.get_by_label("No theme matches these filters.");
    click(&mut h, "Clear filters");
    h.run();
    assert!(visible(&h, "dark"), "Clear filters brings the selected theme back into view");
}

/// An imported theme is used while Preferences is open, and re-importing it with new colours
/// repaints the interface at once. A picker that finishes after Cancel only keeps its file.
#[test]
fn theme_imports_apply_while_open_and_are_only_kept_after_cancel() {
    use pcbcraft_chrome::theme::theme_files;
    let file =
        |name: &str, panel: &str| format!(r##"{{"format":"solidcraft-theme/1","name":"{name}","base":"light","colors":{{"panel":"{panel}"}}}}"##);
    let mut h = harness();
    click(&mut h, "Preferences");
    let resolved_panel = |h: &Harness<'_, PcbApp>| theme_files::resolve(h.state().preferences().active_theme_file().unwrap()).panel;
    let session = |h: &Harness<'_, PcbApp>| match &h.state().dialog {
        Dialog::Preferences(window) => window.session(),
        _ => panic!("Preferences is open"),
    };
    let first_session = session(&h);

    h.state_mut().theme_import.stand_in(first_session).send(Ok(Some(file("Bench", "#f4efe2")))).unwrap();
    h.run();
    assert_eq!(h.state().preferences().theme_id(), "bench");
    let first = resolved_panel(&h);
    assert_eq!(Tokens::get().panel, first);

    // The same ID with new colours replaces the file and the interface follows.
    h.state_mut().theme_import.stand_in(first_session).send(Ok(Some(file("Bench", "#d8e8f0")))).unwrap();
    h.run();
    let second = resolved_panel(&h);
    assert_ne!(second, first);
    assert_eq!(Tokens::get().panel, second);

    click(&mut h, "Cancel");
    assert_eq!(h.state().preferences().theme_id(), "dark");
    assert_eq!(Tokens::get(), Tokens::dark());

    // A picker opened before Cancel that reports afterwards keeps the file without using it.
    h.state_mut().theme_import.stand_in(first_session).send(Ok(Some(file("Late", "#e8e0f0")))).unwrap();
    h.run();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().preferences().theme_id(), "dark");
    let kept: Vec<_> = h.state().preferences().custom_themes.iter().map(|theme| theme.id.as_str()).collect();
    assert_eq!(kept, ["bench", "late"]);

    // A picker from the cancelled window that reports after Preferences opened again is only
    // kept too: it belongs to the window that asked for it.
    click(&mut h, "Preferences");
    assert_ne!(session(&h), first_session);
    h.state_mut().theme_import.stand_in(first_session).send(Ok(Some(file("Later", "#f0e8e0")))).unwrap();
    h.run();
    assert_eq!(h.state().preferences().theme_id(), "dark");
    assert_eq!(Tokens::get(), Tokens::dark());
    assert!(h.state().preferences().custom_themes.iter().any(|theme| theme.id == "later"));
    click(&mut h, "Cancel");

    // A late file replacing the theme in use is refused, so the theme in use never changes
    // without the person choosing it.
    click(&mut h, "Preferences");
    let bench_session = session(&h);
    h.state_mut().theme_import.stand_in(bench_session).send(Ok(Some(file("Bench", "#f4efe2")))).unwrap();
    h.run();
    click(&mut h, "OK");
    assert_eq!(h.state().preferences().theme_id(), "bench");
    let in_use = resolved_panel(&h);
    h.state_mut().theme_import.stand_in(bench_session).send(Ok(Some(file("Bench", "#102030")))).unwrap();
    h.run();
    assert_eq!(resolved_panel(&h), in_use);
    assert_eq!(Tokens::get().panel, in_use);
    assert!(h.state().message.as_deref().is_some_and(|message| message.contains("in use")));
}

/// A theme file picked while Preferences waits behind the Add Agent dialog it opened is used in
/// that window as if it were in front, so the window's Cancel still undoes it.
#[test]
fn theme_import_reaches_preferences_waiting_behind_add_agent() {
    let file = r##"{"format":"solidcraft-theme/1","name":"Bench","base":"light","colors":{"panel":"#f4efe2"}}"##;
    let mut h = harness();
    click(&mut h, "Preferences");
    let session = match &h.state().dialog {
        Dialog::Preferences(window) => window.session(),
        _ => panic!("Preferences is open"),
    };
    click(&mut h, "AI");
    h.get_by_label("Show AI features");
    click(&mut h, "Add agent…");
    assert!(matches!(h.state().dialog, Dialog::Agent { return_to: Some(_), .. }));

    h.state_mut().theme_import.stand_in(session).send(Ok(Some(file.to_owned()))).unwrap();
    h.run();
    assert_eq!(h.state().preferences().theme_id(), "bench");

    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::Preferences(_)));
    click(&mut h, "Cancel");
    assert_eq!(h.state().preferences().theme_id(), "dark");
}

/// A colour scheme file picked while Preferences waits behind the Add Agent dialog it opened is
/// used in that window, and that window's Cancel keeps the file's colours while it puts back the
/// scheme choice.
#[test]
fn canvas_scheme_file_reaches_preferences_waiting_behind_add_agent() {
    let mine = |background: &str| {
        format!(r##"{{"format":"pcbcraft-canvas-scheme/1","name":"Mine","base":"light","colors":{{"background":"{background}"}}}}"##)
    };
    let background = |h: &Harness<'_, PcbApp>| h.state().preferences().custom_canvas_schemes.iter().find(|s| s.id == "mine").unwrap().background;
    let mut h = harness();
    h.state_mut().preferences.import_canvas_scheme(&mine("#fafaf0")).unwrap();
    h.state_mut().preferences.canvas_scheme = None;
    let saved = background(&h);
    click(&mut h, "Preferences");
    let session = match &h.state().dialog {
        Dialog::Preferences(window) => window.session(),
        _ => panic!("Preferences is open"),
    };
    click(&mut h, "AI");
    h.get_by_label("Show AI features");
    click(&mut h, "Add agent…");
    assert!(matches!(h.state().dialog, Dialog::Agent { return_to: Some(_), .. }));

    h.state_mut().canvas_scheme_files.stand_in(session).send(Ok(canvas_scheme_files::Outcome::Imported(mine("#102030")))).unwrap();
    h.run();
    assert_eq!(h.state().preferences().canvas_scheme_id(), "mine");
    let imported = background(&h);
    assert_ne!(imported, saved);

    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::Preferences(_)));
    click(&mut h, "Cancel");
    assert_ne!(h.state().preferences().canvas_scheme_id(), "mine");
    assert_eq!(background(&h), imported, "the picked file survives Cancel");
}

/// A theme set through `app.set_preferences`, as live MCP does after the frame's style sync,
/// repaints at once rather than on the next frame.
#[test]
fn theme_set_through_the_preferences_command_applies_at_once() {
    use pcbcraft_chrome::theme::theme_files;
    let mut h = harness();
    let ctx = h.ctx.clone();
    let file = r##"{"format":"solidcraft-theme/1","name":"Bench","base":"light","colors":{"panel":"#f4efe2"}}"##;
    h.state_mut().run_window_command(&ctx, "app.set_preferences", &json!({"theme_import": file})).unwrap();
    let panel = theme_files::resolve(h.state().preferences().active_theme_file().unwrap()).panel;
    assert_eq!(Tokens::get().panel, panel);
    h.state_mut().run_window_command(&ctx, "app.set_preferences", &json!({"theme": "dark"})).unwrap();
    assert_eq!(Tokens::get(), Tokens::dark());
}

/// Opening the Theme search result from further down the page scrolls the theme picker back
/// into view, as ordinary rows are.
#[test]
fn opening_the_theme_search_result_scrolls_the_picker_into_view() {
    let mut h = harness();
    click(&mut h, "Preferences");
    let card = |h: &Harness<'_, PcbApp>| h.get_by_role_and_label(egui::accesskit::Role::RadioButton, "System").rect();
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Language").scroll_to_me();
    h.run();
    let search = h.get_by_label("Search preferences").rect();
    assert!(card(&h).bottom() < search.bottom(), "the picker scrolled out of view above the page: {:?}", card(&h));
    h.get_by_label("Search preferences").click();
    h.run();
    h.get_by_label("Search preferences").type_text("palette");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    let shown = card(&h);
    assert!(shown.top() >= search.bottom() && shown.bottom() <= 700.0, "the System card is in view: {shown:?}");
}

/// Preferences is the toolkit's window, not a modal: Home, outside it, takes the click, and the
/// window stays open with its draft.
#[test]
fn preferences_stay_open_while_home_takes_a_click_outside_the_window() {
    let mut h = harness();
    new_project(&mut h);
    h.set_size(egui::vec2(1400., 900.));
    h.run();
    let home = h.get_by_label("Home").rect().center();
    click(&mut h, "Preferences");
    click_theme_card(&mut h, "Light");
    let window = h.ctx.memory(|memory| memory.area_rect(egui::Id::unique("preferences_window"))).unwrap();
    assert!(!window.contains(home), "{window:?}");
    assert!(!h.state().home);
    same_frame_click(&mut h, home);
    assert!(h.state().home);
    assert!(matches!(h.state().dialog, Dialog::Preferences(_)));
    assert_eq!(h.state().preferences().theme, ThemeChoice::Light);
}

/// Click the control labelled `label` with the pointer at its center, which no window covers.
fn click_uncovered(h: &mut Harness<'_, PcbApp>, label: &str) {
    let at = h.get_by_label(label).rect().center();
    let window = h.ctx.memory(|memory| memory.area_rect(egui::Id::unique("preferences_window"))).unwrap();
    assert!(!window.contains(at) || h.ctx.layer_id_at(at).is_some_and(|layer| layer.order == egui::Order::Foreground), "{label} at {at:?}");
    same_frame_click(h, at);
}

/// Preferences stays open beside the app, so a setting changed outside it while it is open is
/// not the window's to cancel.
#[test]
fn preferences_cancel_keeps_a_setting_changed_outside_the_window() {
    let mut h = harness();
    new_project(&mut h);
    h.set_size(egui::vec2(1400., 900.));
    h.run();
    let units = h.state().preferences().units;
    click(&mut h, "Preferences");
    click_theme_card(&mut h, "Light");
    click_uncovered(&mut h, &format!("Units: {}", units.symbol()));
    assert_eq!(h.state().preferences().units, units.toggled());
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().preferences().theme, ThemeChoice::Dark);
    assert_eq!(h.state().preferences().units, units.toggled());
}

/// Opening Preferences while it is open goes back to that window, keeping its draft for Cancel.
#[test]
fn reopening_preferences_keeps_the_open_draft() {
    let mut h = harness();
    new_project(&mut h);
    h.set_size(egui::vec2(1400., 900.));
    h.run();
    click(&mut h, "Preferences");
    click_theme_card(&mut h, "Light");
    click_uncovered(&mut h, "File");
    click_uncovered(&mut h, "Preferences…");
    assert!(matches!(h.state().dialog, Dialog::Preferences(_)));
    click(&mut h, "Cancel");
    assert_eq!(h.state().preferences().theme, ThemeChoice::Dark);
}

/// Another dialog opened beside Preferences takes its place; the draft is cancelled rather than
/// left applied without OK.
#[test]
fn another_dialog_cancels_the_preferences_draft() {
    let mut h = harness();
    new_project(&mut h);
    h.set_size(egui::vec2(1400., 900.));
    h.run();
    click(&mut h, "Preferences");
    click_theme_card(&mut h, "Light");
    click_uncovered(&mut h, "Help");
    click_uncovered(&mut h, "About PCBCraft");
    assert!(matches!(h.state().dialog, Dialog::About));
    assert_eq!(h.state().preferences().theme, ThemeChoice::Dark);
}

/// Closing Add Agent puts Preferences back with its Cancel guard, so a dialog that replaces it
/// before it draws again still cancels its draft.
#[test]
fn preferences_back_from_add_agent_still_cancel_when_replaced() {
    let mut h = harness();
    click(&mut h, "Preferences");
    click_theme_card(&mut h, "Light");
    click(&mut h, "AI");
    h.get_by_label("Show AI features");
    click(&mut h, "Add agent…");
    assert!(matches!(h.state().dialog, Dialog::Agent { return_to: Some(_), .. }));
    queue_click(&mut h, "Cancel");
    h.step();
    assert!(matches!(h.state().dialog, Dialog::Preferences(_)));
    h.state_mut().dialog = Dialog::About;
    h.run();
    assert_eq!(h.state().preferences().theme, ThemeChoice::Dark);
}

/// A colour scheme `app.set_preferences` replaces while Preferences is open keeps its new colours
/// when another dialog replaces the window before it draws again.
#[test]
fn a_scheme_replaced_by_command_survives_preferences_being_replaced() {
    let mine = |background: &str| {
        format!(r##"{{"format":"pcbcraft-canvas-scheme/1","name":"Mine","base":"light","colors":{{"background":"{background}"}}}}"##)
    };
    let background = |h: &Harness<'_, PcbApp>| h.state().preferences().custom_canvas_schemes.iter().find(|s| s.id == "mine").unwrap().background;
    let mut h = harness();
    let ctx = h.ctx.clone();
    h.state_mut().preferences.import_canvas_scheme(&mine("#fafaf0")).unwrap();
    click(&mut h, "Preferences");
    h.state_mut().run_window_command(&ctx, "app.set_preferences", &json!({"canvas_scheme_import": mine("#102030")})).unwrap();
    let imported = background(&h);
    h.state_mut().dialog = Dialog::About;
    h.run();
    assert_eq!(background(&h), imported);
}

/// Preferences opened again after another dialog displaced it, before the displaced window was
/// cancelled, starts from the settings without the displaced draft.
#[test]
fn preferences_opened_after_a_displaced_draft_start_without_it() {
    let mut h = harness();
    click(&mut h, "Preferences");
    click_theme_card(&mut h, "Light");
    h.state_mut().dialog = Dialog::About;
    h.state_mut().open_preferences();
    h.run();
    assert_eq!(h.state().preferences().theme, ThemeChoice::Dark);
    click(&mut h, "Cancel");
    assert_eq!(h.state().preferences().theme, ThemeChoice::Dark);
}

/// The panes' navigation bars stay usable beside Preferences, which is not modal.
#[test]
fn pane_navigation_stays_enabled_beside_preferences() {
    let mut h = harness();
    new_project(&mut h);
    h.set_size(egui::vec2(1400., 900.));
    h.run();
    click(&mut h, "Preferences");
    let zoom = h.get_by_role_and_label(egui::accesskit::Role::Button, "Zoom in (Schematic canvas)");
    assert!(!zoom.accesskit_node().is_disabled());
}

/// Cleanup is discoverable in Preferences and shares the ribbon's saved setting. Cancel
/// restores it, Apply keeps it, and page defaults do not change the project or appearance.
#[test]
fn schematic_cleanup_preferences_share_the_menu_setting() {
    let mut h = harness();
    new_project(&mut h);
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    assert!(h.state().preferences.auto_heal_wires);
    click(&mut h, "Preferences");
    click(&mut h, "Schematic");
    let heal = |h: &Harness<'_, PcbApp>| h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Auto-heal wires").accesskit_node().toggled();
    assert_eq!(heal(&h), Some(egui::accesskit::Toggled::True));
    assert_eq!(
        h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Keep wires on delete").accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::True),
        "the schematic page also offers the keep-wires choice, on by default"
    );
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Auto-heal wires").click();
    h.run();
    assert!(!h.state().preferences.auto_heal_wires);
    click(&mut h, "Cancel");
    assert!(h.state().preferences.auto_heal_wires);

    click(&mut h, "Preferences");
    click(&mut h, "Schematic");
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Auto-heal wires").click();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Keep wires on delete").click();
    h.run();
    click(&mut h, "Apply");
    assert!(!h.state().preferences.keep_wires_on_delete);
    click(&mut h, "Restore page defaults");
    assert!(h.state().preferences.auto_heal_wires && h.state().preferences.keep_wires_on_delete);
    click(&mut h, "Cancel");
    assert!(!h.state().preferences.auto_heal_wires && !h.state().preferences.keep_wires_on_delete);
    assert!(!crate::preferences::Preferences::parse(&h.state().preferences.to_text()).auto_heal_wires);
    choose(&mut h, "Modify menu", "Auto-heal wires");
    assert!(h.state().preferences.auto_heal_wires);

    click(&mut h, "Preferences");
    h.query_all_by_role(egui::accesskit::Role::TextInput).next().unwrap().click();
    h.run();
    h.query_all_by_role(egui::accesskit::Role::TextInput).next().unwrap().type_text("smart routing");
    h.run();
    h.run();
    assert!(heal(&h).is_some(), "the search finds Auto-heal wires");
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Auto-heal wires").click();
    h.run();
    click(&mut h, "OK");
    assert!(!h.state().preferences.auto_heal_wires);
    assert_eq!(h.state().session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Keep wires on delete is a Schematic preference with a live target, on by default: Delete
/// leaves the deleted resistor's wire in place, ending where its pin was, and one Undo restores
/// the resistor and its connection. Turned off, Delete removes the wire too.
#[test]
fn keep_wires_preference_applies_to_editor_delete() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    #[cfg(not(target_arch = "wasm32"))]
    {
        h.state_mut().automation.observing = true;
    }
    let session = &mut h.state_mut().session;
    session
        .apply(
            PLACE_SYMBOL,
            &json!({"definition":"resistor","x_nm":20 * pcbcraft_engine::schematic::GRID_NM,"y_nm":0,"expected_revision":session.revision()}),
        )
        .unwrap();
    let ids: Vec<_> = session.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    session
        .apply(
            pcbcraft_engine::DRAW_WIRE,
            &json!({"from":{"symbol":ids[0],"terminal":"2"},"to":{"symbol":ids[1],"terminal":"1"},"bends":[],"expected_revision":session.revision()}),
        )
        .unwrap();
    h.run();
    assert!(h.state().preferences.keep_wires_on_delete);

    let before = h.state().session.snapshot().unwrap();
    let pin = before.wire_path(&before.wires()[0])[0];
    click_canvas(&mut h);
    assert_eq!(h.state().views.active.schematic.selection.symbols, std::collections::BTreeSet::from([ids[0].clone()]));
    h.key_press(Key::Delete);
    h.run();
    let after = h.state().session.snapshot().unwrap();
    assert_eq!(after.symbols().iter().map(|symbol| symbol.id()).collect::<Vec<_>>(), [ids[1].clone()]);
    assert_eq!(after.wires().len(), 1, "the wire stays");
    assert_eq!(after.wire_path(&after.wires()[0]), before.wire_path(&before.wires()[0]));
    assert_eq!(after.endpoint_position(after.wires()[0].endpoints()[0]), Some(pin));
    assert!(matches!(after.wires()[0].endpoints()[0], pcbcraft_engine::schematic::WireEndpoint::Junction(_)), "the former pin end is free");
    click(&mut h, "Undo");
    let restored = h.state().session.snapshot().unwrap();
    assert_eq!((restored.symbols(), restored.wires()), (before.symbols(), before.wires()), "one Undo restores the symbol and its wire");

    click(&mut h, "Preferences");
    click(&mut h, "Schematic");
    let at = pcbcraft_chrome::automation::targets(&h.ctx)
        .into_iter()
        .find(|target| target.name == "prefs:keep_wires_on_delete")
        .expect("prefs:keep_wires_on_delete published")
        .rect
        .center();
    h.hover_at(at);
    h.run_steps(1);
    let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([button(true), button(false)]);
    h.run_steps(3);
    click(&mut h, "OK");
    assert!(!h.state().preferences.keep_wires_on_delete);
    assert!(!crate::preferences::Preferences::parse(&h.state().preferences.to_text()).keep_wires_on_delete);

    if h.state().views.active.schematic.selection.symbols.is_empty() {
        click_canvas(&mut h);
    }
    assert_eq!(h.state().views.active.schematic.selection.symbols, std::collections::BTreeSet::from([ids[0].clone()]));
    h.key_press(Key::Delete);
    h.run();
    let after = h.state().session.snapshot().unwrap();
    assert_eq!((after.symbols().len(), after.wires().len()), (1, 0), "with the setting off the wire goes with the symbol");
}

/// Adding an agent from the AI page returns to the same Preferences window, so Cancel there
/// still puts back changes made before the agent dialog opened.
#[test]
fn adding_an_agent_from_preferences_returns_to_the_same_window() {
    let mut harness = harness();
    click(&mut harness, "Preferences");
    click_theme_card(&mut harness, "Light");
    click(&mut harness, "AI");
    harness.get_by_label("Show AI features");
    click(&mut harness, "Add agent…");
    assert!(matches!(harness.state().dialog, Dialog::Agent { return_to: Some(_), .. }), "{:?}", harness.state().dialog);
    click(&mut harness, "Cancel");
    assert!(matches!(harness.state().dialog, Dialog::Preferences(_)));
    harness.get_by_label("Show AI features");
    click(&mut harness, "Cancel");
    assert!(matches!(harness.state().dialog, Dialog::None));
    assert_eq!(harness.state().preferences().theme, ThemeChoice::Dark);
}

/// Restore page defaults resets the open page only.
#[test]
fn preferences_restore_defaults_for_the_open_page() {
    let mut harness = harness();
    click(&mut harness, "Preferences");
    click_theme_card(&mut harness, "Light");
    click(&mut harness, "Navigation");
    click(&mut harness, "Reversed");
    click(&mut harness, "Center of view");
    click(&mut harness, "Zoom");
    // Mouse buttons sits below the fold now that Wheel and trackpad carries an extra row;
    // scroll it into view explicitly, the same way other below-the-fold preferences do.
    harness.get_by_label("Pan view").scroll_to_me();
    harness.run();
    click(&mut harness, "Pan view");
    assert!(harness.state().preferences().navigation.reverse_zoom);
    assert!(harness.state().preferences().navigation.middle_drag_zoom);
    assert!(harness.state().preferences().navigation.right_drag_pan);
    click(&mut harness, "Restore page defaults");
    assert_eq!(harness.state().preferences().navigation, Navigation::default());
    assert_eq!(harness.state().preferences().theme, ThemeChoice::Light);
    click(&mut harness, "Shortcuts");
    harness.get_by_label("Draw wire");
    harness.state_mut().preferences.navigation.reverse_zoom = true;
    click(&mut harness, "Restore page defaults");
    assert!(harness.state().preferences().navigation.reverse_zoom, "Shortcuts has no defaults of its own");
}

/// Preferences is the shared toolkit window: its pages are listed group by group (Look, Work,
/// Input, Extend), under the search in the title bar.
#[test]
fn preferences_list_pages_by_group_under_a_title_bar_search() {
    let mut harness = harness();
    click(&mut harness, "Preferences");
    let tops: Vec<f32> = ["Appearance", "Views", "Schematic", "PCB Editor", "Libraries", "Saving", "Navigation", "Shortcuts", "AI"]
        .into_iter()
        .map(|page| harness.get_by_role_and_label(egui::accesskit::Role::Button, page).rect().top())
        .collect();
    assert!(tops.is_sorted(), "pages in group order: {tops:?}");
    // The toolkit paints group headings without an accessible node; each takes room above the
    // first page of its group (Work, Input, Extend), and pages within a group sit one row apart.
    let row = tops[1] - tops[0];
    for (index, gap) in tops.windows(2).map(|pair| pair[1] - pair[0]).enumerate().skip(1) {
        let heading = [1, 5, 7].contains(&index);
        assert_eq!(gap > row + 4.0, heading, "gap above {} in {tops:?}", index + 1);
    }
    let search = harness.get_by_label("Search preferences").rect();
    assert!(search.bottom() <= tops[0], "search {search:?} is above the page list");
}

/// Search shows matching rows from every page, finds Theme by "dark", and Enter opens the
/// result's page with the search cleared.
#[test]
fn preferences_search_filters_rows_across_pages() {
    let mut harness = harness();
    click(&mut harness, "Preferences");
    let search = |harness: &mut Harness<'_, PcbApp>, text: &str| {
        harness.get_by_label("Search preferences").click();
        harness.run();
        harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
        harness.get_by_label("Search preferences").type_text(text);
        harness.run();
        harness.run();
    };
    harness.key_press_modifiers(Modifiers::COMMAND, Key::F);
    harness.run();
    harness.event(egui::Event::Text("zoom".into()));
    harness.run();
    harness.run();
    harness.get_by_role_and_label(egui::accesskit::Role::Slider, "Zoom speed");
    harness.get_by_label("Zoom direction");
    assert!(harness.query_by_label("Theme").is_none());
    assert!(harness.query_by_label("Add symbol").is_none());
    // Restore page defaults stays with the page shown before the search (Appearance), not the
    // Navigation rows the results list.
    harness.get_by_label("Reversed").click();
    harness.run();
    harness.state_mut().preferences.scale_percent = 150;
    harness.get_by_label("Restore page defaults").click();
    harness.run();
    assert!(harness.state().preferences().navigation.reverse_zoom);
    assert_eq!(harness.state().preferences().scale_percent, Preferences::default().scale_percent);

    search(&mut harness, "dark");
    harness.get_by_label("Theme");
    assert!(harness.query_by_role_and_label(egui::accesskit::Role::Slider, "Zoom speed").is_none());

    search(&mut harness, "trackpad");
    harness.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Two-finger scroll pans");

    search(&mut harness, "Draw wire");
    harness.get_by_label("Draw wire");
    harness.key_press(Key::Enter);
    harness.run();
    harness.run();
    assert!(harness.query_by_role_and_label(egui::accesskit::Role::Slider, "Zoom speed").is_none());
    assert!(harness.query_all_by_label("Shortcuts").any(|node| node.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)));
    harness.get_by_label("Add symbol");

    search(&mut harness, "qqq");
    harness.get_by_label("No matching preferences");
    harness.key_press(Key::Escape);
    harness.run();
    assert!(matches!(harness.state().dialog, Dialog::Preferences(_)), "Esc clears the search first");
    harness.get_by_label("Add symbol");
}

/// Two-finger scroll pans is a checkbox under the Wheel and trackpad section of Navigation, on
/// by default. Turning it off clears the preference field, and Restore page defaults turns it
/// back on.
#[test]
fn two_finger_scroll_row_toggles_and_restores() {
    let mut harness = harness();
    click(&mut harness, "Preferences");
    click(&mut harness, "Navigation");
    harness.get_by_label("WHEEL AND TRACKPAD");
    assert!(harness.state().preferences().navigation.trackpad_pan);
    let checkbox = egui::accesskit::Role::CheckBox;
    harness.get_by_role_and_label(checkbox, "Two-finger scroll pans").click();
    harness.run();
    assert!(!harness.state().preferences().navigation.trackpad_pan);
    click(&mut harness, "Restore page defaults");
    assert!(harness.state().preferences().navigation.trackpad_pan);
}

/// Reverse horizontal/vertical pan direction are two checkboxes under Scrolling on Navigation.
/// Turning each on sets its preference field, and Restore page defaults turns both off again.
#[test]
fn pan_reversal_rows_toggle_and_restore() {
    let mut harness = harness();
    click(&mut harness, "Preferences");
    click(&mut harness, "Navigation");
    assert!(!harness.state().preferences().navigation.pan_reverse_x);
    assert!(!harness.state().preferences().navigation.pan_reverse_y);
    let checkbox = egui::accesskit::Role::CheckBox;
    harness.get_by_role_and_label(checkbox, "Reverse horizontal pan direction").click();
    harness.run();
    harness.get_by_role_and_label(checkbox, "Reverse vertical pan direction").click();
    harness.run();
    assert!(harness.state().preferences().navigation.pan_reverse_x);
    assert!(harness.state().preferences().navigation.pan_reverse_y);
    click(&mut harness, "Restore page defaults");
    assert!(!harness.state().preferences().navigation.pan_reverse_x);
    assert!(!harness.state().preferences().navigation.pan_reverse_y);
}

/// Reverse horizontal/vertical pan direction and two-finger scroll pans each publish one enabled
/// live target, `prefs:pan_reverse_x`, `prefs:pan_reverse_y` and `prefs:trackpad_pan`, while
/// Navigation is open, and a named click through live UI automation turns its preference field
/// on, as a live client would from `ui.handles`.
#[test]
fn pan_reversal_rows_publish_live_targets() {
    let mut h = harness();
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    click(&mut h, "Preferences");
    click(&mut h, "Navigation");
    let command = |h: &mut Harness<'_, PcbApp>, id: &str, params: Value| -> Value {
        let ctx = h.ctx.clone();
        let answer = pcbcraft_mcp::live::call_editor(
            &mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx },
            &json!({"method":"engine.execute","params":{"command":id,"params":params}}),
        )
        .unwrap();
        let live = h.state().live_control.as_ref().unwrap();
        let owner = live.automation_owner(false, live.current());
        h.state_mut().automation.authorize(owner);
        answer
    };
    let targets = command(&mut h, "ui.handles", json!({"window":0,"prefix":"prefs:"}));
    for handle in ["prefs:pan_reverse_x", "prefs:pan_reverse_y", "prefs:trackpad_pan"] {
        assert!(
            targets["handles"].as_array().unwrap().iter().any(|target| target["name"] == handle && target["enabled"] == true),
            "{handle} is not an enabled live target: {targets}"
        );
    }
    assert!(!h.state().preferences().navigation.pan_reverse_x);
    command(&mut h, "ui.click", json!({"window":0,"target":{"handle":"prefs:pan_reverse_x"}}));
    let ctx = h.ctx.clone();
    let mut completed = false;
    for _ in 0..32 {
        let mut raw = std::mem::take(h.input_mut());
        h.state_mut().automation_input(&ctx, &mut raw);
        *h.input_mut() = raw;
        h.step();
        let status = command(&mut h, "ui.inspect", Value::Null);
        if status["operation"]["state"] != "pending" {
            assert_eq!(status["operation"]["state"], "completed", "{status}");
            h.run();
            completed = true;
            break;
        }
    }
    assert!(completed, "the named click on prefs:pan_reverse_x did not retire");
    assert!(h.state().preferences().navigation.pan_reverse_x);
}

/// With trackpad detection off, such as on X11, Navigation hides "Two-finger scroll pans" and
/// its hint, so the page never promises a gesture this launch cannot recognize, while the
/// pan-reversal rows beside it stay. `ui.handles` under `prefs:` drops `prefs:trackpad_pan` in
/// step, since it is the same row's publish call that stops running, and keeps the two reversal
/// handles a live client still needs.
#[test]
fn two_finger_scroll_row_and_live_target_hide_without_trackpad_detection() {
    let mut h = harness();
    h.state_mut().set_trackpad_detection(crate::TrackpadDetection::Unavailable);
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    click(&mut h, "Preferences");
    click(&mut h, "Navigation");
    h.get_by_label("WHEEL AND TRACKPAD");
    assert!(h.query_by_role_and_label(egui::accesskit::Role::CheckBox, "Two-finger scroll pans").is_none());
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Reverse horizontal pan direction");
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Reverse vertical pan direction");
    let command = |h: &mut Harness<'_, PcbApp>, id: &str, params: Value| -> Value {
        let ctx = h.ctx.clone();
        let answer = pcbcraft_mcp::live::call_editor(
            &mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx },
            &json!({"method":"engine.execute","params":{"command":id,"params":params}}),
        )
        .unwrap();
        let live = h.state().live_control.as_ref().unwrap();
        let owner = live.automation_owner(false, live.current());
        h.state_mut().automation.authorize(owner);
        answer
    };
    let targets = command(&mut h, "ui.handles", json!({"window":0,"prefix":"prefs:"}));
    let handles = targets["handles"].as_array().unwrap();
    assert!(!handles.iter().any(|target| target["name"] == "prefs:trackpad_pan"), "{targets}");
    for handle in ["prefs:pan_reverse_x", "prefs:pan_reverse_y"] {
        assert!(
            handles.iter().any(|target| target["name"] == handle && target["enabled"] == true),
            "{handle} is not an enabled live target: {targets}"
        );
    }
}

/// Grid opacity is on Appearance and found by searching "grid". Its slider moves in 5% steps,
/// Reset returns it to the default, and Cancel puts back what was there when the window opened.
#[test]
fn grid_opacity_preference_steps_resets_and_cancels() {
    let mut harness = harness();
    harness.state_mut().preferences.grid_opacity_percent = 40;
    click(&mut harness, "Preferences");
    harness.get_by_role_and_label(egui::accesskit::Role::Slider, "Grid opacity");
    // The percentage box beside it reads "40%"; the slider itself carries the number.
    harness.get_by_value("40%");
    let slider = harness.query_all_by_role(egui::accesskit::Role::Slider).find(|node| node.accesskit_node().numeric_value() == Some(40.0));
    let (target_node, target_tree) = slider.unwrap().accesskit_node().locate();
    let action = egui::accesskit::Action::Decrement;
    harness.event(egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest { action, target_node, target_tree, data: None }));
    harness.run();
    assert_eq!(harness.state().preferences().grid_opacity_percent, 35);
    click(&mut harness, "Reset");
    assert_eq!(harness.state().preferences().grid_opacity_percent, pcbcraft_chrome::grid::OPACITY_DEFAULT);
    assert!(harness.get_by_label("Reset").accesskit_node().is_disabled());
    click(&mut harness, "Cancel");
    assert_eq!(harness.state().preferences().grid_opacity_percent, 40);

    click(&mut harness, "Preferences");
    harness.query_all_by_role(egui::accesskit::Role::TextInput).next().unwrap().click();
    harness.run();
    harness.query_all_by_role(egui::accesskit::Role::TextInput).next().unwrap().type_text("grid");
    harness.run();
    harness.run();
    harness.get_by_role_and_label(egui::accesskit::Role::Slider, "Grid opacity");
    assert!(harness.query_by_label("Theme").is_none());
}

/// Hiding the grid changes neither where a click places a part nor the project: no revision,
/// no dirty marker, no undo step and the same saved bytes.
#[test]
fn hiding_the_grid_keeps_snapping_and_leaves_the_project_untouched() {
    let mut harness = harness();
    new_project(&mut harness);
    let before = harness.state().session().snapshot().unwrap();
    let revision = harness.state().session().revision();
    let dirty = harness.state().files.dirty(&harness.state().session);
    for percent in [0, 35, 100] {
        harness.state_mut().preferences.grid_opacity_percent = percent;
        harness.run();
        assert_eq!(harness.state().session().revision(), revision);
        assert_eq!(harness.state().files.dirty(&harness.state().session), dirty);
    }
    let after = harness.state().session().snapshot().unwrap();
    assert_eq!(pcbcraft_engine::persistence::encode_documents(after).unwrap(), pcbcraft_engine::persistence::encode_documents(before).unwrap());

    harness.state_mut().preferences.grid_opacity_percent = 0;
    click(&mut harness, "Add symbol (A)");
    select_symbol(&mut harness, "Resistor");
    click_canvas_offset(&mut harness, egui::vec2(40.64 + 3.0, -2.0));
    let schematic = harness.state().session().project().unwrap();
    assert_eq!(schematic.symbols()[0].position, pcbcraft_engine::schematic::Point { x_nm: 4 * pcbcraft_engine::schematic::GRID_NM, y_nm: 0 });
    click(&mut harness, "Undo");
    assert!(harness.state().session().project().unwrap().symbols().is_empty());
}

/// With scrolling set to pan, the wheel moves the schematic instead of zooming it.
#[test]
fn navigation_preferences_change_what_the_wheel_does() {
    let mut harness = harness();
    new_project(&mut harness);
    let wheel = |harness: &mut Harness<'_, PcbApp>, modifiers| {
        harness.hover_at(canvas_center(harness));
        harness.run();
        harness.event(egui::Event::MouseWheel {
            source: egui::MouseWheelSource::Unknown,
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 2.0),
            phase: egui::TouchPhase::Move,
            modifiers,
        });
        harness.run();
    };
    wheel(&mut harness, Modifiers::NONE);
    let zoomed = harness.state().views.active.camera.zoom();
    assert!(zoomed > 1.0);

    harness.state_mut().preferences.navigation.scroll = ScrollAction::Pan;
    wheel(&mut harness, Modifiers::NONE);
    assert_eq!(harness.state().views.active.camera.zoom(), zoomed);
    wheel(&mut harness, Modifiers::COMMAND);
    assert!(harness.state().views.active.camera.zoom() > zoomed);
}

/// Capture placement snaps through the shared engine command and can be undone from the app bar.
#[test]
fn canvas_placement_uses_the_shared_command_and_snaps_to_the_grid() {
    let mut harness = harness();
    new_project(&mut harness);
    click(&mut harness, "Add symbol (A)");
    select_symbol(&mut harness, "Resistor");
    assert!(harness.state().session().project().unwrap().symbols().is_empty());
    harness.get_by_label("Place Resistor · R rotate · Esc to cancel");

    // A click near the center snaps to the schematic origin.
    click_canvas(&mut harness);
    let mut session = Session::default();
    session.execute("project.new", &Value::Null).unwrap();
    session.execute(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": 0, "y_nm": 0, "expected_revision": 1})).unwrap();
    assert_equivalent_sessions(harness.state().session(), &session);
    click_canvas(&mut harness);
    assert_equivalent_sessions(harness.state().session(), &session);
    click(&mut harness, "Undo");
    assert!(harness.state().session().project().unwrap().symbols().is_empty());
    click(&mut harness, "Redo");
    assert_eq!(harness.state().session().project().unwrap().symbols(), session.project().unwrap().symbols());
}

/// Escape leaves library search, then cancels placement; opening a dialog also cancels placement.
#[test]
fn escape_and_opening_a_dialog_cancel_the_placement_preview() {
    let mut harness = harness();
    new_project(&mut harness);
    harness.key_press(Key::A);
    harness.run();
    harness.get_by_label("LED");
    harness.key_press(Key::Escape);
    harness.run();
    assert!(!harness.state().parts.open);
    click_canvas(&mut harness);
    assert!(harness.state().session().project().unwrap().symbols().is_empty());

    harness.key_press(Key::A);
    harness.run();
    select_symbol(&mut harness, "Resistor");
    harness.get_by_label("Place Resistor · R rotate · Esc to cancel");
    harness.key_press(Key::Escape);
    harness.run();
    click_canvas(&mut harness);
    assert!(harness.state().session().project().unwrap().symbols().is_empty());

    harness.key_press(Key::A);
    harness.run();
    select_symbol(&mut harness, "Resistor");
    choose(&mut harness, "File", "Rename Project…");
    harness.get_by_label("Cancel").click();
    harness.run();
    click_canvas(&mut harness);
    assert!(harness.state().session().project().unwrap().symbols().is_empty());
}

/// Locate the actual canvas center after the surrounding workspace panels have laid out.
fn canvas_center(harness: &Harness<'_, PcbApp>) -> egui::Pos2 {
    harness.get_by_label("Schematic canvas").rect().center()
}

/// Click at a known offset from the center of the canvas at the default camera zoom.
fn click_canvas_offset(harness: &mut Harness<'_, PcbApp>, offset: egui::Vec2) {
    let point = canvas_center(harness) + offset;
    click_canvas_at(harness, point);
}

fn click_canvas(harness: &mut Harness<'_, PcbApp>) {
    click_canvas_offset(harness, egui::vec2(2.0, 0.0));
}

/// Send a real pointer click to the canvas at a specified logical position. Release after one
/// input frame so panel animations cannot turn a click into a long press.
pub(super) fn click_canvas_at(harness: &mut Harness<'_, PcbApp>, point: egui::Pos2) {
    harness.hover_at(point);
    harness.run();
    harness.drag_at(point);
    harness.run_steps(1);
    harness.drop_at(point);
    harness.run();
}

/// The grid coordinate under the zoom cursor follows the middle-button pan.
#[test]
fn wheel_zoom_and_middle_pan_preserve_the_placement_coordinate() {
    let mut harness = harness();
    new_project(&mut harness);
    let point = canvas_center(&harness) + egui::vec2(40.64, 0.0);
    harness.hover_at(point);
    harness.run();
    harness.event(egui::Event::MouseWheel {
        source: egui::MouseWheelSource::Unknown,
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, 4.0),
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::NONE,
    });
    harness.run();
    harness.key_press(Key::A);
    harness.run();
    select_symbol(&mut harness, "Resistor");
    let middle = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Middle, pressed, modifiers: Modifiers::NONE };
    harness.event(middle(point, true));
    harness.run();
    let panned = point + egui::vec2(120.0, 65.0);
    harness.hover_at(panned);
    harness.run();
    harness.event(middle(panned, false));
    harness.run();
    assert_eq!(harness.state().session().revision(), 1);
    click_canvas_at(&mut harness, panned);
    let schematic = harness.state().session().project().unwrap();
    assert_eq!(schematic.symbols()[0].position, pcbcraft_engine::schematic::Point { x_nm: 4 * pcbcraft_engine::schematic::GRID_NM, y_nm: 0 });
}

/// Fit frames an empty sheet's whole paper, painted in the theme's paper colour, without
/// advancing the project revision. Grid dots continue outside the paper by default and stay on
/// it when the person turns that off.
#[test]
fn zoom_to_fit_on_an_empty_sheet_frames_its_paper() {
    let mut harness = harness();
    new_project(&mut harness);
    harness.hover_at(egui::pos2(600.0, 400.0));
    harness.run();
    harness.event(egui::Event::Zoom(2.0));
    harness.run();
    click(&mut harness, "Fit schematic");
    assert_eq!(harness.state().session().revision(), 1);
    let canvas = harness.get_by_label("Schematic canvas").rect();
    let [min, max] = harness.state().session().project().unwrap().page().unwrap().corners();
    let camera = &harness.state().views.active.camera;
    let paper = egui::Rect::from_two_pos(camera.screen(min, canvas), camera.screen(max, canvas));
    assert!(canvas.contains_rect(paper), "{paper:?} inside {canvas:?}");
    assert!(paper.width() > canvas.width() / 2.0 || paper.height() > canvas.height() / 2.0, "Fit zooms to the paper");
    let shapes = &harness.output().shapes;
    assert!(
        shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.fill == harness.state().preferences.paper().fill() && r.rect == paper))
    );
    let dots = |harness: &Harness<'_, PcbApp>| -> Vec<egui::Pos2> {
        harness
            .output()
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Circle(dot) if canvas.contains(dot.center) && dot.radius == pcbcraft_chrome::theme::SCHEMATIC_GRID_DOT_RADIUS => {
                    Some(dot.center)
                }
                _ => None,
            })
            .collect()
    };
    assert!(dots(&harness).iter().any(|dot| !paper.contains(*dot)), "grid dots continue outside the paper by default");
    harness.state_mut().preferences.schematic_grid_outside_paper = false;
    harness.run();
    let on_paper = dots(&harness);
    assert!(!on_paper.is_empty() && on_paper.iter().all(|dot| paper.contains(*dot)), "grid dots only on the paper when turned off");
    assert_eq!(harness.state().session().revision(), 1);
}

/// Resolve the actual library pin through the canvas camera so fixture geometry can evolve.
fn pin_screen(harness: &Harness<'_, PcbApp>, symbol: usize, pin: usize) -> egui::Pos2 {
    let point = harness.state().session().project().unwrap().symbols()[symbol].pins()[pin];
    harness.state().views.active.camera.screen(point, harness.get_by_label("Schematic canvas").rect())
}

/// Click an exact pin without assuming a particular symbol-library revision.
fn click_pin(harness: &mut Harness<'_, PcbApp>, symbol: usize, pin: usize) {
    let point = pin_screen(harness, symbol, pin);
    click_canvas_at(harness, point);
}

/// Place a resistor and LED through the canvas so their exact terminal positions are known.
fn wiring_project(harness: &mut Harness<'_, PcbApp>) {
    new_project(harness);
    click(harness, "Add symbol (A)");
    select_symbol(harness, "Resistor");
    click_canvas(harness);
    click(harness, "Add symbol (A)");
    select_symbol(harness, "LED");
    harness.get_by_label("Place LED · R rotate · Esc to cancel");
    click_canvas_offset(harness, egui::vec2(203.2, 60.96));
    assert_eq!(harness.state().session().project().unwrap().symbols()[1].definition.id, "led");
}

/// Capture wiring produces a shared connection that the app bar can undo and redo.
#[test]
fn the_wire_tool_runs_the_shared_command_and_is_undoable() {
    let mut harness = harness();
    wiring_project(&mut harness);
    click(&mut harness, "Draw wire (W)");
    click_pin(&mut harness, 0, 1);
    harness.get_by_label("Wire · Click corners · Enter finish · Space flip · Esc cancel");
    assert_eq!(harness.state().session().revision(), 3);
    click_pin(&mut harness, 1, 0);

    let inspected = harness.state().session().inspect();
    let schematic = &inspected["project"]["schematic"];
    assert_eq!(
        schematic["wires"],
        json!([{
            "id": "wire-4",
            "from": {"symbol": "symbol-2", "terminal": "2"},
            "to": {"symbol": "symbol-3", "terminal": "1"},
            "bends": [{"x_nm": 21_590_000, "y_nm": 0}],
            "path": [{"x_nm": 5_080_000, "y_nm": 0}, {"x_nm": 21_590_000, "y_nm": 0}, {"x_nm": 21_590_000, "y_nm": 7_620_000}],
        }])
    );
    assert_eq!(schematic["netlist"]["nets"].as_array().unwrap().len(), 1);
    click(&mut harness, "Undo");
    assert!(harness.state().session().project().unwrap().wires().is_empty());
    click(&mut harness, "Redo");
    assert_eq!(&harness.state().session().inspect()["project"]["schematic"], schematic);
}

/// At a compact width, ribbon actions remain reachable and the right card leaves canvas room.
#[test]
fn compact_ribbon_places_and_wires_symbols_with_a_floating_inspector() {
    let mut harness = harness();
    harness.set_size(egui::vec2(400.0, 600.0));
    harness.run();
    new_project(&mut harness);
    // The floating Browser would cover the narrow canvas where the parts go.
    click(&mut harness, "View");
    click_ribbon(&mut harness, "Toggle Browser", "Panels", "Browser");
    click(&mut harness, "Capture");

    // In a narrow window the parts list scrolls, so search for each part and press Enter.
    for (name, x) in [("Resistor", -81.28), ("LED", 81.28)] {
        // Too narrow for every button: a folded command is picked from the menu holding it.
        click_ribbon(&mut harness, "Add symbol (A)", "Place", "Symbol");
        harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
        harness.get_by_role(egui::accesskit::Role::TextInput).type_text(name);
        harness.run();
        harness.key_press(Key::Enter);
        harness.run();
        click_canvas_offset(&mut harness, egui::vec2(x, 0.0));
    }
    click_ribbon(&mut harness, "Draw wire (W)", "Connect", "Wire");
    click_pin(&mut harness, 0, 1);
    click_pin(&mut harness, 1, 0);
    let wired = harness.state().session().inspect();
    assert_eq!(wired["project"]["schematic"]["wires"].as_array().unwrap().len(), 1);

    let full_width = harness.get_by_label("Schematic canvas").rect().width();
    toggle_net_inspector(&mut harness);
    harness.get_by_label("R1.2");
    harness.get_by_label("D1.1");
    let canvas = harness.get_by_label("Schematic canvas").rect();
    assert_eq!(canvas.width(), full_width, "the inspector floats without resizing the canvas");
    toggle_net_inspector(&mut harness);
    assert_eq!(harness.state().session().inspect(), wired);
}

#[test]
fn wiring_accepts_empty_space_and_escape_discards_the_preview() {
    let mut harness = harness();
    wiring_project(&mut harness);
    let before = harness.state().session().inspect();
    harness.key_press(Key::W);
    harness.run();
    click_pin(&mut harness, 0, 1);
    click_canvas_offset(&mut harness, egui::vec2(100.0, 36.0));
    harness.get_by_label("Wire · Click corners · Enter finish · Space flip · Esc cancel");
    harness.key_press(Key::Escape);
    harness.run();
    click_pin(&mut harness, 1, 0);
    assert_eq!(harness.state().session().inspect(), before);
}

/// A opens the catalog; confirming search closes it and leaves an ordinary placement preview.
#[test]
fn the_parts_browser_searches_and_places_parts() {
    let mut h = harness();
    new_project(&mut h);
    let canvas = h.get_by_label("Schematic canvas").rect();
    h.key_press(Key::A);
    h.run();
    h.get_by_label("Search parts").type_text("cap");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(!h.state().parts.open);
    assert_eq!(h.get_by_label("Schematic canvas").rect(), canvas);
    click_canvas(&mut h);
    assert_eq!(first_symbol(&h, "kind"), "capacitor");
}

/// Cancelling the modal or the resulting placement leaves authored data unchanged.
#[test]
fn cancelling_catalog_and_placement_leaves_the_project_unchanged() {
    let mut h = harness();
    new_project(&mut h);
    let before = h.state().session.inspect();
    h.key_press(Key::A);
    h.run();
    click(&mut h, "Cancel");
    assert_eq!(h.state().session.inspect(), before);
    h.key_press(Key::A);
    h.run();
    select_symbol(&mut h, "Capacitor");
    h.key_press(Key::Escape);
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none());
    assert_eq!(h.state().session.inspect(), before);
}

fn capacitor_drag_start(harness: &mut Harness<'_, PcbApp>) -> egui::Pos2 {
    harness.get_by_label("Capacitor").scroll_to_me();
    harness.run();
    harness.get_by_label("Capacitor").rect().center()
}

/// Dragging a part previews it on the snapped grid before release, places it through the shared
/// command, and leaves the browser open for the next one.
#[test]
fn dragging_a_part_onto_the_sheet_places_it() {
    let mut harness = harness();
    new_project(&mut harness);
    harness.key_press(Key::A);
    harness.run();
    let from = capacitor_drag_start(&mut harness);
    let to = canvas_center(&harness) + egui::vec2(306.0, 3.0);
    harness.event(egui::Event::PointerMoved(from));
    harness.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    harness.run();
    for step in 1..=6 {
        harness.event(egui::Event::PointerMoved(from + (to - from) * (step as f32 / 6.0)));
        harness.run();
    }
    let canvas = harness.get_by_label("Schematic canvas").rect();
    let preview = harness
        .output()
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::LineSegment { points, stroke }
                if stroke.color == Tokens::drawing().accent && points.iter().all(|point| canvas.contains(*point)) =>
            {
                Some(egui::Rect::from_two_pos(points[0], points[1]))
            }
            _ => None,
        })
        .reduce(|a, b| a.union(b))
        .expect("The dragged part must have a visible preview before release");
    let snapped = canvas.center() + egui::vec2(304.8, 0.0);
    assert!(preview.center().distance(snapped) < 0.1, "The preview must snap to the placement grid: {preview:?}");
    assert!(harness.state().session().project().unwrap().symbols().is_empty());
    harness.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    harness.run();
    assert_eq!(first_symbol(&harness, "kind"), "capacitor");
    assert_eq!(first_symbol(&harness, "x_nm"), 30 * pcbcraft_engine::schematic::GRID_NM);
    assert_eq!(first_symbol(&harness, "y_nm"), 0);
    assert!(!harness.state().parts.open);
}

/// An edit during a browser drag invalidates that gesture without reverting the intervening edit.
#[test]
fn an_intervening_edit_cancels_a_browser_drag() {
    let mut harness = harness();
    resistor_at_origin(&mut harness);
    harness.key_press(Key::A);
    harness.run();
    let from = capacitor_drag_start(&mut harness);
    let to = canvas_center(&harness) + egui::vec2(304.8, 0.0);
    harness.drag_at(from);
    harness.run();
    harness.hover_at(from + egui::vec2(8.0, 0.0));
    harness.run();
    harness.hover_at(to);
    harness.run();

    let revision = harness.state().session().revision();
    let params = json!({"symbol": "symbol-2", "x_nm": 0, "y_nm": 1_270_000, "expected_revision": revision});
    harness.state_mut().session.apply(MOVE_SYMBOL, &params).unwrap();
    let after_edit = harness.state().session().inspect();
    harness.run();
    harness.drop_at(to);
    harness.run();
    assert_eq!(harness.state().session().inspect(), after_edit, "A stale browser drag must not place a symbol");
}

/// Place a resistor at the schematic origin, which sits at the canvas center.
pub(super) fn resistor_at_origin(harness: &mut Harness<'_, PcbApp>) {
    new_project(harness);
    let revision = harness.state().session().revision();
    harness.state_mut().session.apply(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": 0, "y_nm": 0, "expected_revision": revision})).unwrap();
    harness.run();
}

/// Build the physical-board fixture through the explicit New PCB path, then return to Capture.
/// Schematic-only fixtures continue to use `resistor_at_origin`.
pub(super) fn resistor_with_board_at_origin(harness: &mut Harness<'_, PcbApp>) {
    harness.state_mut().start_new_project_in(Workspace::Board);
    {
        let app = harness.state_mut();
        app.views.active.switch(Workspace::Schematic, &app.session);
        let revision = app.session.revision();
        app.session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":revision})).unwrap();
    }
    harness.run();
}

/// The first symbol's field as project inspection reports it.
fn first_symbol(harness: &Harness<'_, PcbApp>, field: &str) -> Value {
    harness.state().session().inspect()["project"]["schematic"]["symbols"][0][field].clone()
}

/// Click a symbol to select it, then R rotates it, E edits its fields and Delete removes it,
/// each through the shared commands. Escape clears the selection.
#[test]
fn a_selected_symbol_rotates_edits_and_deletes_with_kicad_keys() {
    let mut harness = harness();
    resistor_at_origin(&mut harness);
    click_canvas(&mut harness);
    assert_eq!(harness.state().views.active.schematic.selection.single_symbol(), Some("symbol-2"));
    harness.get_by_label("R1 selected · R rotate · E edit fields · Del delete");

    harness.key_press(Key::R);
    harness.run();
    assert_eq!(first_symbol(&harness, "rotation"), 90);

    harness.key_press(Key::E);
    harness.run();
    let value = harness.get_by_label("Value");
    value.click();
    harness.run();
    harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
    harness.get_by_label("Value").type_text("4.7k");
    harness.run();
    click(&mut harness, "OK");
    assert_eq!(first_symbol(&harness, "value"), "4.7k");
    assert!(matches!(harness.state().dialog, Dialog::None));

    harness.key_press(Key::Escape);
    harness.run();
    assert!(harness.state().views.active.schematic.selection.is_empty());
    click_canvas(&mut harness);
    harness.key_press(Key::Delete);
    harness.run();
    assert!(harness.state().session().project().unwrap().symbols().is_empty());
    assert!(harness.state().views.active.schematic.selection.is_empty());
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    harness.run();
    assert_eq!(first_symbol(&harness, "value"), "4.7k");
}

/// Right-clicking a symbol selects it and offers Rotate, Edit Fields and Delete. A taken
/// reference stays in the Edit Fields dialog with the reason.
#[test]
fn the_symbol_context_menu_rotates_and_edits() {
    let mut harness = harness();
    resistor_at_origin(&mut harness);
    let point = canvas_center(&harness);
    harness.hover_at(point);
    harness.run();
    for pressed in [true, false] {
        harness.event(egui::Event::PointerButton { pos: point, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        harness.run();
    }
    assert_eq!(harness.state().views.active.schematic.selection.single_symbol(), Some("symbol-2"));
    harness.get_by_label("Delete");
    click(&mut harness, "Rotate");
    assert_eq!(first_symbol(&harness, "rotation"), 90);

    let revision = harness.state().session().revision();
    harness
        .state_mut()
        .session
        .apply(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": 25_400_000, "y_nm": 0, "expected_revision": revision}))
        .unwrap();
    harness.state_mut().views.active.schematic.selection = Selection::one_symbol("symbol-2".to_owned());
    harness.state_mut().edit_selected(SymbolAction::EditFields);
    harness.run();
    let reference = harness.get_by_label("Reference");
    reference.click();
    harness.run();
    harness.key_press_modifiers(Modifiers::COMMAND, Key::A);
    harness.get_by_label("Reference").type_text("R2");
    harness.run();
    click(&mut harness, "OK");
    harness.get_by_label("another component is already R2");
    assert!(matches!(harness.state().dialog, Dialog::EditFields(_)));
}

fn open_wire_context(harness: &mut Harness<'_, PcbApp>) {
    let point = canvas_center(harness) + egui::vec2(80.0, 100.0);
    harness.hover_at(point);
    harness.run();
    for pressed in [true, false] {
        harness.event(egui::Event::PointerButton { pos: point, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        harness.run();
    }
    harness.get_by_label("Cancel");
}

#[test]
fn dismissing_the_wire_menu_over_a_pin_does_not_commit() {
    let mut harness = harness();
    wiring_project(&mut harness);
    harness.key_press(Key::W);
    harness.run();
    click_pin(&mut harness, 0, 1);
    open_wire_context(&mut harness);
    let destination = pin_screen(&harness, 1, 0);
    click_canvas_at(&mut harness, destination);
    assert!(harness.query_by_label("Cancel").is_none());
    assert!(harness.state().session().project().unwrap().wires().is_empty());
    harness.get_by_label("Wire · Click corners · Enter finish · Space flip · Esc cancel");
    click_canvas_at(&mut harness, destination);
    assert_eq!(harness.state().session().project().unwrap().wires().len(), 1);
}

/// Both cancellation paths discard the draft, with no revision or undo change.
#[test]
fn the_wire_menu_cancel_button_and_escape_both_discard_the_preview() {
    let mut harness = harness();
    wiring_project(&mut harness);
    let before = harness.state().session().inspect();
    for escape in [false, true] {
        harness.key_press(Key::W);
        harness.run();
        click_pin(&mut harness, 0, 1);
        open_wire_context(&mut harness);
        if escape {
            harness.key_press(Key::Escape);
        } else {
            harness.get_by_label("Cancel").click();
        }
        harness.run();
        assert!(harness.query_by_label("Cancel").is_none());
        assert!(harness.query_by_label("Wire · Click corners · Enter finish · Space flip · Esc cancel").is_none());
        click_pin(&mut harness, 1, 0);
        assert_eq!(harness.state().session().inspect(), before);
        // That click may start a new wire; W would now act as a click on it, so leave the tool.
        for _ in 0..2 {
            harness.key_press(Key::Escape);
            harness.run();
        }
        assert!(harness.state().views.active.schematic.tool.is_none());
    }
}

/// Drag a wired symbol, keeping the preview outside history and committing one move on release.
/// A drag preserves the wire and can be reverted with one click on Undo.
#[test]
fn dragging_a_symbol_preserves_connectivity_and_is_one_undo_step() {
    let mut harness = harness();
    wiring_project(&mut harness);
    click(&mut harness, "Draw wire (W)");
    click_pin(&mut harness, 0, 1);
    click_pin(&mut harness, 1, 0);
    harness.key_press(Key::Escape);
    harness.run();
    let before = harness.state().session().snapshot().unwrap();
    let revision = harness.state().session().revision();
    let start = canvas_center(&harness);
    let end = start + egui::vec2(0.0, 40.64);
    harness.drag_at(start);
    harness.run();
    harness.hover_at(end);
    harness.run();
    assert_eq!(harness.state().session().revision(), revision);
    harness.drop_at(end);
    harness.run();
    let moved = harness.state().session().project().unwrap();
    assert_eq!(harness.state().session().revision(), revision + 1);
    assert_eq!(moved.symbols()[0].position.y_nm, 4 * pcbcraft_engine::schematic::GRID_NM);
    assert!(before.same_connectivity(moved));
    assert_eq!(
        before.wires().iter().map(|w| (w.id(), w.endpoints())).collect::<Vec<_>>(),
        moved.wires().iter().map(|w| (w.id(), w.endpoints())).collect::<Vec<_>>()
    );
    // The move may heal authored end legs, while terminal identities and net membership stay.
    assert!(moved.wire_path(&moved.wires()[0]).windows(2).all(|p| p[0] != p[1]));
    click(&mut harness, "Undo");
    assert_eq!(harness.state().session().project().unwrap().symbols(), before.symbols());
}

#[cfg(not(target_arch = "wasm32"))]
mod live_mcp {
    mod catalog_cache;
    mod compact_list;
    mod coordinate_properties;
    mod describe_commands;
    mod file_commands;
    mod net_names_lost;
    mod pin_pad_counterparts;
    mod sheet_pins;

    use std::{
        thread,
        time::{Duration, Instant},
    };

    use pcbcraft_mcp::{
        PROTOCOL_VERSION, Server,
        live::{Remote, TOKEN_ENV},
    };

    use super::*;

    /// Run the MCP request on a separate thread while the real editor handles its frames.
    fn tool(harness: &mut Harness<'_, PcbApp>, connection: (u16, &str), name: &str, arguments: Value) -> Value {
        thread::scope(|scope| {
            let request = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": name, "arguments": arguments}});
            let worker = scope.spawn(move || {
                let mut server = Server::new(Box::new(Remote::new(connection.0, connection.1).unwrap()));
                let initialize = server
                    .handle(json!({
                        "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": PROTOCOL_VERSION}
                    }))
                    .unwrap();
                assert_eq!(initialize["result"]["protocolVersion"], PROTOCOL_VERSION);
                server.handle(request)
            });
            let deadline = Instant::now() + Duration::from_secs(6);
            while !worker.is_finished() && Instant::now() < deadline {
                harness.step();
                thread::sleep(Duration::from_millis(2));
            }
            assert!(worker.is_finished(), "MCP call timed out: {name}");
            worker.join().unwrap().unwrap()["result"].clone()
        })
    }

    /// Read the structured tool payload and report an MCP failure if the call was refused.
    fn payload(result: Value) -> Value {
        assert_ne!(result["isError"], true, "{result}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    /// Locate the painted wire in the frame, including the orthogonal path after a pin moves.
    fn painted_wire(harness: &Harness<'_, PcbApp>) -> Vec<egui::Pos2> {
        let color = Tokens::get().schematic_wire;
        harness
            .output()
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::LineSegment { points, stroke } if stroke.color == color => Some(points.to_vec()),
                egui::Shape::Path(path) if matches!(path.stroke.color, egui::epaint::ColorMode::Solid(ink) if ink == color) => {
                    Some(path.points.clone())
                }
                _ => None,
            })
            .unwrap()
    }

    /// Move a wired resistor through MCP, verify the canvas and undo history, then revoke access.
    #[test]
    fn local_mcp_moves_the_open_schematic_and_shares_undo() {
        let mut harness = harness();
        assert!(harness.state().live_control.is_none());
        wiring_project(&mut harness);
        click(&mut harness, "Draw wire (W)");
        click_pin(&mut harness, 0, 1);
        click_pin(&mut harness, 1, 0);
        let before_wire = painted_wire(&harness);

        choose(&mut harness, "Help", "Connect AI assistants…");
        click(&mut harness, "Enable local connection");
        click(&mut harness, "Copy configuration");
        let config = harness.state().live_control.as_ref().unwrap().client_configuration();
        let config: Value = serde_json::from_str(&config).unwrap();
        let settings = &config["mcpServers"]["pcbcraft-live"];
        let port: u16 = settings["args"][2].as_str().unwrap().parse().unwrap();
        let token = settings["env"][TOKEN_ENV].as_str().unwrap();
        assert_eq!(settings["args"], json!(["mcp", "--connect", port.to_string(), "--wait", "630"]));
        click(&mut harness, "Close");

        let connection = (port, token);
        // The whole live catalog, the largest one, stays readable by agents whose clients move a
        // text result over 50,000 characters to a file they cannot open (#636): the compact list
        // is generated to 40,000 characters (`COMPACT_LIST_BUDGET`), which leaves room for the
        // JSON escaping of the reply (a backslash per quote) under 50,000 however many commands
        // there are, and lists every command or counts it in a folded namespace line.
        let listed = tool(&mut harness, connection, "list_commands", json!({"detail": false}));
        let size: usize = listed["content"].as_array().unwrap().iter().map(|part| part["text"].as_str().unwrap().chars().count()).sum();
        assert!(size <= 40_000, "compact list_commands without a filter returned {size} characters");
        assert_eq!(pcbcraft_mcp::COMPACT_LIST_BUDGET, 40_000);
        let escaped: usize = listed["content"].as_array().unwrap().iter().map(|part| part["text"].to_string().chars().count()).sum();
        assert!(escaped < 50_000, "compact list_commands without a filter is {escaped} characters JSON-escaped");
        let compact = payload(listed);
        let listed_ids = compact.as_array().unwrap().iter().filter(|command| command.get("id").is_some()).count();
        let folded: u64 = compact.as_array().unwrap().iter().filter_map(|line| line["more"].as_u64()).sum();
        let live_engine = pcbcraft_engine::catalog().iter().filter(|command| !pcbcraft_engine::headless_only(command.id)).count();
        let live = live_engine + window_commands::window_catalog().len() + crate::ui_automation::catalog().len();
        assert_eq!(listed_ids + usize::try_from(folded).unwrap(), live);
        let commands = payload(tool(&mut harness, connection, "list_commands", json!({})));
        let ids: Vec<&str> = commands.as_array().unwrap().iter().filter_map(|command| command["id"].as_str()).collect();
        assert_eq!(ids.len(), live);
        assert!(!ids.contains(&pcbcraft_engine::kicad_import::IMPORT));
        assert!(!ids.contains(&pcbcraft_engine::easyeda_import::IMPORT));
        for id in [
            MOVE_SYMBOL,
            pcbcraft_engine::DELETE_WIRE,
            "edit.undo",
            "view.split",
            "window.set_panel",
            "app.set_preferences",
            "ui.handles",
            "ui.click",
        ] {
            assert!(ids.contains(&id), "{id}");
        }
        let before = payload(tool(&mut harness, connection, "inspect_project", json!({})));
        let from = &before["project"]["schematic"];
        let request = json!({"command": MOVE_SYMBOL, "params": {
            "symbol": from["symbols"][0]["id"], "x_nm": 0, "y_nm": 5_080_000, "expected_revision": before["revision"]
        }});
        let moved = payload(tool(&mut harness, connection, "execute", request.clone()));
        let to = &moved["project"]["schematic"];
        assert_eq!(to["symbols"][0]["y_nm"], 5_080_000);
        for key in ["id", "from", "to"] {
            assert_eq!(to["wires"][0][key], from["wires"][0][key]);
        }
        assert_eq!(to["netlist"], from["netlist"]);
        assert_eq!(to["wires"][0]["path"][0], json!({"x_nm": 5_080_000, "y_nm": 5_080_000}), "its drawn route follows the pin");
        let after_wire = painted_wire(&harness);
        assert_ne!(after_wire, before_wire);
        assert_eq!(after_wire.last(), before_wire.last());
        assert!(harness.state().files.dirty(&harness.state().session));

        let stale = tool(&mut harness, connection, "execute", request);
        assert_eq!(stale["isError"], true);
        assert!(stale["content"][0]["text"].as_str().unwrap().contains("project changed"));
        let denied = tool(&mut harness, connection, "execute", json!({"command": "project.new", "params": {"name": "other"}}));
        assert_eq!(denied["isError"], true);
        assert!(denied["content"][0]["text"].as_str().unwrap().contains("unsaved changes"), "{denied}");
        // The move reply is the inspection plus its `net_changes` report; this move joins or splits nothing.
        let mut inspected = moved.clone();
        let net_changes = inspected.as_object_mut().unwrap().remove("net_changes").unwrap_or_else(|| panic!("{moved}"));
        assert_eq!(net_changes["connectivity"]["count"], 0, "{moved}");
        assert_eq!(harness.state().session().inspect(), inspected);

        click(&mut harness, "Undo");
        let undone = payload(tool(&mut harness, connection, "inspect_project", json!({})));
        assert_eq!(undone["project"], before["project"]);
        assert_eq!(painted_wire(&harness), before_wire);
        click(&mut harness, "Redo");
        let redone = payload(tool(&mut harness, connection, "inspect_project", json!({})));
        assert_eq!(redone["project"], moved["project"]);
        assert_eq!(painted_wire(&harness), after_wire);

        choose(&mut harness, "Help", "Connect AI assistants…");
        click(&mut harness, "Disable connection");
        assert!(harness.state().live_control.is_none());
        let disconnected = tool(&mut harness, connection, "inspect_project", json!({}));
        assert_eq!(disconnected["isError"], true);
    }

    /// Enable the window's connection through Help and return its port and credential.
    fn connect(harness: &mut Harness<'_, PcbApp>) -> (u16, String) {
        choose(harness, "Help", "Connect AI assistants…");
        click(harness, "Enable local connection");
        let config: Value = serde_json::from_str(&harness.state().live_control.as_ref().unwrap().client_configuration()).unwrap();
        click(harness, "Close");
        let settings = &config["mcpServers"]["pcbcraft-live"];
        (settings["args"][2].as_str().unwrap().parse().unwrap(), settings["env"][TOKEN_ENV].as_str().unwrap().to_owned())
    }

    /// The actual editor and Remote exchange complete previews or a normal MCP tool error.
    #[test]
    fn designator_lock_live_preview_obeys_frame_budget() {
        use pcbcraft_engine::{
            SET_SYMBOL_FIELDS, persistence,
            schematic::fields::{Field, Metadata},
        };
        let mut h = harness();
        resistor_at_origin(&mut h);
        let (port, token) = connect(&mut h);
        let preview = |revision| {
            json!({"command":SET_SYMBOL_FIELDS,"inspect":false,"params":{"symbol":"symbol-2","reference":"R1","value":"R",
                "designator_locked":true,"dry_run":true,"expected_revision":revision}})
        };
        let revision = h.state().session.revision();
        let result = payload(tool(&mut h, (port, &token), "execute", preview(revision)));
        assert_eq!(result["revision"], revision);
        assert_eq!(result["provisional"], true);
        assert_eq!(result["changes"].as_array().unwrap().len(), 1);
        let change = &result["changes"][0];
        assert_eq!(change["path"], persistence::ENTRY_POINT);
        let proposed: Value = serde_json::from_str(change["after"].as_str().unwrap()).unwrap();
        assert_eq!(proposed["components"][0]["designator_locked"], true);
        assert!(!h.state().session.project().unwrap().components().next().unwrap().designator_locked());

        let session = &mut h.state_mut().session;
        for index in 1..18 {
            session
                .apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":index*25_400_000i64,"y_nm":0,"expected_revision":session.revision()}))
                .unwrap();
        }
        // Both raw document texts fit together; escaping the embedded quotes makes the wire
        // reply too large. This detects a check that only adds raw document lengths.
        let fields = (1..=64)
            .map(|index| (uuid::Uuid::from_u128(index).to_string(), Field { name: format!("Field {index}"), value: "\"".repeat(2048) }))
            .collect();
        let metadata = Metadata { fields, ..Metadata::default() };
        let symbols: Vec<_> = session.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
        for symbol in &symbols[..17] {
            super::designator_locks::native_limit_fields(session, symbol, json!({"metadata":metadata}));
        }
        let predecessor = session.snapshot().unwrap();
        super::designator_locks::native_limit_fields(session, &symbols[17], json!({"metadata":metadata}));
        let snapshot = session.snapshot().unwrap();
        let documents = persistence::encode_documents(snapshot.clone()).unwrap();
        assert!(2 * documents[persistence::ENTRY_POINT].len() < (16 << 20));
        let revision = session.revision();
        let refused = tool(&mut h, (port, &token), "execute", preview(revision));
        assert_eq!(refused["isError"], true);
        assert_eq!(refused["structuredContent"]["error"]["code"], "cap_exceeded");
        assert_eq!(refused["content"][0]["text"], "The symbol-field preview exceeds the 16 MiB live reply limit; no edit was applied.");
        let session = &mut h.state_mut().session;
        assert_eq!(session.revision(), revision);
        assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
        assert!(session.project().unwrap().components().all(|part| !part.designator_locked()));
        session.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&predecessor, &session.snapshot().unwrap()));
    }

    /// Preview, apply and undo a live sheet-scoped transfer with a large off-screen graph.
    #[test]
    fn package_completion_live_transfer_preserves_scope_and_history() {
        use pcbcraft_engine::{COMPLETE_PACKAGES, CONNECT_PINS, library::sources, sheets::CREATE_SHEET};

        const BACKGROUND_SYMBOLS: usize = 1_024;
        const BACKGROUND_WIRES: usize = 256;
        let mut h = harness();
        new_project(&mut h);
        let (sheet, host, donor) = {
            let session = &mut h.state_mut().session;
            session
                .execute(
                    sources::LOAD,
                    &json!({"source":"completion-test","documents":{
                        "library.json":include_str!("../../../examples/native-parts/library.json"),
                        "symbols/dual.json":include_str!("../../../examples/native-parts/symbols/dual-amplifier.json"),
                    }}),
                )
                .unwrap();
            let definition = session.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
            let digest = sources::symbol_digest(&definition).unwrap();
            let sheet = session.project().unwrap().sheet_target();
            for (unit, x) in [("a", 0), ("b", 25_400_000)] {
                session
                    .apply(
                        PLACE_SYMBOL,
                        &json!({"library":"parts-demo","definition":"dual-amplifier","definition_revision":1,
                    "definition_digest":digest,"sheet":sheet.id(),"unit":unit,"x_nm":x,"y_nm":0,"expected_revision":session.revision()}),
                    )
                    .unwrap();
            }
            let symbols = session.project().unwrap().symbols();
            let host = symbols[0].clone();
            let donor = symbols[1].clone();
            session
                .apply(
                    CONNECT_PINS,
                    &json!({"sheet":sheet.id(),"from":{"symbol":donor.id(),"terminal":"5"},
                "to":{"symbol":donor.id(),"terminal":"6"},"expected_revision":session.revision()}),
                )
                .unwrap();
            session.apply(CREATE_SHEET, &json!({"name":"Background","expected_revision":session.revision()})).unwrap();
            let background = session.project().unwrap().sheets().nth(1).unwrap().target;
            for i in 0..BACKGROUND_SYMBOLS as i64 {
                session
                    .apply(
                        PLACE_SYMBOL,
                        &json!({"definition":"resistor","sheet":background.id(),"auto_heal":false,
                    "x_nm":(i%32)*25_400_000,"y_nm":(i/32)*25_400_000,"expected_revision":session.revision()}),
                    )
                    .unwrap();
            }
            let ids: Vec<_> = session.project().unwrap().for_sheet(background).unwrap().symbols().iter().map(|s| s.id()).collect();
            assert_eq!(ids.len(), BACKGROUND_SYMBOLS);
            for pair in ids.as_chunks::<2>().0.iter().take(BACKGROUND_WIRES) {
                session
                    .apply(
                        CONNECT_PINS,
                        &json!({"sheet":background.id(),"from":{"symbol":pair[0],"terminal":"2"},
                    "to":{"symbol":pair[1],"terminal":"1"},"expected_revision":session.revision()}),
                    )
                    .unwrap();
            }
            assert_eq!(session.project().unwrap().for_sheet(background).unwrap().wires().len(), BACKGROUND_WIRES);
            (sheet, host, donor)
        };
        h.run();
        let (port, token) = connect(&mut h);
        let before = h.state().session.snapshot().unwrap();
        let revision = h.state().session.revision();
        let expected_net = before.electrical_connectivity();
        let expected_pin = before.wires()[0].terminals()[0];
        let expected_name = expected_net.net_name(expected_net.net_index_for(expected_pin).unwrap());
        let request = |dry_run| {
            json!({"command":COMPLETE_PACKAGES,"inspect":false,"params":{
            "scope":"sheet","sheet":sheet.id(),"dry_run":dry_run,"expected_revision":revision}})
        };
        let preview = payload(tool(&mut h, (port, &token), "execute", request(true)));
        assert_eq!(preview["revision"], revision);
        assert_eq!(preview["changes"].as_array().unwrap().len(), 1);
        assert_eq!(preview["changes"][0]["symbol"], donor.id());
        assert_eq!(preview["changes"][0]["to_part"], host.component_id());
        assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));

        let apply = payload(tool(&mut h, (port, &token), "execute", request(false)));
        assert_eq!(apply["revision"], revision + 1);
        assert_eq!(apply["changes"], preview["changes"]);
        let after = h.state().session.snapshot().unwrap();
        assert_eq!(after.symbols()[1].id(), donor.id());
        assert_eq!(after.symbols()[1].component_id(), host.component_id());
        assert_eq!(after.wires(), before.wires());
        let net = after.electrical_connectivity();
        assert_eq!(net.net_name(net.net_index_for(expected_pin).unwrap()), expected_name);
        let stale = tool(&mut h, (port, &token), "execute", request(false));
        assert_eq!(stale["structuredContent"]["error"]["code"], "stale_revision");
        assert!(Arc::ptr_eq(&after, &h.state().session.snapshot().unwrap()));
        h.state_mut().session.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    }

    /// Run a window command over the live connection and return the editor inspection it answers.
    fn window(harness: &mut Harness<'_, PcbApp>, connection: (u16, &str), command: &str, params: Value) -> Value {
        payload(tool(harness, connection, "execute", json!({"command": command, "params": params})))
    }

    /// The document state a window command must leave alone: project, revision, unsaved state
    /// and undo/redo availability.
    fn document(harness: &Harness<'_, PcbApp>) -> (Value, bool) {
        (harness.state().session().inspect(), harness.state().files.dirty(&harness.state().session))
    }

    /// Deleting a wire through MCP removes it from the open canvas, names the edit in the
    /// status bar, and shares one history with the GUI and with MCP's own undo.
    #[test]
    fn local_mcp_deletes_wires_and_shares_undo() {
        let mut harness = harness();
        wiring_project(&mut harness);
        click(&mut harness, "Draw wire (W)");
        click_pin(&mut harness, 0, 1);
        click_pin(&mut harness, 1, 0);
        let wired = painted_wire(&harness);
        let (port, token) = connect(&mut harness);
        let connection = (port, token.as_str());

        let before = payload(tool(&mut harness, connection, "inspect_project", json!({})));
        let wire = before["project"]["schematic"]["wires"][0]["id"].clone();
        let request = json!({"command": pcbcraft_engine::DELETE_WIRE, "params": {"wire": wire, "expected_revision": before["revision"]}});
        let deleted = payload(tool(&mut harness, connection, "execute", request));
        assert_eq!(deleted["project"]["schematic"]["wires"], json!([]));
        harness.run();
        assert!(harness.state().session().project().unwrap().wires().is_empty());
        harness.get_by_label("Delete Wire through MCP");

        click(&mut harness, "Undo");
        assert_eq!(payload(tool(&mut harness, connection, "inspect_project", json!({})))["project"], before["project"]);
        assert_eq!(painted_wire(&harness), wired);
        let redone = payload(tool(&mut harness, connection, "execute", json!({"command": "edit.redo"})));
        assert_eq!(redone["project"], deleted["project"]);
        let undone = payload(tool(&mut harness, connection, "execute", json!({"command": "edit.undo"})));
        assert_eq!(undone["project"], before["project"]);
        assert_eq!(painted_wire(&harness), wired);
    }

    /// Splitting, panels, Fit, selection, grid and settings run through the same handlers from
    /// the ribbon and from MCP, and none of them touches the project, its revision, unsaved
    /// state or history.
    #[test]
    fn window_commands_match_the_gui_and_leave_the_project_alone() {
        let mut harness = harness();
        // Keep the reference camera geometry for the exact document-coordinate checks.
        harness.state_mut().preferences.panel_placement = crate::preferences::PanelPlacement::WindowEdges;
        wiring_project(&mut harness);
        let (port, token) = connect(&mut harness);
        let connection = (port, token.as_str());
        let untouched = document(&harness);

        // The ribbon's Split and MCP's view.split reach the same layout.
        click(&mut harness, "View");
        click(&mut harness, "Split editor views");
        let by_gui = payload(tool(&mut harness, connection, "inspect_editor", json!({})));
        click(&mut harness, "Split editor views");
        let single = payload(tool(&mut harness, connection, "inspect_editor", json!({})));
        assert_eq!(single["windows"][0]["split"], false);
        let focused = single["windows"][0]["focused_view"].clone();
        let by_mcp = window(&mut harness, connection, "view.split", json!({"view": focused, "split": true}));
        harness.run();
        assert_eq!(by_mcp["windows"], by_gui["windows"]);
        assert_eq!(by_mcp["views"].as_array().unwrap().len(), 2);
        harness.get_by_label("Schematic canvas 2");

        // Fit accounts for the visible cards the same way from either entry point.
        let second = by_mcp["windows"][0]["views"][1].clone();
        window(&mut harness, connection, "view.focus", json!({"view": second}));
        harness.run();
        assert_eq!(harness.state().views.active.id().0, second.as_u64().unwrap());
        window(&mut harness, connection, "view.zoom", json!({"view": second, "zoom_percent": 300}));
        click(&mut harness, "Fit schematic");
        let fit_by_gui = payload(tool(&mut harness, connection, "inspect_editor", json!({})))["views"][1].clone();
        window(&mut harness, connection, "view.zoom", json!({"view": second, "zoom_percent": 300}));
        window(&mut harness, connection, "view.fit", json!({"view": second}));
        harness.run();
        let fit_by_mcp = payload(tool(&mut harness, connection, "inspect_editor", json!({})))["views"][1].clone();
        assert_eq!((&fit_by_mcp["zoom_percent"], &fit_by_mcp["center"]), (&fit_by_gui["zoom_percent"], &fit_by_gui["center"]));
        assert_ne!(fit_by_mcp["zoom_percent"], 300.0);

        // Panels: the ribbon toggle and window.set_panel agree.
        click(&mut harness, "Toggle Browser");
        assert!(harness.query_by_label("Collapse Browser").is_none());
        let hidden = payload(tool(&mut harness, connection, "inspect_editor", json!({})));
        assert_eq!(hidden["windows"][0]["panels"]["browser"], false);
        let shown = window(&mut harness, connection, "window.set_panel", json!({"window": 0, "panel": "browser", "open": true}));
        harness.run();
        assert_eq!(shown["windows"][0]["panels"]["browser"], true);
        harness.get_by_label("Collapse Browser");

        // Card collapse: the header button and window.set_panel's `collapsed` agree.
        click(&mut harness, "Collapse Browser");
        let folded = payload(tool(&mut harness, connection, "inspect_editor", json!({})));
        assert_eq!(folded["windows"][0]["panels_collapsed"]["browser"], true);
        let unfolded = window(&mut harness, connection, "window.set_panel", json!({"window": 0, "panel": "browser", "collapsed": false}));
        harness.run();
        assert_eq!(unfolded["windows"][0]["panels_collapsed"]["browser"], false);
        harness.get_by_label("Collapse Browser");

        // Catalog mode uses the same handler as Dock/Expand, including while its modal is open.
        let compact = window(&mut harness, connection, "window.set_catalog_mode", json!({"window":0,"mode":"compact","repeat":true}));
        harness.run();
        assert_eq!(compact["windows"][0]["catalog_mode"], "compact");
        assert_eq!(compact["windows"][0]["repeat_placement"], true);
        assert!(harness.state().parts.repeats());
        harness.get_by_label("Expand Parts Catalog");
        let expanded = window(&mut harness, connection, "window.set_catalog_mode", json!({"window":0,"mode":"expanded"}));
        harness.run();
        assert_eq!(expanded["windows"][0]["catalog_mode"], "expanded");
        harness.get_by_label("Dock Parts Catalog");
        let compact = window(&mut harness, connection, "window.set_catalog_mode", json!({"window":0,"mode":"compact","repeat":false}));
        harness.run();
        assert_eq!(compact["windows"][0]["catalog_mode"], "compact");
        click(&mut harness, "Close Parts Catalog");

        // Selection, centering and grid are view state.
        let symbol = untouched.0["project"]["schematic"]["symbols"][0]["id"].clone();
        let selected = window(&mut harness, connection, "view.select", json!({"view": second, "items": {"symbols": [symbol], "wires": []}}));
        assert_eq!(selected["views"][1]["selection"]["symbols"], json!([symbol]));
        assert_eq!(harness.state().views.active.schematic.selection.single_symbol(), symbol.as_str());
        let centered = window(&mut harness, connection, "view.center", json!({"view": second, "at": {"x_nm": 2_540_000, "y_nm": -1_270_000}}));
        assert_eq!(centered["views"][1]["center"], json!({"x_nm": 2_540_000, "y_nm": -1_270_000}));
        let gridded = window(&mut harness, connection, "view.set_grid", json!({"view": second, "spacing_nm": 254_000}));
        assert_eq!(gridded["views"][1]["grid_spacing_nm"], 254_000);
        assert_eq!(gridded["views"][0]["grid_spacing_nm"], grid::SCHEMATIC_SPACING_DEFAULT_NM);
        // Spacing outside the grid range, of the wrong type or missing is refused, and neither
        // view's grid changes (#73).
        for params in [
            json!({"view": second, "spacing_nm": 0}),
            json!({"view": second, "spacing_nm": *grid::SPACING_RANGE_NM.end() + 1}),
            json!({"view": second, "spacing_nm": "10 mil"}),
            json!({"view": second}),
        ] {
            let refused = tool(&mut harness, connection, "execute", json!({"command": "view.set_grid", "params": params.clone()}));
            assert_eq!(refused["isError"], true, "{params}");
        }
        let kept = payload(tool(&mut harness, connection, "inspect_editor", json!({})));
        assert_eq!(kept["views"][1]["grid_spacing_nm"], 254_000);
        assert_eq!(kept["views"][0]["grid_spacing_nm"], grid::SCHEMATIC_SPACING_DEFAULT_NM);

        // Settings change the palette and persist like Preferences.
        assert_eq!(harness.ctx.global_style().visuals.panel_fill, Tokens::dark().panel);
        let themed = window(&mut harness, connection, "app.set_preferences", json!({"theme": "light", "units": "mm"}));
        assert_eq!(themed["preferences"]["theme"], "light");
        harness.run();
        assert_eq!(harness.ctx.global_style().visuals.panel_fill, Tokens::light().panel);
        assert_eq!(harness.state().preferences().units, pcbcraft_chrome::units::Unit::Mm);

        // Closing the extra pane leaves the sole main view, which can't close.
        let closed = window(&mut harness, connection, "view.close", json!({"view": second}));
        assert_eq!(closed["windows"][0]["split"], false);
        let last = closed["windows"][0]["views"][0].clone();
        let refused = tool(&mut harness, connection, "execute", json!({"command": "view.close", "params": {"view": last}}));
        assert_eq!(refused["isError"], true);

        assert_eq!(document(&harness), untouched);
    }

    /// Explicit visibility restores legacy hidden grids and takes precedence over accompanying
    /// Off/zero values; style and opacity alone still preserve intentional hiding.
    #[test]
    fn live_grid_visibility_resolves_style_and_opacity_before_showing() {
        use pcbcraft_chrome::grid;
        let mut h = harness();
        wiring_project(&mut h);
        let (port, token) = connect(&mut h);
        let connection = (port, token.as_str());
        let original = document(&h);
        for params in [json!({"board_grid_style":"off","grid_opacity_percent":0}), json!({"board_grid_style":"lines","grid_opacity_percent":0})] {
            window(&mut h, connection, "app.set_preferences", params.clone());
            assert!(!h.state().preferences.grid_visible(true));
            window(&mut h, connection, "app.set_preferences", json!({"board_grid_visible":true}));
            assert!(h.state().preferences.grid_visible(true));
            assert!(!h.state().preferences.grid_visible(false));
            let style = if params["board_grid_style"] == "lines" { grid::Style::Lines } else { grid::Style::Dots };
            assert_eq!(h.state().preferences.board_grid_style, style);
        }
        window(
            &mut h,
            connection,
            "app.set_preferences",
            json!({"board_grid_style":"off","grid_opacity_percent":0,"board_grid_visible":true,"schematic_grid_visible":true}),
        );
        assert!(h.state().preferences.grid_visible(true) && h.state().preferences.grid_visible(false));
        window(&mut h, connection, "app.set_preferences", json!({"board_grid_style":"lines","grid_opacity_percent":35,"board_grid_visible":false}));
        assert!(!h.state().preferences.grid_visible(true));
        assert_eq!(h.state().preferences.board_grid_style, grid::Style::Lines);
        assert_eq!(h.state().preferences.grid_opacity_percent, 35);
        assert_eq!(document(&h), original);
    }

    /// Live clients address each task tab, retain the Manage alias, and reject tabs from
    /// the other workspace before changing any host state or authored content.
    #[test]
    fn ported_ribbon_tabs_are_addressable_without_changing_the_project() {
        let mut h = harness();
        wiring_project(&mut h);
        let (port, token) = connect(&mut h);
        let connection = (port, token.as_str());
        let original = document(&h);
        for tab in ["analyze", "libraries", "sheets", "view", "capture", "manage"] {
            let result = window(&mut h, connection, "window.set_ribbon_tab", json!({"window":0,"tab":tab}));
            h.run();
            assert_eq!(result["windows"][0]["ribbon_tab"], if tab == "manage" { "sheets" } else { tab });
        }
        for tab in ["layout", "route", "draw", "manufacture"] {
            let before = payload(tool(&mut h, connection, "inspect_editor", json!({})));
            let error = tool(&mut h, connection, "execute", json!({"command":"window.set_ribbon_tab","params":{"window":0,"tab":tab}}));
            assert_eq!(error["isError"], true);
            assert_eq!(payload(tool(&mut h, connection, "inspect_editor", json!({}))), before);
        }
        click(&mut h, "Choose workspace");
        click(&mut h, "PCB Layout");
        for tab in ["layout", "route", "draw", "analyze", "manufacture", "libraries", "view"] {
            let result = window(&mut h, connection, "window.set_ribbon_tab", json!({"window":0,"tab":tab}));
            h.run();
            assert_eq!(result["windows"][0]["ribbon_tab"], if tab == "route" { "layout" } else { tab });
        }
        for tab in ["capture", "sheets", "manage"] {
            let before = payload(tool(&mut h, connection, "inspect_editor", json!({})));
            let error = tool(&mut h, connection, "execute", json!({"command":"window.set_ribbon_tab","params":{"window":0,"tab":tab}}));
            assert_eq!(error["isError"], true);
            assert!(error["content"][0]["text"].as_str().unwrap().contains("schematic workspace"));
            assert_eq!(payload(tool(&mut h, connection, "inspect_editor", json!({}))), before);
        }
        assert_eq!(document(&h), original);
    }

    /// Stale IDs, bad parameters and an open dialog fail visibly and change nothing.
    #[test]
    fn refused_window_commands_change_nothing() {
        let mut harness = harness();
        wiring_project(&mut harness);
        let (port, token) = connect(&mut harness);
        let connection = (port, token.as_str());
        let before = payload(tool(&mut harness, connection, "inspect_editor", json!({})));
        let untouched = document(&harness);
        for (command, params, reason) in [
            ("view.fit", json!({"view": 99}), "no open view 99"),
            ("window.set_panel", json!({"window": 7, "panel": "nets", "open": true}), "no open window 7"),
            ("window.close", json!({"window": 0}), "last editor window"),
            ("view.select", json!({"view": 0, "items": {"symbols": ["symbol-99"], "wires": []}}), "aren't on this view's sheet"),
            ("app.set_preferences", json!({"scale_percent": 101}), "multiple of 5"),
            ("view.teleport", json!({}), "unknown command"),
            ("file.save", json!({}), "hasn't been saved"),
        ] {
            let refused = tool(&mut harness, connection, "execute", json!({"command": command, "params": params}));
            assert_eq!(refused["isError"], true, "{command}");
            assert!(refused["content"][0]["text"].as_str().unwrap().contains(reason), "{command}: {refused}");
        }
        harness.state_mut().open_preferences();
        harness.run();
        let blocked = tool(&mut harness, connection, "execute", json!({"command": "view.fit", "params": {"view": 0}}));
        let text = blocked["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("The Preferences dialog is open") && text.contains("`preferences:cancel`"), "{blocked}");
        let blocked = tool(&mut harness, connection, "execute", json!({"command": pcbcraft_engine::DELETE_ITEMS, "params": {}}));
        assert!(blocked["content"][0]["text"].as_str().unwrap().contains("The Preferences dialog is open"), "{blocked}");
        harness.state_mut().dialog = Dialog::None;
        harness.run();
        let mut after = payload(tool(&mut harness, connection, "inspect_editor", json!({})));
        after["dialog_open"] = before["dialog_open"].clone();
        assert_eq!(after, before);
        assert_eq!(document(&harness), untouched);
    }
}

/// A placement preview rotates without editing history, and hovering another part takes priority
/// over a previous selection when R is pressed on the canvas.
#[test]
fn placement_and_hover_rotation_use_one_shared_edit_each() {
    let mut harness = harness();
    new_project(&mut harness);
    click(&mut harness, "Add symbol (A)");
    select_symbol(&mut harness, "Resistor");
    let before = harness.state().session().inspect();
    for _ in 0..2 {
        harness.key_press(Key::R);
        harness.run();
    }
    assert_eq!(harness.state().session().inspect(), before);
    click_canvas(&mut harness);
    assert_eq!(first_symbol(&harness, "rotation"), 180);
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    harness.run();
    assert!(harness.state().session().project().unwrap().symbols().is_empty());
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Y);
    harness.run();
    let revision = harness.state().session().revision();
    harness.state_mut().session.apply(PLACE_SYMBOL, &json!({"definition":"led","x_nm":25_400_000,"y_nm":0,"expected_revision":revision})).unwrap();
    harness.run();
    click_canvas(&mut harness);
    let point = canvas_center(&harness) + egui::vec2(203.2, 0.0);
    harness.hover_at(point);
    harness.run();
    harness.key_press(Key::R);
    harness.run();
    let project = harness.state().session().project().unwrap();
    assert_eq!(project.symbols()[0].turns(), 2);
    assert_eq!(project.symbols()[1].turns(), 1);
}

/// Empty-space routes freeze corners locally, support backtracking/elbow flips, and commit once.
/// Explicit whole-wire selection and Delete remove the edge; one undo restores its geometry
/// and endpoint identities, while a plain click remains a segment selection.
#[test]
fn free_wire_gesture_finishes_saves_and_deletes_with_shared_history() {
    let mut harness = harness();
    new_project(&mut harness);
    harness.key_press(Key::W);
    harness.run();
    click_canvas_offset(&mut harness, egui::vec2(-101.6, -101.6));
    click_canvas_offset(&mut harness, egui::vec2(0.0, -50.8));
    assert_eq!(harness.state().session().revision(), 1);
    harness.key_press(Key::Backspace);
    harness.run();
    harness.key_press(Key::Space);
    harness.run();
    let finish = canvas_center(&harness) + egui::vec2(101.6, 101.6);
    harness.hover_at(finish);
    harness.run();
    harness.key_press(Key::Enter);
    harness.run();
    assert!(matches!(harness.state().views.active.schematic.tool, Some(Tool::Wire { start: None, .. })));
    harness.key_press(Key::Escape);
    harness.run();
    let before = harness.state().session().snapshot().unwrap();
    assert_eq!(before.wires().len(), 1);
    let path = before.wire_path(&before.wires()[0]);
    assert_eq!(path.len(), 3);
    assert_eq!(path[0].x_nm, path[1].x_nm, "Space selects the vertical first elbow");
    let bytes = pcbcraft_engine::persistence::encode_documents(before.clone()).unwrap();
    let reopened = pcbcraft_engine::persistence::decode_documents(&bytes).unwrap();
    assert_eq!(reopened.inspect_schematic(), before.inspect_schematic());
    click_canvas_offset(&mut harness, egui::vec2(-101.6, 0.0));
    assert!(harness.state().views.active.schematic.selection.single_wire().is_some());
    let pos = canvas_center(&harness) + egui::vec2(-101.6, 0.0);
    for pressed in [true, false] {
        harness.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        harness.run();
    }
    click(&mut harness, "Select Wire");
    assert!(harness.state().views.active.schematic.selected_leg.is_none());
    harness.key_press(Key::Delete);
    harness.run();
    assert!(harness.state().session().project().unwrap().wires().is_empty());
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    harness.run();
    assert_eq!(harness.state().session().project().unwrap().inspect_schematic(), before.inspect_schematic());
    harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    harness.run();
    assert!(harness.state().session().project().unwrap().wires().is_empty());
}

/// A concurrent command cancels an unfinished route, while Escape leaves no authored objects.
#[test]
fn stale_or_cancelled_free_wire_drafts_never_commit() {
    let mut harness = harness();
    new_project(&mut harness);
    for stale in [false, true] {
        harness.key_press(Key::W);
        harness.run();
        click_canvas_offset(&mut harness, egui::vec2(-101.6, 0.0));
        click_canvas_offset(&mut harness, egui::vec2(0.0, 50.8));
        if stale {
            harness.state_mut().session.apply("project.rename", &json!({"name":"Changed"})).unwrap();
        } else {
            harness.key_press(Key::Escape);
        }
        harness.run();
        let before = harness.state().session().inspect();
        harness.key_press(Key::Enter);
        harness.run();
        if stale {
            assert!(harness.state().views.active.schematic.tool.is_none());
        } else {
            assert!(matches!(harness.state().views.active.schematic.tool, Some(Tool::Wire { start: None, .. })));
            harness.key_press(Key::Escape);
            harness.run();
            assert!(harness.state().views.active.schematic.tool.is_none());
        }
        assert_eq!(harness.state().session().inspect(), before);
        assert_eq!(harness.state().session().project().unwrap().junctions().count(), 0);
    }
}

/// Each ribbon group's caption opens a menu of the same actions, as in PCBcraft Next: the
/// Panels menu toggles the Browser and the Connect menu starts the Wire tool, without
/// editing the project.
#[test]
fn ribbon_group_menus_run_their_actions() {
    let mut harness = harness();
    new_project(&mut harness);
    harness.get_by_label("Collapse Browser");

    click(&mut harness, "View");
    let before = harness.state().session.snapshot().unwrap();
    for open in [false, true] {
        click(&mut harness, "Panels menu");
        harness.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Browser").click();
        harness.run_steps(1);
        assert_eq!(harness.state().browser.open, open);
        assert!(harness.output().platform_output.events.iter().any(|event| {
            matches!(event, egui::output::OutputEvent::Clicked(info)
                if info.label.as_deref() == Some("Browser") && info.role == egui::Role::CheckBox && info.selected == Some(open))
        }));
        harness.run();
        assert_eq!(harness.query_by_label("Collapse Browser").is_some(), open);
        assert!(Arc::ptr_eq(&before, &harness.state().session.snapshot().unwrap()));
    }

    click(&mut harness, "Capture");
    choose(&mut harness, "Connect menu", "Wire");
    assert!(matches!(harness.state().views.active.schematic.tool, Some(Tool::Wire { .. })));
    assert_eq!(harness.state().session().revision(), 1);
}

/// Independently created projects have distinct UUIDs; compare the shared command results
/// while checking sheet/layer/occurrence records apart from generated identities and paths.
/// These comparisons cover empty boards, so no authored drawing references are normalized.
fn assert_equivalent_sessions(actual: &Session, expected: &Session) {
    let mut a = actual.inspect();
    let mut b = expected.inspect();
    for state in [&mut a, &mut b] {
        assert_eq!(state["project"]["id"].as_str().unwrap().len(), 36);
        state["project"]["id"] = Value::Null;
        for circuit_use in state["project"]["sheet_instances"]["circuit_uses"].as_array_mut().unwrap() {
            circuit_use["id"] = Value::Null;
        }
        for occurrence in state["project"]["sheet_instances"]["sheet_occurrences"].as_array_mut().unwrap() {
            for field in ["id", "definition", "circuit_use"] {
                occurrence[field] = Value::Null;
            }
        }
        for board in state["project"]["boards"].as_array_mut().unwrap() {
            board["id"] = Value::Null;
            assert!(board["drawings"].as_array().unwrap().is_empty());
            for layer in board["layers"].as_array_mut().unwrap() {
                layer["id"] = Value::Null;
            }
        }
        for sheet in state["project"]["sheets"].as_array_mut().unwrap() {
            sheet["id"] = Value::Null;
            sheet["file"] = Value::Null;
        }
    }
    assert_eq!(a, b);
}

/// Save As choices stay visible on narrow windows without opening an OS picker.
#[test]
fn project_save_choices_fit_a_narrow_window() {
    let mut harness = harness();
    harness.set_size(egui::vec2(320.0, 520.0));
    harness.run();
    harness.state_mut().dialog = Dialog::SaveEncoding;
    harness.run();
    for label in ["Project folder…", "Packed project (.pc)…", "Cancel"] {
        let rect = harness.get_by_label(label).rect();
        assert!(rect.left() >= 0.0 && rect.right() <= 320.0);
    }
    click(&mut harness, "Cancel");
    assert!(!harness.state().files.busy());
}

/// Displacing an open Preferences window with SaveChanges on a dirty project restores unapplied
/// shortcut edits instead of confirming or persisting them.
#[test]
fn interrupted_preferences_does_not_confirm_or_persist_unapplied_shortcuts() {
    let mut h = harness();
    new_project(&mut h);
    let rev = h.state().session.revision();
    let placed = h.state_mut().session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":rev}));
    assert!(placed.is_ok());
    assert!(h.state().files.dirty(&h.state().session));

    // Open Preferences, record an unapplied shortcut edit, and capture the pre-displacement keymap.
    h.state_mut().open_preferences();
    assert_eq!(h.state_mut().keymap.bind(keymap::SCHEMATIC_DRAW_WIRE, "J", false), Ok(()));
    let before = h.state().persisted_keymap().into_owned();
    assert!(before.custom.is_empty());

    // Closing the final native window displaces Preferences with SaveChanges.
    let ctx = h.ctx.clone();
    h.state_mut().begin_project_close(&ctx);
    assert!(matches!(h.state().dialog, Dialog::SaveChanges(unsaved::Then::Close)));
    assert_eq!(h.state().keymap.effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("W"));
    assert_eq!(*h.state().persisted_keymap(), before);

    // Cancelling the close prompt leaves the original binding intact and persists nothing.
    h.run();
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().keymap.effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("W"));
    assert!(h.state().keymap.custom.is_empty());

    // An already-applied shortcut survives displacement while a later unapplied edit is discarded.
    assert_eq!(h.state_mut().keymap.bind(keymap::SCHEMATIC_DRAW_WIRE, "F6", false), Ok(()));
    h.state_mut().open_preferences();
    assert_eq!(h.state_mut().keymap.bind(keymap::SCHEMATIC_DRAW_WIRE, "J", false), Ok(()));
    h.state_mut().begin_project_close(&ctx);
    assert!(matches!(h.state().dialog, Dialog::SaveChanges(unsaved::Then::Close)));
    assert_eq!(h.state().keymap.effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("F6"));
    assert_eq!(h.state().persisted_keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("F6"));
    h.run();
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().keymap.effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("F6"));
    assert_eq!(h.state().persisted_keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("F6"));
}

/// Opening AI settings from the Assistant while Preferences is open keeps the existing
/// Preferences window and its pre-edit shortcut snapshot so Cancel still reverts unapplied edits.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn opening_ai_settings_while_preferences_open_preserves_shortcut_snapshot() {
    let mut h = harness();
    h.state_mut().open_preferences();
    let session = match &h.state().dialog {
        Dialog::Preferences(window) => window.session(),
        other => {
            assert!(matches!(other, Dialog::Preferences(_)));
            0
        }
    };
    assert_eq!(h.state_mut().keymap.bind(keymap::SCHEMATIC_DRAW_WIRE, "J", false), Ok(()));

    // Clicking "AI settings…" switches the open window to the AI page without re-snapshotting.
    h.state_mut().open_assistant_settings(assistant::SettingsRequest::Settings);
    match &h.state().dialog {
        Dialog::Preferences(window) => {
            assert_eq!(window.session(), session);
            assert!(window.kept_keymap().is_empty());
        }
        other => assert!(matches!(other, Dialog::Preferences(_)), "expected Preferences, got {other:?}"),
    }
    h.run();
    h.get_by_label("Show AI features");

    // Cancel restores the original shortcut from before Preferences opened.
    click(&mut h, "Cancel");
    assert_eq!(h.state().keymap.effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("W"));
    assert!(h.state().keymap.custom.is_empty());

    // OK keeps the edit after switching to the AI page.
    h.state_mut().open_preferences();
    assert_eq!(h.state_mut().keymap.bind(keymap::SCHEMATIC_DRAW_WIRE, "J", false), Ok(()));
    h.state_mut().open_assistant_settings(assistant::SettingsRequest::Settings);
    h.run();
    h.get_by_label("Show AI features");
    click(&mut h, "OK");
    assert_eq!(h.state().keymap.effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("J"));

    // Opening Add agent from the Assistant while Preferences is open keeps Preferences behind it.
    h.state_mut().open_preferences();
    assert_eq!(h.state_mut().keymap.bind(keymap::SCHEMATIC_DRAW_WIRE, "F6", false), Ok(()));
    h.state_mut().open_assistant_settings(assistant::SettingsRequest::Add(Box::default()));
    assert!(matches!(h.state().dialog, Dialog::Agent { return_to: Some(_), .. }));
    assert_eq!(h.state().persisted_keymap().effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("J"));
    h.run();
    h.get_by_label("Add agent");
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::Preferences(_)));
    click(&mut h, "Cancel");
    assert_eq!(h.state().keymap.effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("J"));
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct MemoryStorage(std::collections::HashMap<String, String>);

#[cfg(not(target_arch = "wasm32"))]
impl eframe::Storage for MemoryStorage {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.to_owned(), value);
    }

    fn remove_string(&mut self, key: &str) {
        self.0.remove(key);
    }

    fn flush(&mut self) {}
}

/// Finishing a project open (`Update::Opened` or `Update::OpenedExample`) while Preferences
/// (or an Add Agent dialog waiting to return to it) is open restores the last-applied shortcut
/// snapshot for `keymap.custom` and `pcbcraft.shortcuts` and stops active shortcut capture.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn finishing_project_open_dismisses_unapplied_preferences_and_stops_capture() -> Result<(), String> {
    fn click_target(h: &mut Harness<'_, PcbApp>, name: &str) -> Result<(), String> {
        let target = pcbcraft_chrome::automation::targets(&h.ctx)
            .into_iter()
            .find(|target| target.name == name)
            .ok_or_else(|| format!("automation target `{name}` not found"))?;
        assert!(target.enabled, "automation target `{name}` should be enabled");
        let pos = target.rect.center();
        h.hover_at(pos);
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            h.step();
        }
        h.run_steps(2);
        Ok(())
    }

    fn record_unapplied_and_rearm_capture(h: &mut Harness<'_, PcbApp>, key: Key, expected: &str) -> Result<(), String> {
        h.state_mut().help_action(Help::Shortcuts);
        h.run_steps(2);
        click_target(h, "keymap:filter")?;
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.key_press(Key::Backspace);
        h.event(egui::Event::Text("schematic.draw_wire".to_owned()));
        h.run_steps(4);

        // Record a chord through the UI without clicking Apply.
        click_target(h, "keymap:capture:schematic.draw_wire")?;
        assert!(h.state().keymap.capturing());
        h.event(egui::Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers: Modifiers::NONE });
        h.step();
        h.event(egui::Event::Key { key, physical_key: Some(key), pressed: false, repeat: false, modifiers: Modifiers::NONE });
        h.step();
        for _ in 0..12 {
            h.step();
        }
        assert_eq!(h.state().keymap.effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some(expected));

        // Re-enter capture so recording is active when the project open completes.
        click_target(h, "keymap:capture:schematic.draw_wire")?;
        assert!(h.state().keymap.capturing());
        Ok(())
    }

    let mut app = PcbApp::default();
    app.set_automation_observing(true);
    let mut h = Harness::builder()
        .with_size(egui::vec2(1400.0, 900.0))
        .with_step_dt(0.1)
        .with_max_steps(40)
        .build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();

    // Start from an already-applied binding so we verify both reverting the unapplied edit and
    // keeping the last-applied snapshot.
    assert_eq!(h.state_mut().keymap.bind(keymap::SCHEMATIC_DRAW_WIRE, "F6", false), Ok(()));
    let applied_custom = h.state().keymap.custom.clone();
    let expected_stored = keymap::Keymap::from_custom(applied_custom.clone()).to_text();

    // Update::Opened while Dialog::Preferences is open and actively capturing.
    let (_dir, project_entry) = dual_led_copy();
    let revision = h.state().session.revision();
    let deliver = h.state_mut().files.stall("open", Some("dual-led"), revision);
    record_unapplied_and_rearm_capture(&mut h, Key::J, "J")?;
    assert!(deliver(Some(&project_entry)));
    recent_projects::finish_file(&mut h);
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(!h.state().keymap.capturing());
    assert_eq!(h.state().keymap.custom, applied_custom);
    let mut opened_storage = MemoryStorage::default();
    eframe::App::save(h.state_mut(), &mut opened_storage);
    assert_eq!(opened_storage.0.get(keymap::STORAGE_KEY).map(String::as_str), Some(expected_stored.as_str()));

    // Update::Opened while Dialog::Agent holds a suspended PreferencesWindow.
    let (_dir2, project_entry2) = dual_led_copy();
    let revision = h.state().session.revision();
    let deliver_agent = h.state_mut().files.stall("open", Some("dual-led"), revision);
    record_unapplied_and_rearm_capture(&mut h, Key::K, "K")?;
    h.state_mut().open_assistant_settings(assistant::SettingsRequest::Add(Box::default()));
    assert!(matches!(h.state().dialog, Dialog::Agent { return_to: Some(_), .. }));
    assert!(!h.state().keymap.capturing());
    assert_eq!(h.state().keymap.effective(keymap::SCHEMATIC_DRAW_WIRE).as_deref(), Some("K"));
    assert!(deliver_agent(Some(&project_entry2)));
    recent_projects::finish_file(&mut h);
    assert!(matches!(h.state().dialog, Dialog::None));
    assert!(!h.state().keymap.capturing());
    assert_eq!(h.state().keymap.custom, applied_custom);
    let mut agent_storage = MemoryStorage::default();
    eframe::App::save(h.state_mut(), &mut agent_storage);
    assert_eq!(agent_storage.0.get(keymap::STORAGE_KEY).map(String::as_str), Some(expected_stored.as_str()));

    // Update::OpenedExample while Dialog::Preferences is open and actively capturing.
    record_unapplied_and_rearm_capture(&mut h, Key::O, "O")?;
    let ctx = h.ctx.clone();
    let revision = h.state().session.revision();
    let example = crate::example_projects::find("dual-led").ok_or_else(|| "missing dual-led example".to_owned())?;
    h.state_mut().files.open_example(example, revision, &ctx)?;
    recent_projects::finish_file(&mut h);
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().file_notice.as_deref(), Some(crate::example_projects::notice()));
    assert!(!h.state().keymap.capturing());
    assert_eq!(h.state().keymap.custom, applied_custom);
    let mut example_storage = MemoryStorage::default();
    eframe::App::save(h.state_mut(), &mut example_storage);
    assert_eq!(example_storage.0.get(keymap::STORAGE_KEY).map(String::as_str), Some(expected_stored.as_str()));
    Ok(())
}

// Compile the native integration predicate here so app tests exercise the shipped patch.
#[path = "../../../vendor/egui-winit/src/canvas_shortcut.rs"]
mod native_canvas_shortcut;
#[cfg(not(target_arch = "wasm32"))]
mod schematic_net_folds;
mod schematic_pdf_export;
#[cfg(not(target_arch = "wasm32"))]
mod step_export_menu;
