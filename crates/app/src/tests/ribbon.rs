//! Acceptance for the ported toolbar's command routing and compact presentation.
use super::*;

/// Short and long labels retain matching targets, including disabled panel commands, with the
/// standard button height in either workspace. On compact windows commands that don't fit fold
/// into their group's drop-down and stay reachable.
#[test]
fn view_ribbon_buttons_have_consistent_sizes() {
    for workspace in [Workspace::Schematic, Workspace::Board] {
        for width in [1500.0, 420.0] {
            let mut app = PcbApp::default();
            app.start_new_project_in(workspace);
            let mut h = Harness::builder().with_size(egui::vec2(width, 850.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
            // Folded commands are collected only while UI automation observes the window.
            h.state_mut().automation.observing = true;
            h.run();
            click(&mut h, "View");
            let panels = [
                ("Toggle Browser", "Browser"),
                ("Open Parts Catalog", "Parts Catalog"),
                ("Toggle Net Inspector", "Nets"),
                ("Toggle Comments", "Comments"),
                ("Toggle Properties", "Properties"),
                ("Toggle Selection filters", "Selection filters"),
            ];
            if width < 1000.0 {
                // Too narrow for every group: buttons that don't fit fold into their group's drop-down.
                for (name, label) in panels {
                    assert!(shown_or_folded(&h, name, label), "{workspace:?} {width}: {name} is reachable");
                }
                continue;
            }
            let expected = h.get_by_label("Show grid").rect().size();
            // The toolkit ribbon sizes a button to its label: every button has the standard
            // height and at least the standard width, so a longer label gets a wider button.
            let same = |a: egui::Vec2, b: egui::Vec2| (a.y - b.y).abs() <= 0.5 && a.x >= b.x - 0.5;
            for (name, _) in panels {
                let size = h.get_by_label(name).rect().size();
                assert!(same(size, expected), "{workspace:?} {width}: {name} {size:?} != {expected:?}");
            }
            let last = if workspace == Workspace::Board { "View the board from below" } else { "Zoom to selection" };
            let first_button = h.get_by_label("Zoom to selection").rect();
            let last_button = h.get_by_label(last).rect();
            assert!(same(first_button.size(), expected) && same(last_button.size(), expected));
            let center = (first_button.center().x + last_button.center().x) / 2.0;
            assert!((center - h.get_by_label("Navigate menu").rect().center().x).abs() <= 1.0);

            let fit = if workspace == Workspace::Schematic { "Fit schematic" } else { "Fit board" };
            assert!(h.ctx.content_rect().contains_rect(h.get_by_label(fit).rect()));
            let zoom = h.state().views.active.camera.zoom() * 4.0;
            h.state_mut().views.active.camera.set_zoom(zoom);
            let zoomed = h.state().views.active.camera.zoom();
            choose(&mut h, "Navigate menu", "Fit");
            assert_ne!(h.state().views.active.camera.zoom(), zoomed);
        }
    }
}

/// Schematic and PCB grid controls work in both ribbon layouts without changing project history,
/// snap spacing, opacity or the PCB's chosen line style. Menu actions share the same visibility.
#[test]
fn ribbon_grid_visibility_is_independent_between_workspaces() {
    for width in [1400.0, 420.0] {
        let mut app = PcbApp::default();
        app.start_new_project_in(Workspace::Board);
        app.preferences.grid_opacity_percent = 35;
        app.preferences.board_grid_style = grid::Style::Lines;
        let mut h = Harness::builder().with_size(egui::vec2(width, 850.0)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        let spacing = h.state().views.active.camera.snap_nm();
        choose(&mut h, "Choose workspace", "Schematic");
        click(&mut h, "View");
        let before = h.state().session.snapshot().unwrap();
        click(&mut h, "Show grid");
        assert!(!h.state().preferences.grid_visible(false));
        assert!(h.state().preferences.grid_visible(true));
        let canvas = h.get_by_label("Schematic canvas").rect();
        assert!(super::split_editors::painted_grid_dots(&h, canvas).is_empty());
        click(&mut h, "Show grid");
        assert!(h.state().preferences.grid_visible(false));
        assert!(!super::split_editors::painted_grid_dots(&h, canvas).is_empty());
        choose(&mut h, "Display menu", "Grid");
        h.key_press(Key::Escape);
        h.run();
        assert!(!h.state().preferences.grid_visible(false));
        choose(&mut h, "Choose workspace", "PCB Layout");
        click(&mut h, "View");
        click(&mut h, "Show grid");
        assert!(!h.state().preferences.grid_visible(true));
        assert!(!h.state().preferences.grid_visible(false));
        click(&mut h, "Show grid");
        assert!(h.state().preferences.grid_visible(true));
        assert!(!h.state().preferences.grid_visible(false));
        assert_eq!(h.state().preferences.grid_opacity_percent, 35);
        assert_eq!(h.state().preferences.board_grid_style, grid::Style::Lines);
        assert_eq!(h.state().views.active.camera.snap_nm(), spacing);
        assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
        let restored = preferences::Preferences::parse(&h.state().preferences.to_text());
        assert!(!restored.grid_visible(false) && restored.grid_visible(true));
    }
}

/// Both promoted buttons and caption menus reach the same sheet/label tools without
/// editing the document until the existing placement form is committed.
#[test]
fn ribbon_reaches_sheet_and_hierarchical_label_workflows_at_both_widths() {
    for width in [1400., 400.] {
        let mut h = harness();
        h.set_size(egui::vec2(width, 800.));
        h.run();
        new_project(&mut h);
        let original = h.state().session.inspect();
        let revision = h.state().session.revision();
        for (tab, slot) in [("Analyze", 2), ("Libraries", 3), ("Sheets", 4), ("View", 1), ("Capture", 0)] {
            click_tab(&mut h, tab);
            assert_eq!(h.state().ribbon_tab, slot);
        }
        if width < 1000. {
            click(&mut h, "Place menu");
            assert!(!h.get_by_label("Ground").accesskit_node().is_disabled());
            h.key_press(Key::Escape);
            h.run();
        } else {
            assert!(!h.get_by_label("Place ground").accesskit_node().is_disabled());
        }
        click_tab(&mut h, "Sheets");
        // The scrolled button and its caption-menu entry must target the same view.
        h.get_by_label("Place hierarchical sheet (S)").scroll_to_me();
        h.run();
        click(&mut h, "Place hierarchical sheet (S)");
        assert!(matches!(h.state().views.active.schematic.tool, Some(Tool::Hierarchy { kind: crate::hierarchy::Kind::Sheet, .. })));
        h.key_press(Key::Escape);
        h.run();
        assert!(h.state().views.active.schematic.tool.is_none());
        h.get_by_label("Sheets menu").scroll_to_me();
        h.run();
        click(&mut h, "Sheets menu");
        click(&mut h, "Hierarchical label");
        // As with H, the label's form opens before anything follows the pointer.
        assert!(matches!(h.state().dialog, Dialog::Hierarchy(_)), "{:?}", h.state().dialog);
        assert!(h.state().views.active.schematic.tool.is_none());
        h.key_press(Key::Escape);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
        assert!(h.state().views.active.schematic.tool.is_none());
        assert_eq!(h.state().session.inspect(), original);
        assert_eq!(h.state().session.revision(), revision);

        click_tab(&mut h, "Sheets");
        click(&mut h, "Sheets menu");
        click(&mut h, "New sheet");
        assert!(matches!(h.state().dialog, Dialog::Sheet(_)));
        // The suggested name opens selected, so typing replaces it.
        h.get_by_label("Name").type_text("Power");
        h.run();
        click(&mut h, "OK");
        assert_eq!(h.state().session.project().unwrap().sheets().count(), 2);
        assert!(h.state().session.project().unwrap().sheets().any(|sheet| sheet.name == "Power"));
        click(&mut h, "Undo");
        assert_eq!(h.state().session.project().unwrap().sheets().count(), 1);
        click(&mut h, "Redo");
        assert_eq!(h.state().session.project().unwrap().sheets().count(), 2);
    }
}

/// Longer tab lists must leave every tab clickable at the app's compact window widths.
#[test]
fn all_five_tabs_fit_the_compact_header() {
    let mut h = harness();
    new_project(&mut h);
    for width in [320., 400., 520., 700.] {
        h.set_size(egui::vec2(width, 800.));
        h.run();
        for tab in ["Capture", "Analyze", "Libraries", "Sheets", "View"] {
            let rect = h.get_by_role_and_label(egui::Role::Tab, tab).rect();
            assert!(rect.left() >= 0. && rect.right() <= width, "{width}: {tab} {rect:?}");
            click_tab(&mut h, tab);
        }
        click(&mut h, "Capture");
    }
}

/// Move picks up the selected symbol like M and remains cancelable without editing the session.
#[test]
fn move_button_uses_the_symbol_move_workflow() {
    let mut h = harness();
    wiring_project(&mut h);
    let symbol = h.state().session.project().unwrap().symbols()[0].id();
    h.state_mut().select(Selection::one_symbol(symbol.clone()));
    h.run();
    let before = h.state().session.inspect();
    click(&mut h, "Move selected object (M)");
    assert!(matches!(&h.state().views.active.schematic.tool, Some(Tool::Move { symbol: moved, disconnect:true, .. }) if moved.id()==symbol));
    h.key_press(Key::Escape);
    h.run();
    assert!(h.state().views.active.schematic.tool.is_none());
    assert_eq!(h.state().session.inspect(), before);
}

/// The compact Draw group can fold into a menu. Rectangle must still activate
/// without displacing the fixed layer selector.
#[test]
fn compact_draw_ribbon_reaches_rectangle_without_moving_layer_selector() {
    const RECTANGLE: &str = "Draw rectangle on active layer";
    let mut h = harness();
    h.set_size(egui::vec2(1100., 700.));
    resistor_with_board_at_origin(&mut h);
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click(&mut h, "Draw");
    h.set_size(egui::vec2(320., 850.));
    h.run();
    let selector = h.get_by_label("Active layer").rect();
    click_ribbon(&mut h, RECTANGLE, "Draw", "Rectangle");
    assert_eq!(h.get_by_label("Active layer").rect(), selector);
    assert_eq!(h.state().views.active.board.drawing.tool, Some(crate::board_drawing::Tool::Rectangle));
}

/// PCB tasks have distinct tabs; planned tools remain disabled and setup opens the
/// existing board form. Tab switches and menu inspection never edit project history.
#[test]
fn pcb_tasks_are_grouped_on_separate_tabs() {
    let mut h = harness();
    // Wide enough that no Layout group folds into a drop-down.
    h.set_size(egui::vec2(2000., 900.));
    resistor_with_board_at_origin(&mut h);
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    let before = h.state().session.inspect();
    for group in ["Place", "Route", "Clipboard", "Modify", "Board"] {
        h.get_by_label(&format!("{group} menu"));
    }
    for tool in ["Assign and place component footprints", "Update PCB from schematic", "Board setup", "Configure fabrication outputs"] {
        assert!(!h.get_by_label(tool).accesskit_node().is_disabled());
    }
    for tool in ["Run design rules check", "Measure distance", "View the board from below"] {
        assert!(h.query_by_label(tool).is_none(), "{tool} should have its own task tab");
    }
    click(&mut h, "Board setup");
    assert!(!matches!(h.state().dialog, Dialog::None));
    click(&mut h, "Cancel");
    click(&mut h, "Layout");
    h.get_by_label("Place vias");
    h.get_by_label("Route tracks on the active copper layer");
    assert!(h.query_by_role_and_label(egui::Role::Tab, "Route").is_none());
    assert!(h.query_by_label("Align menu").is_none());
    h.get_by_label("Active layer");
    for tool in ["Draw zone outlines", "Fill zone outlines with copper", "Remove poured copper and keep zone outlines"] {
        assert!(h.get_by_label(tool).accesskit_node().is_disabled());
    }
    click(&mut h, "Route menu");
    h.get_by_label("Pair");
    h.get_by_label("Tune length");
    for tool in ["Zone", "Pour copper", "Remove pours"] {
        assert!(h.query_by_label(tool).is_none(), "{tool} does not belong in Route");
    }
    h.key_press(Key::Escape);
    h.run();
    click(&mut h, "Place menu");
    assert!(h.get_by_label("Zone").accesskit_node().is_disabled());
    h.key_press(Key::Escape);
    h.run();
    click(&mut h, "Board menu");
    assert!(h.get_by_label("Pour copper").accesskit_node().is_disabled());
    assert!(h.get_by_label("Remove pours").accesskit_node().is_disabled());
    h.key_press(Key::Escape);
    h.run();
    click(&mut h, "Analyze");
    h.get_by_label("Run design rules check");
    h.get_by_label("Measure distance");
    h.get_by_label("Reveal highlighted counterpart");
    click(&mut h, "Checks menu");
    assert!(!h.get_by_label("Rules").accesskit_node().is_disabled());
    h.key_press(Key::Escape);
    h.run();
    click(&mut h, "Manufacture");
    h.get_by_label("Configure fabrication outputs");
    click(&mut h, "View");
    h.get_by_label("View the board from below");
    assert_eq!(h.state().session.inspect(), before);
}

/// Six PCB tabs remain reachable at compact widths; switching tasks keeps the authored
/// board untouched and selecting a task restores its actual control surface.
#[test]
fn all_pcb_tabs_fit_compact_headers() {
    let mut app = PcbApp::default();
    app.start_new_project_in(Workspace::Board);
    let mut h = Harness::builder().with_size(egui::vec2(1400., 850.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.state_mut().automation.observing = true;
    h.run();
    let before = h.state().session.snapshot().unwrap();
    for width in [320., 400., 520., 700., 1400.] {
        h.set_size(egui::vec2(width, 850.));
        h.run();
        for tab in ["Layout", "Draw", "Analyze", "Manufacture", "Libraries", "View"] {
            let rect = h.get_by_role_and_label(egui::Role::Tab, tab).rect();
            assert!(rect.left() >= 0. && rect.right() <= width, "{width}: {tab} {rect:?}");
            click_tab(&mut h, tab);
        }
        click(&mut h, "Layout");
        assert!(shown_or_folded(&h, "Place vias", "Via"), "{width}: Via is on the ribbon or in a drop-down");
    }
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
}

/// Wide windows leave spare room outside the command groups. Board stays beside Modify
/// instead of centering its two tools in all the space before the pinned editing fields.
#[test]
fn board_group_stays_beside_modify_when_the_window_widens() {
    let mut app = PcbApp::default();
    app.start_new_project_in(Workspace::Board);
    let mut h = Harness::builder().with_size(egui::vec2(1700., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    let mut initial = None;
    for width in [1700., 2100., 2600.] {
        h.set_size(egui::vec2(width, 900.));
        h.run();
        let tools = h.get_by_label("Update PCB from schematic").rect().union(h.get_by_label("Board setup").rect());
        let previous = h.get_by_label("Modify menu").rect();
        assert!(tools.left() - previous.right() <= 64., "{width}: Board must stay adjacent to Modify");
        if let Some(initial) = initial {
            assert_eq!(tools, initial, "{width}: wider windows must not move the Board buttons");
        } else {
            initial = Some(tools);
        }
    }
}

/// Layer and physical-size controls stay visible, in the same place and with the same
/// widget identities on each PCB tab; changing tabs cannot clear their values.
#[test]
fn pcb_editing_fields_are_persistent_outside_the_commands() {
    let mut app = PcbApp::default();
    app.start_new_project_in(Workspace::Board);
    let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.ctx.options_mut(|options| options.warn_on_id_clash = true);
    h.run();
    for width in [1400., 900., 760., 520., 400., 320.] {
        h.set_size(egui::vec2(width, 900.));
        h.run();
        let labels = ["Active layer", "Track / line width", "Via pad / drill"];
        let bounds: Vec<_> = labels.iter().map(|name| h.get_by_label(name).rect()).collect();
        let identities: Vec<_> = labels.iter().map(|name| h.get_by_label(name).accesskit_node().id()).collect();
        for tab in ["Layout", "Draw", "Analyze", "Manufacture", "Libraries", "View"] {
            click_tab(&mut h, tab);
            let clashes: Vec<_> = h
                .output()
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.job.text.contains("use of widget ID") => Some((text.galley.job.text.clone(), text.pos)),
                    _ => None,
                })
                .collect();
            assert!(clashes.is_empty(), "{width} {tab}: editing fields must not produce widget-ID clash warnings: {clashes:?}");
            let section = h
                .output()
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.job.text == "Layer & sizes" => Some(text.visual_bounding_rect()),
                    _ => None,
                })
                .unwrap();
            // The active layer's colour swatch shares its slot, so it belongs to the fields.
            let fields = labels.iter().chain(["Color…"].iter()).map(|name| h.get_by_label(name).rect()).reduce(egui::Rect::union).unwrap();
            assert!((section.center().x - fields.center().x).abs() <= 1.0, "{width} {tab}: section caption {section:?}, fields {fields:?}");
            assert!(section.bottom() <= h.get_by_label("PCB canvas").rect().top(), "{width} {tab}: section caption overlaps canvas");
            assert!(h.query_by_role_and_label(egui::Role::Button, "Layer & sizes").is_none());
            if width == 1400. && tab == "Layout" {
                let caption_y = |label: &str| {
                    h.output()
                        .shapes
                        .iter()
                        .find_map(|shape| match &shape.shape {
                            egui::Shape::Text(text) if text.galley.job.text == label => Some(text.pos.y),
                            _ => None,
                        })
                        .unwrap()
                };
                assert_eq!(caption_y("Layer & sizes"), caption_y("Board"), "section labels must share the toolkit's baseline");
            }
            for (index, name) in labels.iter().enumerate() {
                let node = h.get_by_label(name);
                let rect = node.rect();
                let caption = h
                    .output()
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) if text.galley.job.text == *name => Some(text.visual_bounding_rect()),
                        _ => None,
                    })
                    .unwrap();
                assert!((caption.center().x - rect.center().x).abs() <= 1.0, "{width} {tab}: {name} caption {caption:?}, control {rect:?}");
                if caption.top() > rect.top() {
                    assert!(
                        caption.top() - rect.bottom() <= 10.0,
                        "{width} {tab}: {name} caption {caption:?}, dropdown {rect:?} has too much spacing"
                    );
                }

                assert_eq!(rect, bounds[index], "{width} {tab}: {name}");
                assert_eq!(node.accesskit_node().id(), identities[index], "{width} {tab}: {name}");
                assert!(rect.left() >= 0. && rect.right() <= width, "{width} {tab}: {name} {rect:?}");
                assert!(
                    rect.bottom() <= h.get_by_label("PCB canvas").rect().top(),
                    "{width} {tab}: field overlaps canvas at {}: {name} {rect:?}",
                    h.get_by_label("PCB canvas").rect().top()
                );
            }
        }
    }
}

/// Custom widths accept display units and remain reusable after local settings are restored;
/// picking or adding a width cannot edit project geometry or history.
#[test]
fn pcb_stroke_width_accepts_typed_values() {
    use pcbcraft_chrome::units::Unit;
    for width in [1400., 760.] {
        for (unit, text, expected) in [(Unit::Mm, "0.4", 400_000), (Unit::Mil, "20", 508_000)] {
            let mut app = PcbApp::default();
            app.start_new_project_in(Workspace::Board);
            app.preferences.units = unit;
            let mut h = Harness::builder().with_size(egui::vec2(width, 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
            h.run();
            let before = h.state().session.snapshot().unwrap();
            click(&mut h, "Track / line width");
            click(&mut h, "Custom…");
            click(&mut h, "Width");
            h.key_press_modifiers(Modifiers::COMMAND, Key::A);
            h.get_by_label("Width").type_text(text);
            h.run();
            click(&mut h, "Use");
            assert_eq!(h.state().views.active.board.tracks.width_nm, expected, "{width} {unit:?}");
            assert!(matches!(h.state().dialog, Dialog::None));
            let saved = h.state().routing_presets.storage_text();
            h.state_mut().routing_presets = crate::board_presets::Presets::from_storage(saved);
            click_tab(&mut h, "Draw");
            assert_eq!(h.state().views.active.board.tracks.width_nm, expected);
            h.state_mut().views.active.board.tracks.width_nm = 250_000;
            click(&mut h, "Track / line width");
            click(&mut h, &pcbcraft_chrome::units::label(expected, unit));
            assert_eq!(h.state().views.active.board.tracks.width_nm, expected);
            assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
        }
    }
}

/// Via presets apply as pairs. Invalid custom values, cancellation and stale view input must
/// not change the pair or remember a preset; explicit units work with another display unit.
#[test]
fn pcb_via_dropdown_validates_custom_pairs_and_cancellation() {
    for width in [1400., 760.] {
        let mut app = PcbApp::default();
        app.start_new_project_in(Workspace::Board);
        app.preferences.units = pcbcraft_chrome::units::Unit::Mm;
        let mut h = Harness::builder().with_size(egui::vec2(width, 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        let before = h.state().session.snapshot().unwrap();
        let set = |h: &mut Harness<'_, PcbApp>, label: &str, text: &str| {
            click(h, label);
            h.key_press_modifiers(Modifiers::COMMAND, Key::A);
            h.get_by_label(label).type_text(text);
            h.run();
        };
        let pair = |h: &Harness<'_, PcbApp>| {
            let tracks = &h.state().views.active.board.tracks;
            [tracks.via_diameter_nm, tracks.via_drill_nm]
        };
        click(&mut h, "Via pad / drill");
        click(&mut h, "0.8 / 0.4 mm");
        assert_eq!(pair(&h), [800_000, 400_000]);
        let saved = h.state().routing_presets.storage_text();
        click(&mut h, "Via pad / drill");
        click(&mut h, "Custom…");
        set(&mut h, "Pad diameter", "0.7");
        set(&mut h, "Drill diameter", "0.8");
        click(&mut h, "Use");
        assert!(matches!(h.state().dialog, Dialog::RoutingSize(_)));
        assert_eq!(pair(&h), [800_000, 400_000]);
        assert_eq!(h.state().routing_presets.storage_text(), saved);
        h.key_press(Key::Escape);
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None));
        assert_eq!(pair(&h), [800_000, 400_000]);
        click(&mut h, "Via pad / drill");
        click(&mut h, "Custom…");
        set(&mut h, "Pad diameter", "30 mil");
        set(&mut h, "Drill diameter", "12 mil");
        click(&mut h, "Use");
        assert_eq!(pair(&h), [762_000, 304_800]);
        assert!(matches!(h.state().dialog, Dialog::None));
        assert_ne!(h.state().routing_presets.storage_text(), saved);
        assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
        click(&mut h, "Via pad / drill");
        click(&mut h, "Custom…");
        set(&mut h, "Pad diameter", "1.2");
        h.state_mut().session.apply("project.new", &json!({"create_board":true})).unwrap();
        h.run();
        let saved = h.state().routing_presets.storage_text();
        click(&mut h, "Use");
        assert!(matches!(h.state().dialog, Dialog::None));
        assert_eq!(h.state().routing_presets.storage_text(), saved);
        assert!(h.state().message.as_ref().is_some_and(|message| message.contains("View or project changed")));
    }
}

/// Both cards follow the rendered ribbon, including wrapped PCB fields and editor titles.
/// Resizing back to a wide host must also release the space used by wrapped controls.
#[test]
fn workspace_and_ribbon_cards_share_vertical_bounds() {
    /// Find the smallest painted surface enclosing an accessible control.
    fn surrounding_card(shapes: &[egui::epaint::ClippedShape], target: egui::Rect) -> egui::Rect {
        /// Inspect nested frame shapes, including their shadow and fill rectangles.
        fn collect(shape: &egui::Shape, target: egui::Rect, cards: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect(shape, target, cards)),
                egui::Shape::Rect(rect) if rect.rect.height() > 80. && rect.rect.contains_rect(target) => cards.push(rect.rect),
                _ => {}
            }
        }
        let mut cards = Vec::new();
        for shape in shapes {
            collect(&shape.shape, target, &mut cards);
        }
        cards.into_iter().min_by(|a, b| a.area().total_cmp(&b.area())).unwrap()
    }

    for theme in [ThemeChoice::Dark, ThemeChoice::Light] {
        for kind in 0..4 {
            let mut app = PcbApp::default();
            app.preferences.theme = theme;
            match kind {
                0 => app.start_new_project_in(Workspace::Schematic),
                1 => app.start_new_project_in(Workspace::Board),
                2 => app.new_library_item(pcbcraft_engine::authoring::Kind::Symbol),
                _ => app.new_library_item(pcbcraft_engine::authoring::Kind::Footprint),
            }
            let tab = match kind {
                0 => "Capture",
                1 => "Layout",
                _ => "Draw",
            };
            let canvas = match kind {
                0 => "Schematic canvas",
                1 => "PCB canvas",
                _ => "Library canvas",
            };
            let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
            let mut original_height: Option<f32> = None;
            for width in [1400., 703., 600., 420., 900., 1400.] {
                h.set_size(egui::vec2(width, 900.));
                h.run();
                let ribbon = surrounding_card(&h.output().shapes, h.get_by_label(tab).rect());
                assert!(ribbon.bottom() <= h.get_by_label(canvas).rect().top(), "{kind} {width}: ribbon overlaps canvas");
                if h.get_by_label("Choose workspace").rect().height() > 30. {
                    let workspace = surrounding_card(&h.output().shapes, h.get_by_label("Choose workspace").rect());
                    assert!((workspace.top() - ribbon.top()).abs() <= 0.1, "{kind} {width}: {workspace:?} vs {ribbon:?}");
                    assert!((workspace.bottom() - ribbon.bottom()).abs() <= 0.1, "{kind} {width}: {workspace:?} vs {ribbon:?}");
                    assert!(
                        (workspace.width() - 88.).abs() <= 2.1,
                        "{kind} {width}: compact workspace {workspace:?}, ribbon {ribbon:?}, target {:?}",
                        h.get_by_label("Choose workspace").rect()
                    );
                }
                if width == 1400. {
                    if let Some(original) = original_height {
                        assert!((ribbon.height() - original).abs() <= 0.1, "wide ribbon must shrink after wrapped layouts");
                    } else {
                        original_height = Some(ribbon.height());
                    }
                }
            }
        }
    }
}

/// Whether the ribbon command `description` is a visible button, or is folded into a group
/// drop-down or the » menu as `toolbar:GROUP:label` (still reachable by a named click). Needs
/// `automation.observing`, since folded commands are only collected while observed.
fn shown_or_folded(h: &Harness<'_, PcbApp>, description: &str, label: &str) -> bool {
    let targets = pcbcraft_chrome::automation::targets(&h.ctx);
    let suffix = format!(":{label}");
    h.query_by_label(description).is_some()
        || pcbcraft_chrome::automation::folded(&h.ctx, &targets)
            .iter()
            .any(|folded| folded.name.starts_with("toolbar:") && folded.name.ends_with(&suffix))
}
