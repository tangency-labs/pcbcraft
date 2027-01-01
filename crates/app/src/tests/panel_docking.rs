//! Contextual cards move independently of selections, document history and editor hosts.
use super::*;
use crate::{
    editor_view::Workspace,
    workspace_panels::{FILTERS, LAYERS, PROPERTIES},
};
use pcbcraft_chrome::workspace::PanelStyle;
use pcbcraft_chrome::workspace::panels::{Panel, Position};
use pcbcraft_engine::{persistence::encode_documents, selection::Selection};

/// Keep all requested cards visible, with a real selected object and a full-sized host.
fn fixture(board: bool) -> Harness<'static, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    if board {
        resistor_with_board_at_origin(&mut h);
    } else {
        resistor_at_origin(&mut h);
    }
    h.state_mut().properties_open = true;
    h.state_mut().views.active.filters_open = true;
    h.state_mut().select(Selection::one_symbol("symbol-2".into()));
    h.run();
    if board {
        click(&mut h, "Choose workspace");
        click(&mut h, "PCB Layout");
    }
    h
}

/// Compare the document independently of presentation and local arrangements.
fn document(h: &Harness<'_, PcbApp>) -> Value {
    json!({"inspection":h.state().session.inspect(),"revision":h.state().session.revision(),"dirty":h.state().files.dirty(&h.state().session),"bytes":encode_documents(h.state().session.snapshot().unwrap()).unwrap()})
}

/// Movable card headers keep the compact catalog's leading grip without a hover fill;
/// collapsing or hovering them must not look like selecting project content.
#[test]
fn card_headers_keep_grips_near_the_edge_without_hover_fill() {
    for (board, title) in [(true, "Layers"), (true, "Properties"), (true, "Selection filters"), (false, "Properties")] {
        let mut h = fixture(board);
        let before = document(&h);
        click(&mut h, &format!("Collapse {title}"));
        let header = h.get_by_label(&format!("Move {title}")).rect();
        h.hover_at(header.center());
        h.run();
        let dots: Vec<_> = h
            .output()
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Circle(dot) if header.contains(dot.center) && (dot.radius - 1.1).abs() < 0.01 => Some(dot.center),
                _ => None,
            })
            .collect();
        assert_eq!(dots.len(), 6, "{title}: grip must remain visible");
        let leading = dots.iter().map(|dot| dot.x).min_by(f32::total_cmp).unwrap();
        assert!(leading - header.left() <= 8.0, "{title}: duplicated header padding places the grip too far inward");
        assert!(
            !h.output().shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Rect(tile) if header.contains_rect(tile.rect) && tile.rect.contains(header.center()) && tile.fill != egui::Color32::TRANSPARENT)),
            "{title}: panel titles must not paint a hover fill"
        );
        assert_eq!(document(&h), before);
    }
}

/// Browser headers used to register three tooltips at once. Both workspace hosts keep the title
/// background unchanged and tooltip-free while hovered; only the disclosure names its action.
#[test]
fn browser_headers_have_one_action_tooltip_and_no_hover_fill() {
    /// Count the text shapes in the last frame whose whole text is `text`.
    fn painted(h: &Harness<'_, PcbApp>, text: &str) -> usize {
        h.output().shapes.iter().filter(|shape| matches!(&shape.shape, egui::Shape::Text(glyphs) if glyphs.galley.job.text == text)).count()
    }
    for board in [false, true] {
        let mut h = fixture(board);
        h.ctx.global_style_mut(|style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        let before = document(&h);
        let disclosure = h.get_by_role_and_label(egui::Role::Button, "Collapse Browser").rect();
        // The header band from its painted title (and the grip before it) to the disclosure.
        let text = h
            .output()
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(glyphs) if glyphs.galley.job.text == "Browser" && disclosure.y_range().contains(glyphs.pos.y) => {
                    Some(glyphs.visual_bounding_rect())
                }
                _ => None,
            })
            .expect("the Browser header paints its title");
        let title = egui::Rect::from_min_max(egui::pos2(text.left() - 18.0, disclosure.top()), disclosure.left_bottom());
        assert!(title.contains_rect(text) && title.width() > text.width());
        h.hover_at(text.center());
        h.run_steps(3);
        assert_eq!(painted(&h, "Browser"), 1, "the visible title must not be repeated as a tooltip");
        assert_eq!(painted(&h, "Collapse Browser"), 0, "the title is not an action");
        assert!(!h.output().shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Rect(tile) if title.contains_rect(tile.rect) && tile.fill != egui::Color32::TRANSPARENT)));
        h.hover_at(disclosure.center());
        h.run_steps(3);
        assert_eq!(painted(&h, "Collapse Browser"), 1, "the header has exactly one action tooltip");
        assert_eq!(painted(&h, "Collapse panel"), 0);
        assert_eq!(document(&h), before);
    }
}

/// Menus and live requests use the same anchor, and co-located cards occupy separate slots.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn contextual_card_menus_and_live_docking_preserve_document_state() {
    let mut h = fixture(true);
    let before = document(&h);
    let ctx = h.ctx.clone();
    let id = h.state().views.active.id().0;
    for (name, key, index) in
        [("Layers", "layers", LAYERS), ("Properties", "properties", PROPERTIES), ("Selection filters", "selection_filters", FILTERS)]
    {
        click(&mut h, &format!("{name} position"));
        click(&mut h, "Float");
        assert_eq!(h.state().views.active.panels[index].position(), Position::Floating);
        click(&mut h, &format!("{name} position"));
        click(&mut h, "Dock left");
        assert_eq!(h.state().views.active.panels[index].position(), Position::Left);
        h.state_mut().run_window_command(&ctx, "view.set_panel_position", &json!({"view":id,"panel":key,"position":"right"})).unwrap();
        h.run();
        assert_eq!(h.state().views.active.panels[index].position(), Position::Right);
        let canvas = h.get_by_label("PCB canvas").rect();
        assert!(canvas.contains_rect(h.get_by_label(&format!("{name} position")).rect()));
        assert!(canvas.contains_rect(h.get_by_label(&format!("Collapse {name}")).rect()));
    }
    let slots = crate::workspace_panels::areas(
        h.get_by_label("PCB canvas").rect(),
        h.state().browser.rect(),
        &h.state().views.active.panels,
        [true, true, true, false, false, false, false],
        false,
        [0.; 2],
        None,
    );
    assert!(slots[LAYERS].bottom() <= slots[PROPERTIES].top());
    assert!(slots[PROPERTIES].bottom() <= slots[FILTERS].top());
    let headers = [h.get_by_label("Move Layers").rect(), h.get_by_label("Move Properties").rect(), h.get_by_label("Move Selection filters").rect()];
    for pair in headers.windows(2) {
        assert!(pair[0].bottom() < pair[1].top());
    }
    assert_eq!(document(&h), before);
}

/// In Compact, a card docked into a column sits directly beneath the card above it rather than
/// at the column's bottom share, in both the schematic and PCB columns and on either side.
/// Floating leaves the shared frame gap between cards.
#[test]
fn compact_columns_stack_selection_filters_under_the_card_above() {
    for (board, above, side) in
        [(false, "Move Properties", Position::Right), (true, "Move Properties", Position::Right), (true, "Move Layers", Position::Left)]
    {
        let mut h = fixture(board);
        h.state_mut().views.active.panels[FILTERS].set_position(side, None);
        h.run();
        let floating = card_rect(&h, "Move Selection filters");
        assert!((floating.top() - card_rect(&h, above).bottom() - 12.).abs() < 1., "{above}: floating keeps its frame gap");

        h.state_mut().preferences.panel_style = PanelStyle::Compact;
        h.run();
        let (card, filters) = (card_rect(&h, above), card_rect(&h, "Move Selection filters"));
        assert!((card.left() - filters.left()).abs() < 1.0, "{above}: filters joined the same column: {card:?} {filters:?}");
        assert!((filters.top() - card.bottom()).abs() < 1.0, "{above}: filters start right under the card above: {card:?} {filters:?}");
        assert_eq!(h.state().views.active.panels[FILTERS].position(), side);
    }
}

/// With DRC and a right-docked Selection filters card both open in Compact, the DRC card starts
/// below the filters stacked under Properties instead of covering them.
#[test]
fn compact_drc_card_stacks_below_right_docked_selection_filters() {
    let mut h = fixture(true);
    h.state_mut().views.active.board.drc.open = true;
    h.state_mut().preferences.panel_style = PanelStyle::Compact;
    h.run();
    let (properties, filters, drc) = (card_rect(&h, "Move Properties"), card_rect(&h, "Move Selection filters"), card_rect(&h, "Collapse DRC"));
    assert!((filters.top() - properties.bottom()).abs() < 1.0, "filters stay under Properties: {properties:?} {filters:?}");
    assert!(!drc.intersects(filters.shrink(0.5)), "DRC must not cover Selection filters: {filters:?} {drc:?}");
    assert!((drc.top() - filters.bottom()).abs() < 1.0, "DRC starts right under the filters: {filters:?} {drc:?}");
}

#[test]
fn drc_left_shares_the_column_with_full_height_layers() {
    let mut h = fixture(true);
    h.state_mut().preferences.panel_style = PanelStyle::Compact;
    h.state_mut().views.active.board.drc.open = true;
    h.state_mut().views.active.panels[LAYERS].want_full_height();
    h.run();
    click(&mut h, "DRC position");
    click(&mut h, "Dock left");
    for height in [900., 640., 820.] {
        h.set_size(egui::vec2(1200., height));
        h.run();
        let layers = card_rect(&h, "Move Layers");
        let drc = card_rect(&h, "Collapse DRC");
        assert!((layers.left() - drc.left()).abs() < 1.);
        assert!(layers.height() > 100. && drc.height() > 100.);
        assert!(layers.bottom() <= drc.top() + 0.5, "{layers:?} {drc:?}");
        assert!(drc.contains_rect(h.get_by_label("Run again").rect()));
        assert!(drc.contains_rect(h.get_by_label("DRC position").rect()));
    }
}

/// The same per-view inspector follows the available pane, not the monitor.
#[test]
fn drc_embedded_lower_sash_and_explicit_dock_survive_workspace_resize() {
    let mut h = fixture(true);
    h.state_mut().preferences.panel_style = PanelStyle::Compact;
    h.state_mut().preferences.panel_placement = crate::preferences::PanelPlacement::FocusedPane;
    h.state_mut().views.active.board.drc.open = true;
    h.run();
    let wide = card_rect(&h, "Collapse DRC");
    assert!(wide.width() < 400.);
    let board = h.state().views.active.id();
    h.state_mut().views.open_at(board, Some(pcbcraft_chrome::editor::DockSide::Right)).unwrap();
    h.state_mut().views.bind(board);
    h.set_size(egui::vec2(1160., 940.));
    h.run();
    let lower = card_rect(&h, "Collapse DRC");
    assert!(lower.width() > wide.width());
    let canvas = h.state().views.active.board.drc.canvas;
    assert!(lower.top() > canvas.center().y - 0.11 * canvas.height());
    assert!((lower.bottom() - canvas.bottom()).abs() < 1.);
    h.get_by_label("Resize DRC height").focus();
    h.run();
    h.key_press(egui::Key::ArrowDown);
    h.run();
    let resized = card_rect(&h, "Collapse DRC");
    assert!(resized.height() < lower.height());
    click(&mut h, "Collapse DRC");
    assert!(card_rect(&h, "Expand DRC").height() < resized.height());
    click(&mut h, "Expand DRC");
    assert_eq!(card_rect(&h, "Collapse DRC"), resized);
    click(&mut h, "DRC position");
    click(&mut h, "Dock right");
    h.set_size(egui::vec2(1100., 900.));
    h.run();
    assert_eq!(card_rect(&h, "Collapse DRC").width(), wide.width());
}

/// Both the visible card and the strip it reserves must follow the top sash, even with frame gaps.
#[test]
fn drc_lower_sash_tracks_keys_and_small_drags_in_both_styles() {
    for style in [PanelStyle::Floating, PanelStyle::Compact] {
        let mut h = fixture(true);
        h.set_size(egui::vec2(660., 980.));
        let app = h.state_mut();
        app.preferences.panel_style = style;
        app.browser.open = false;
        app.properties_open = false;
        app.views.active.board.properties_panel_hidden = true;
        app.views.active.filters_open = false;
        app.views.active.board.drc.open = true;
        h.run();
        let initial = card_rect(&h, "Collapse DRC");
        let canvas = h.state().views.active.board.drc.canvas;
        let check = |h: &Harness<'_, PcbApp>, delta: f32| {
            let strip = h.state().views.active.board.drc.lower_strip(canvas).unwrap();
            let card = card_rect(h, "Collapse DRC");
            assert!((strip - 320. - delta).abs() < 1., "{style:?}: {strip}");
            assert!((card.height() - initial.height() - delta).abs() < 1., "{style:?}: {initial:?} -> {card:?}");
            assert!((card.bottom() - initial.bottom()).abs() < 1.);
        };
        check(&h, 0.);
        h.get_by_label("Resize DRC height").focus();
        h.run();
        h.key_press(egui::Key::ArrowUp);
        h.run();
        check(&h, 16.);
        h.key_press(egui::Key::ArrowDown);
        h.run();
        check(&h, 0.);

        let start = h.get_by_label("Resize DRC height").rect().center();
        let end = start - egui::vec2(0., 12.);
        h.drag_at(start);
        h.step();
        h.hover_at(end);
        h.step();
        h.drop_at(end);
        h.run();
        check(&h, 12.);
    }
}

/// Dragging the responsive right DRC card past its lower-strip breakpoint keeps the width
/// sash alive through reversal or release, clears resize state on release, and prevents a
/// later Escape from rolling back the committed resize.
#[test]
fn drc_responsive_width_drag_across_breakpoint_and_escape_after_release() {
    let mut h = fixture(true);
    h.state_mut().preferences.panel_style = PanelStyle::Compact;
    h.state_mut().views.active.board.drc.open = true;
    h.set_size(egui::vec2(860., 700.));
    h.run();
    let canvas = h.state().views.active.board.drc.canvas;
    assert!(canvas.width() > 684., "{canvas:?}");
    assert!(h.state().views.active.board.drc.lower_strip(canvas).is_none());
    let start_rect = card_rect(&h, "Collapse DRC");
    let start = h.get_by_label("Resize DRC width from left").rect().center();
    let beyond_delta = (canvas.width() - 340. - start_rect.width()).max(0.) + 40.;
    let beyond = start - egui::vec2(beyond_delta, 0.);
    let back = start + egui::vec2(20., 0.);

    // Drag across the breakpoint, hold another frame, then drag back and release.
    h.drag_at(start);
    h.step();
    h.hover_at(beyond);
    h.step();
    h.hover_at(beyond);
    h.step();
    assert!(h.state().views.active.board.drc.panel.is_dragging());
    assert!(h.state().views.active.board.drc.lower_strip(canvas).is_none());
    assert!(card_rect(&h, "Collapse DRC").width() > canvas.width() - 340.);
    h.hover_at(back);
    h.step();
    h.step();
    assert!(h.state().views.active.board.drc.panel.is_dragging());
    assert!(card_rect(&h, "Collapse DRC").width() < start_rect.width(), "dragging back must shrink width");
    h.drop_at(back);
    h.run();
    assert!(!h.state().views.active.board.drc.panel.is_dragging());
    assert!(h.state().views.active.board.drc.lower_strip(canvas).is_none());

    // Drag past the breakpoint again, hold, and release beyond it.
    let start = h.get_by_label("Resize DRC width from left").rect().center();
    let beyond = start - egui::vec2(beyond_delta + 20., 0.);
    h.drag_at(start);
    h.step();
    h.hover_at(beyond);
    h.step();
    h.hover_at(beyond);
    h.step();
    assert!(h.state().views.active.board.drc.panel.is_dragging());
    assert!(h.state().views.active.board.drc.lower_strip(canvas).is_none());
    h.drop_at(beyond);
    h.run();
    assert!(!h.state().views.active.board.drc.panel.is_dragging());
    assert!(h.state().views.active.board.drc.lower_strip(canvas).is_some(), "reflows after release");
    let committed = h.state().views.active.board.drc.panel.saved_state().size.unwrap()[0];
    assert!(committed > canvas.width() - 340., "{committed}");

    // Escape after release must not roll back the committed width or lower-strip state.
    h.key_press(Key::Escape);
    h.run();
    assert!(!h.state().views.active.board.drc.panel.is_dragging());
    assert!(h.state().views.active.board.drc.lower_strip(canvas).is_some());
    assert!((h.state().views.active.board.drc.panel.saved_state().size.unwrap()[0] - committed).abs() <= 0.5);
}

/// The whole card around the header control labelled `label`: the smallest visible area holding it.
fn card_rect(h: &Harness<'_, PcbApp>, label: &str) -> egui::Rect {
    let header = h.get_by_label(label).rect();
    h.ctx.memory(|memory| {
        memory
            .areas()
            .visible_layer_ids()
            .into_iter()
            .filter_map(|layer| memory.area_rect(layer.id))
            .filter(|rect| rect.contains_rect(header))
            .min_by(|a, b| a.area().total_cmp(&b.area()))
            .unwrap_or_else(|| panic!("no card area for {label}"))
    })
}

/// The Panel style choice switches the whole shell between SolidCraft's floating and compact
/// layouts: the workspace tile, Browser and docked cards meet their edges in Compact and return
/// to their inset positions in Floating, without changing stored dock sides or the document.
#[test]
fn panel_style_switches_the_shell_between_floating_and_compact() {
    let mut h = fixture(false);
    let before = document(&h);
    assert_eq!(h.state().preferences.panel_style, PanelStyle::Floating);
    let rects = |h: &Harness<'_, PcbApp>| {
        ["Schematic canvas", "Move Properties", "Collapse Browser", "Choose workspace"].map(|label| h.get_by_label(label).rect())
    };
    let [canvas, properties, browser, tile] = rects(&h);
    assert!(canvas.contains_rect(properties));
    assert!(properties.right() <= canvas.right() - 8.0, "a floating docked card keeps its edge gap");
    assert!(browser.left() >= canvas.left() + 8.0, "the floating Browser keeps its edge gap");
    assert!(tile.left() >= 8.0, "the floating workspace tile keeps its window margin");

    click(&mut h, "Preferences");
    click(&mut h, "Compact");
    click(&mut h, "OK");
    assert_eq!(h.state().preferences.panel_style, PanelStyle::Compact);
    assert_eq!(h.state().views.active.panels[PROPERTIES].position(), Position::Right);
    let [compact_canvas, compact_properties, compact_browser, compact_tile] = rects(&h);
    assert!(compact_canvas.top() < canvas.top(), "the joined ribbon leaves the canvas more room: {canvas:?} {compact_canvas:?}");
    assert!(compact_properties.right() > properties.right() + 8.0, "a compact card meets its dock edge: {properties:?} {compact_properties:?}");
    assert!(compact_properties.top() < properties.top() - 8.0, "a compact card meets the host's top edge");
    assert!(compact_browser.left() < browser.left() - 8.0, "the compact Browser meets the canvas edge: {browser:?} {compact_browser:?}");
    assert!(compact_tile.left() < tile.left() - 4.0, "the compact workspace tile meets the window edge: {tile:?} {compact_tile:?}");
    assert_eq!(document(&h), before);
    assert_eq!(crate::window_commands::inspect_editor(h.state())["preferences"]["panel_style"], "compact");

    let ctx = h.ctx.clone();
    h.state_mut().run_window_command(&ctx, "app.set_preferences", &json!({"panel_style": "floating"})).unwrap();
    h.run();
    assert_eq!(h.state().preferences.panel_style, PanelStyle::Floating);
    assert_eq!(rects(&h), [canvas, properties, browser, tile]);
    assert_eq!(h.state().views.active.panels[PROPERTIES].position(), Position::Right);
    assert_eq!(document(&h), before);
}

/// Escape restores the pre-drag dock before canvas shortcuts run; a normal release snaps left.
#[test]
fn header_drag_cancellation_and_edge_drop_keep_selection() {
    let mut h = fixture(false);
    let before = document(&h);
    let selection = h.state().views.active.schematic.selection.clone();
    let committed = crate::workspace_panels::SavedPanels::capture(&h.state().views.active.panels);
    let from = h.get_by_label("Move Selection filters").rect().center();
    let to = h.get_by_label("Schematic canvas").rect().center();
    h.drag_at(from);
    h.run();
    h.hover_at(to);
    h.run();
    assert_eq!(h.state().views.active.panels[FILTERS].position(), Position::Floating);
    assert_eq!(crate::workspace_panels::SavedPanels::capture(&h.state().views.active.panels), committed);
    h.key_press(Key::Escape);
    h.run();
    h.drop_at(to);
    h.run();
    assert_eq!(h.state().views.active.panels[FILTERS].position(), Position::Right);
    let from = h.get_by_label("Move Selection filters").rect().center();
    let canvas = h.get_by_label("Schematic canvas").rect();
    let to = egui::pos2(canvas.left() + 20., canvas.center().y);
    h.drag_at(from);
    h.run();
    h.hover_at(to);
    h.run();
    h.drop_at(to);
    h.run();
    assert_eq!(h.state().views.active.panels[FILTERS].position(), Position::Left);
    let gap = card_rect(&h, "Move Selection filters").top() - card_rect(&h, "Move Browser").bottom();
    assert!((gap - 12.).abs() < 1., "Browser to filters gap {gap}");
    assert_eq!(h.state().views.active.schematic.selection, selection);
    let from = h.get_by_label("Move Selection filters").rect().center();
    let center = h.get_by_label("Schematic canvas").rect().center();
    h.drag_at(from);
    h.run();
    h.hover_at(center);
    h.run();
    let id = h.state().views.active.id();
    h.state_mut().set_selection_filters(id, &json!({"open":false})).unwrap();
    h.drop_at(center);
    h.run();
    h.state_mut().set_selection_filters(id, &json!({"open":true})).unwrap();
    h.run();
    assert_eq!(h.state().views.active.panels[FILTERS].position(), Position::Left);
    assert_eq!(document(&h), before);
}

/// Moving the inspector retains an unapplied field draft instead of saving or discarding it.
#[test]
fn docking_properties_preserves_unapplied_fields() {
    let mut h = fixture(false);
    let before = document(&h);
    h.get_by_label("Value").click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.get_by_label("Value").type_text("4.7k");
    h.run();
    click(&mut h, "Properties position");
    click(&mut h, "Float");
    assert_eq!(h.get_by_label("Value").value().as_deref(), Some("4.7k"));
    click(&mut h, "Properties position");
    click(&mut h, "Dock left");
    assert_eq!(h.get_by_label("Value").value().as_deref(), Some("4.7k"));
    assert_eq!(document(&h), before);
}

/// Placement survives forks, detach/dock, document retargeting and local serialization; old
/// records get the initial left/right positions and invalid coordinates fail validation.
#[test]
fn panel_layout_follows_views_and_round_trips_in_arrangements() {
    let mut h = fixture(false);
    let id = h.state().views.active.id();
    h.state_mut().set_panel_position(id, &json!({"panel":"properties","position":"floating","x":380,"y":80})).unwrap();
    let wanted = h.state().views.active.panels[PROPERTIES].saved_state();
    let app = h.state_mut();
    app.views.switch_workspace(id, Workspace::Board, &app.session);
    app.views.switch_workspace(id, Workspace::Schematic, &app.session);
    assert_eq!(app.views.active.panels[PROPERTIES].saved_state(), wanted);
    let state = app.views.active.saved_state(&app.session).unwrap();
    let mut encoded = serde_json::to_value(&state).unwrap();
    let decoded = serde_json::from_value(encoded.clone()).unwrap();
    let restored = EditorView::from_state(ViewId(900), &decoded, &app.session);
    assert_eq!(restored.panels[PROPERTIES].saved_state(), wanted);
    let child = app.views.open_beside(id).unwrap();
    let host = app.views.detach_view(child).unwrap();
    assert_eq!(app.views.hosts[&host].focused, child);
    app.views.dock_view(child);
    assert_eq!(app.views.view(child).unwrap().panels[PROPERTIES].saved_state(), wanted);
    encoded.as_object_mut().unwrap().remove("panels");
    let legacy = serde_json::from_value(encoded).unwrap();
    let legacy = EditorView::from_state(ViewId(901), &legacy, &app.session);
    assert_eq!(legacy.panels[LAYERS].position(), Position::Left);
    assert_eq!(legacy.panels[PROPERTIES].position(), Position::Right);
    let mut invalid = serde_json::to_value(state).unwrap();
    invalid["panels"]["layers"]["at"] = json!([1e10, 0]);
    let invalid: crate::editor_view::ViewState = serde_json::from_value(invalid).unwrap();
    assert!(!invalid.valid());
}

/// Out-of-window floating coordinates clamp on resize, while invalid live requests are atomic.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn invalid_panel_requests_and_compact_hosts_keep_controls_reachable() {
    let mut h = fixture(false);
    let ctx = h.ctx.clone();
    let id = h.state().views.active.id().0;
    let before = document(&h);
    let original = h.state().views.active.panels.each_ref().map(Panel::saved_state);
    for params in [
        json!({"view":id,"panel":"layers","position":"right"}),
        json!({"view":id,"panel":"properties","position":"floating","x":1}),
        json!({"view":id,"panel":"properties","position":"floating","x":100001,"y":0}),
        json!({"view":99999,"panel":"properties","position":"left"}),
    ] {
        assert!(h.state_mut().run_window_command(&ctx, "view.set_panel_position", &params).is_err());
        assert_eq!(h.state().views.active.panels.each_ref().map(Panel::saved_state), original);
    }
    h.state_mut()
        .run_window_command(&ctx, "view.set_panel_position", &json!({"view":id,"panel":"properties","position":"floating","x":99999,"y":99999}))
        .unwrap();
    h.set_size(egui::vec2(700., 700.));
    h.run();
    let canvas = h.get_by_label("Schematic canvas").rect();
    let header = h.get_by_label("Move Properties").rect();
    assert!(canvas.contains_rect(header));
    assert_eq!(document(&h), before);
}

/// Symbol and footprint authoring use the same draggable Properties card without changing
/// definition history or the selected primitive when the card changes its anchor.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn library_properties_use_the_same_docking_controls() {
    for kind in [pcbcraft_engine::authoring::Kind::Symbol, pcbcraft_engine::authoring::Kind::Footprint] {
        let mut h = harness();
        h.set_size(egui::vec2(1400., 900.));
        h.state_mut().new_library_item(kind);
        h.run();
        let before = h.state().library_editors.inspect();
        click(&mut h, "Properties position");
        click(&mut h, "Float");
        assert_eq!(h.state().views.active.panels[PROPERTIES].position(), Position::Floating);
        let ctx = h.ctx.clone();
        let id = h.state().views.active.id().0;
        h.state_mut().run_window_command(&ctx, "view.set_panel_position", &json!({"view":id,"panel":"properties","position":"left"})).unwrap();
        h.run();
        assert_eq!(h.state().views.active.panels[PROPERTIES].position(), Position::Left);
        let mut after = h.state().library_editors.inspect();
        let mut before = before;
        after["documents"][0].as_object_mut().unwrap().remove("view");
        before["documents"][0].as_object_mut().unwrap().remove("view");
        assert_eq!(after, before);
    }
}

/// The Net Inspector opens in its own slot above Selection filters, beside Properties rather
/// than in its place, whatever the stored Properties position.
fn net_inspector_keeps_properties(board: bool) {
    for position in [Position::Left, Position::Floating, Position::Right] {
        let mut h = fixture(board);
        h.state_mut().views.active.panels[PROPERTIES].set_position(position, None);
        if !board {
            h.state_mut().properties_open = true;
        }
        let before = document(&h);
        h.state_mut().net_inspector.open = true;
        h.run();
        if !board {
            h.get_by_label("Search nets or pins");
        }
        let properties = h.get_by_label("Move Properties").rect();
        let inspector = h.state().net_inspector.rect;
        let filters = h.get_by_label("Move Selection filters").rect();
        assert!(inspector.is_positive());
        assert!(!inspector.contains(properties.center()), "{position:?}: {inspector:?} covers {properties:?}");
        assert!(inspector.bottom() <= filters.top(), "{position:?}: {inspector:?} {filters:?}");
        assert_eq!(h.state().views.active.panels[PROPERTIES].position(), position);
        h.state_mut().net_inspector.open = false;
        h.run();
        h.get_by_label("Move Properties");
        assert_eq!(h.state().views.active.panels[PROPERTIES].position(), position);
        assert_eq!(document(&h), before);
    }
}

#[test]
fn net_inspector_reserves_space_above_filters_without_moving_properties() {
    net_inspector_keeps_properties(false);
}

#[test]
fn board_net_inspector_reserves_space_above_filters_without_moving_properties() {
    net_inspector_keeps_properties(true);
}

/// Each inspector has its own placement: floating and resizing the Net Inspector leaves
/// Properties docked, and the size and position survive a saved arrangement.
#[test]
fn inspectors_float_resize_and_save_independently() {
    use crate::workspace_panels::{COMMENTS, NETS, POURS, SavedPanels};
    let mut h = fixture(true);
    h.state_mut().net_inspector.open = true;
    h.run();
    let canvas = h.get_by_label("PCB canvas").rect();
    let state = pcbcraft_chrome::workspace::panels::PanelState {
        dock_last: false,
        dock_index: None,
        position: Position::Floating,
        at: Some([40., 40.]),
        size: Some([420., 380.]),
    };
    h.state_mut().views.active.panels[NETS] = pcbcraft_chrome::workspace::panels::Panel::from_state(state);
    h.run();
    let inspector = h.state().net_inspector.rect;
    assert!((inspector.width() - 420.).abs() <= 1., "{inspector:?}");
    assert!((inspector.left() - canvas.left() - 40.).abs() <= 1., "{inspector:?} {canvas:?}");
    assert_eq!(h.state().views.active.panels[PROPERTIES].position(), Position::Right);
    let saved = SavedPanels::capture(&h.state().views.active.panels);
    let restored = saved.restore();
    assert_eq!(restored[NETS].saved_state(), state);
    assert_eq!(restored[COMMENTS].position(), Position::Right);
    assert_eq!(restored[POURS].position(), Position::Right);
    // Records from before the inspectors had their own panels still load, with defaults.
    let old: SavedPanels = serde_json::from_value(serde_json::json!({"properties": {"position": "left"}})).unwrap();
    assert_eq!(old.restore()[NETS].position(), Position::Right);
}

/// Exhausting a short Compact column hides DRC without changing its open state or dock intent.
#[test]
fn compact_short_column_does_not_overlay_filters_and_drc() {
    let mut h = fixture(true);
    h.state_mut().preferences.panel_style = PanelStyle::Compact;
    h.state_mut().views.active.board.drc.open = true;
    let before = document(&h);
    let placement = h.state().views.active.panels[FILTERS].saved_state();
    for height in [500., 400., 320.] {
        h.set_size(egui::vec2(1400., height));
        h.run();
        let drc = h.state().views.active.board.drc.rect;
        if h.query_by_label("Move Selection filters").is_some() {
            let filters = card_rect(&h, "Move Selection filters");
            assert!(!drc.is_positive() || drc.top() >= filters.bottom() - 0.5, "height {height}: DRC {drc:?} must follow filters {filters:?}");
        }
        assert!(h.state().views.active.board.drc.open);
        assert_eq!(h.state().views.active.panels[FILTERS].saved_state(), placement);
        assert_eq!(document(&h), before);
    }
    h.set_size(egui::vec2(1400., 900.));
    h.run();
    assert!(h.state().views.active.board.drc.rect.is_positive(), "restoring room reveals the still-open DRC card");
}

/// Board cards remain interactive inside the PCB pane, and the 3D canvas can still take focus.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn board_cards_receive_pointer_input_beside_3d_render() {
    let mut h = fixture(true);
    h.state_mut().preferences.panel_placement = crate::preferences::PanelPlacement::FocusedPane;
    let board = h.state().views.active.id();
    let ctx = h.ctx.clone();
    h.state_mut().place_render(&ctx, pcbcraft_chrome::workspace::Placement::Beside).unwrap();
    let render = h.state().views.active.id();
    assert_ne!(board, render);
    crate::render_workspace::wait_for_preview(&mut h);
    h.state_mut().activate_editor(&ctx, board);
    h.run();

    let panes = &h.state().views.hosts[&h.state().views.main].rects;
    let board_pane = panes.iter().find(|(id, _)| *id == board).unwrap().1;
    let render_pane = panes.iter().find(|(id, _)| *id == render).unwrap().1;
    for label in ["Select tracks", "Collapse Properties"] {
        let rect = h.get_by_label(label).rect();
        assert!(board_pane.contains_rect(rect), "{label} belongs inside the PCB pane");
        click_canvas_at(&mut h, rect.center());
        assert_eq!(h.state().views.active.id(), board, "{label} must retain board focus");
    }
    assert!(!h.state().views.active.filters.tracks);
    assert!(h.state().views.active.board.properties_collapsed);

    click_canvas_at(&mut h, render_pane.center());
    assert_eq!(h.state().views.active.id(), render, "the unobstructed 3D canvas must still take focus");
}

/// Each floating card's header toggle and `window.set_panel`'s `collapsed` reach the same state,
/// which `inspect_editor` reports per window for the focused view's cards. Neither touches the
/// document, its revision, dirty state or history.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn live_card_collapse_matches_the_header_toggles_and_leaves_the_document_alone() {
    for board in [false, true] {
        let mut h = fixture(board);
        let before = document(&h);
        let history = (h.state().session.available("edit.undo"), h.state().session.available("edit.redo"));
        let ctx = h.ctx.clone();
        let window = h.state().views.main.0;
        // PCB Layout has its own board Net Inspector, so both workspaces collapse all three cards.
        let cards = [("Browser", "browser"), ("Properties", "properties"), ("Net Inspector", "nets")];
        for (title, key) in cards {
            if key == "nets" {
                h.state_mut().net_inspector.open = true;
                h.run();
            }
            let collapsed =
                |h: &Harness<'_, PcbApp>| crate::window_commands::inspect_editor(h.state())["windows"][0]["panels_collapsed"][key].clone();
            h.state_mut().run_window_command(&ctx, "window.set_panel", &json!({"window":window,"panel":key,"collapsed":true})).unwrap();
            h.run();
            assert_eq!(collapsed(&h), true, "{board} {key}");
            click(&mut h, &format!("Expand {title}"));
            assert_eq!(collapsed(&h), false, "{board} {key}");
            click(&mut h, &format!("Collapse {title}"));
            assert_eq!(collapsed(&h), true, "{board} {key}");
            h.state_mut().run_window_command(&ctx, "window.set_panel", &json!({"window":window,"panel":key,"collapsed":false})).unwrap();
            h.run();
            assert_eq!(collapsed(&h), false, "{board} {key}");
            h.get_by_label(&format!("Collapse {title}"));
        }
        for (params, reason) in [
            (json!({"window":window,"panel":"parts","collapsed":true}), "Parts Catalog"),
            (json!({"window":window,"panel":"browser"}), "`open`, `collapsed` or both"),
        ] {
            let refused = h.state_mut().run_window_command(&ctx, "window.set_panel", &params).unwrap_err();
            assert!(refused.contains(reason), "{refused}");
        }
        assert_eq!(document(&h), before);
        assert_eq!((h.state().session.available("edit.undo"), h.state().session.available("edit.redo")), history);
    }
}

/// Automatic Manufacturing review must wait out an active panel header drag or floating edge
/// resize, letting the drop, resize or Escape finish before opening the saved ZIP once.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn automatic_review_waits_for_a_panel_drag_and_resize() {
    for cancel in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut h = fixture(true);
        manufacturing::prepare_resistor_board_for_export(&mut h);
        manufacturing::queue_canvas_export(&mut h);
        let editor = h.state().views.active.id();
        assert_eq!(h.state().views.active.panels[FILTERS].position(), Position::Right);
        let from = h.get_by_label("Move Selection filters").rect().center();
        let canvas = h.get_by_label("PCB canvas").rect();
        let to = egui::pos2(canvas.left() + 20., canvas.center().y);
        h.drag_at(from);
        h.run();
        h.hover_at(to);
        h.run();
        assert!(h.state().views.active.panels[FILTERS].is_dragging());
        assert_eq!(h.state().views.active.panels[FILTERS].position(), Position::Floating);
        manufacturing::finish_canvas_export(&mut h, dir.path());
        assert!(h.state().views.active.panels[FILTERS].is_dragging());
        assert_eq!(h.state().views.active.panels[FILTERS].position(), Position::Floating);
        if cancel {
            h.key_press(Key::Escape);
            h.run();
            assert!(!h.state().views.active.panels[FILTERS].is_dragging());
            assert_eq!(h.state().views.active.panels[FILTERS].position(), Position::Right);
            assert!(h.state().fabrication_exports.auto_open_pending());
            h.drop_at(to);
            h.run();
            assert_eq!(h.state().views.view(editor).unwrap().panels[FILTERS].position(), Position::Right);
        } else {
            h.drop_at(to);
            h.run();
            assert_eq!(h.state().views.view(editor).unwrap().panels[FILTERS].position(), Position::Left);
        }
        manufacturing::assert_canvas_review(&mut h, editor);
    }
    let dir = tempfile::tempdir().unwrap();
    let mut h = fixture(true);
    h.set_size(egui::vec2(1800., 950.));
    h.run();
    manufacturing::prepare_resistor_board_for_export(&mut h);
    manufacturing::queue_canvas_export(&mut h);
    let ctx = h.ctx.clone();
    h.state_mut().place_library_workspace(&ctx, pcbcraft_chrome::workspace::Placement::Here).unwrap();
    h.run();
    let editor = h.state().views.active.id();
    click(&mut h, "Preview position");
    click(&mut h, "Float");
    let before = h.get_by_label("Resize Preview width").rect().right() - h.get_by_label("Resize Preview width from left").rect().left();
    let committed = h.state().views.active.panels[PROPERTIES].saved_state();
    let edge = h.get_by_label("Resize Preview width").rect().center();
    let target = edge - egui::vec2(80., 0.);
    h.drag_at(edge);
    h.run();
    h.hover_at(target);
    h.run();
    assert!(h.state().views.active.panels[PROPERTIES].is_dragging());
    assert_eq!(h.state().views.active.panels[PROPERTIES].saved_state(), committed);
    manufacturing::finish_canvas_export(&mut h, dir.path());
    assert!(h.state().views.active.panels[PROPERTIES].is_dragging());
    h.drop_at(target);
    h.run();
    let width = h.state().views.view(editor).unwrap().panels[PROPERTIES].saved_state().size.unwrap()[0];
    assert!(width < before - 40.0, "floating resize must commit before review opens: before={before} width={width}");
    manufacturing::assert_canvas_review(&mut h, editor);
}

#[cfg(not(target_arch = "wasm32"))]
/// Closing one panel leaves the other panels and project contents intact.
#[test]
fn panel_close_is_independent_of_collapse_and_document_edits() {
    for board in [false, true] {
        let mut h = fixture(board);
        let ctx = h.ctx.clone();
        let before = document(&h);
        let mut cards = vec![
            ("Browser", "browser"),
            ("Properties", "properties"),
            ("Selection filters", "selection_filters"),
            ("Net Inspector", "nets"),
            ("Comments", "comments"),
        ];
        if board {
            cards.extend([("Layers", "layers"), ("Pour Inspector", "pours")]);
        }
        for (title, key) in cards {
            let open = json!({"window":0,"panel":key,"open":true});
            h.state_mut().run_window_command(&ctx, "window.set_panel", &open).unwrap();
            h.run();
            let close = format!("Close {title}");
            let collapse = format!("Collapse {title}");
            assert!(!h.get_by_label(&close).rect().intersects(h.get_by_label(&collapse).rect().shrink(1.)));
            click(&mut h, &collapse);
            click(&mut h, &close);
            assert!(h.query_by_label(&close).is_none(), "{title} stayed open");
            assert_eq!(crate::window_commands::inspect_editor(h.state())["windows"][0]["panels"][key], false);
            h.state_mut().run_window_command(&ctx, "window.set_panel", &open).unwrap();
            h.run();
            h.get_by_label(&format!("Expand {title}"));
            click(&mut h, &format!("Expand {title}"));
            click(&mut h, &close);
            assert!(h.query_by_label(&close).is_none());
        }
        assert_eq!(document(&h), before);
    }
}

/// Browser keeps its floating height across dock resizing and moves without editing the document.
#[test]
fn browser_drags_free_and_docks_above_the_opposite_column() {
    use crate::workspace_panels::BROWSER;
    for board in [false, true] {
        let mut h = fixture(board);
        let before = document(&h);
        let canvas = h.get_by_label(if board { "PCB canvas" } else { "Schematic canvas" }).rect();
        let panel = &mut h.state_mut().views.active.panels[BROWSER];
        *panel = Panel::from_state(pcbcraft_chrome::workspace::panels::PanelState {
            dock_last: false,
            dock_index: None,
            position: Position::Left,
            at: None,
            size: Some([300., 410.]),
        });
        h.run();
        let sash = h.get_by_label("Resize Browser width").rect().center();
        h.drag_at(sash);
        h.run();
        h.hover_at(sash + egui::vec2(40., 0.));
        h.run();
        h.drop_at(sash + egui::vec2(40., 0.));
        h.run();
        let size = h.state().views.active.panels[BROWSER].saved_state().size.unwrap();
        assert!(size[0] > 320., "{size:?}");
        assert_eq!(size[1], 410.);
        let start = h.get_by_label("Move Browser").rect().center();
        h.drag_at(start);
        h.run();
        h.hover_at(canvas.center());
        h.run();
        h.drop_at(canvas.center());
        h.run();
        assert_eq!(h.state().views.active.panels[BROWSER].position(), Position::Floating);
        h.get_by_label("Resize Browser height");
        click(&mut h, "Browser position");
        click(&mut h, "Dock right");
        assert_eq!(h.state().views.active.panels[BROWSER].position(), Position::Right);
        assert!(h.get_by_label("Move Browser").rect().bottom() < h.get_by_label("Move Properties").rect().top());
        assert_eq!(document(&h), before);
    }
}

/// Moving floating panels must leave the board path and canvas zoom controls at the same coordinates.
#[test]
fn floating_panels_do_not_reposition_board_labels_or_navigation() {
    use crate::workspace_panels::BROWSER;
    let mut h = fixture(true);
    let positions = |h: &Harness<'_, PcbApp>| {
        let path = h.state().views.active.sheet_path(&h.state().session).unwrap();
        let heading = h
            .output()
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == path => Some(t.pos),
                _ => None,
            })
            .unwrap();
        (heading, h.get_by_label("Zoom in (PCB canvas)").rect())
    };
    let mut baseline = None;
    for x in [30., 820.] {
        h.state_mut().views.active.panels[PROPERTIES].set_position(Position::Floating, Some([x, 360.]));
        h.state_mut().views.active.panels[BROWSER].set_position(Position::Floating, Some([x, 10.]));
        h.run();
        let now = positions(&h);
        if let Some(previous) = baseline {
            assert_eq!(now, previous);
        }
        baseline = Some(now);
    }
}

/// In both panel styles DRC stays below each right-docked card when Properties is hidden.
#[test]
fn board_verification_follows_each_right_docked_card() {
    use crate::workspace_panels::{BROWSER, POURS};
    for style in [PanelStyle::Compact, PanelStyle::Floating] {
        for (index, label) in [(BROWSER, "Move Browser"), (LAYERS, "Move Layers"), (POURS, "Move Pour Inspector")] {
            let mut h = fixture(true);
            let app = h.state_mut();
            app.preferences.panel_style = style;
            app.browser.open = index == BROWSER;
            let v = &mut app.views.active;
            v.board.properties_panel_hidden = true;
            v.filters_open = false;
            v.board.drc.open = true;
            v.board.pour_inspector.open = index == POURS;
            v.panels[index].set_position(Position::Right, None);
            h.run();
            let card = card_rect(&h, label);
            let drc = card_rect(&h, "Collapse DRC");
            assert!(drc.top() >= card.bottom() - 0.5, "{label}: {card:?} {drc:?}");
        }
    }
}

/// Closing a floating or left-docked DRC must not move either verification card out of its right-hand slot.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn verification_dock_ignores_closed_drc_position() {
    for position in [Position::Floating, Position::Left] {
        let mut h = fixture(true);
        let app = h.state_mut();
        app.browser.open = false;
        let view = &mut app.views.active;
        view.filters_open = false;
        view.panels[LAYERS].want_full_height();
        view.panels[PROPERTIES].set_position(Position::Right, None);
        view.board.drc.open = true;
        view.board.drc.panel.set_position(position, None);
        h.set_size(egui::vec2(1100., 900.));
        h.run();
        click_tab(&mut h, "Analyze");
        click_ribbon(&mut h, "Check retained zone copper below or above one straight track", "Checks", "Reference copper");
        let check = |h: &Harness<'_, PcbApp>, rect: egui::Rect| {
            let properties = card_rect(h, "Move Properties");
            let drc = &h.state().views.active.board.drc;
            assert!(!drc.open);
            assert_eq!(drc.panel.position(), position);
            assert!(rect.is_positive() && rect.top() >= properties.bottom() - 0.5, "{position:?}: {properties:?} {rect:?}");
        };
        check(&h, h.state().views.active.board.reference_check.rect);
        let ctx = h.ctx.clone();
        let id = h.state().views.active.id();
        h.state_mut().compare_board(&ctx, id, None).unwrap();
        h.run();
        check(&h, h.state().views.active.board.compare.rect.unwrap());
    }
}

/// Saving and recovering arrangements must leave the legacy copy and rejected settings intact.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn saving_new_panel_layouts_preserves_the_legacy_arrangement_store() {
    use eframe::{App, Storage};
    let mut storage = MemoryStorage::default();
    let legacy = "pcbcraft.project_arrangements";
    let original = r#"{"version":1,"projects":{"legacy":{}}}"#;
    storage.set_string(legacy, original.to_owned());
    let mut app = PcbApp { arrangements: crate::arrangements::load(&storage), ..Default::default() };
    assert!(app.arrangements.storage_text().unwrap().contains("legacy"));
    app.save(&mut storage);
    assert_eq!(storage.get_string(legacy).as_deref(), Some(original));
    assert!(storage.get_string(crate::arrangements::STORAGE_KEY).is_some());
    storage.set_string(legacy, "bad".into());
    assert!(crate::arrangements::load(&storage).storage_text().unwrap().contains("legacy"));
    storage.set_string(crate::arrangements::STORAGE_KEY, "bad".into());
    storage.set_string(legacy, original.into());
    let recovered = crate::arrangements::load(&storage);
    assert!(recovered.storage_text().is_none());
    assert!(recovered.notice.as_deref().unwrap().contains("Earlier layouts"));
    app.arrangements = recovered;
    app.save(&mut storage);
    assert_eq!(storage.get_string(crate::arrangements::STORAGE_KEY).as_deref(), Some("bad"));
    assert_eq!(storage.get_string(legacy).as_deref(), Some(original));
}

/// The docked catalog and Net Inspector share the column without obscuring each other or editing the sheet.
#[test]
fn compact_catalog_shares_the_browser_column_with_net_inspector() {
    use crate::workspace_panels::NETS;
    let mut h = fixture(false);
    let before = document(&h);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.preferences.panel_style = PanelStyle::Compact;
    app.parts.set_compact(&ctx, true);
    app.net_inspector.open = true;
    app.views.active.panels[NETS].set_position(Position::Left, None);
    h.run();
    let catalog = card_rect(&h, "Move Parts Catalog");
    assert!(catalog.top() >= card_rect(&h, "Move Browser").bottom() - 1.);
    assert!(card_rect(&h, "Move Net Inspector").top() >= catalog.bottom() - 1.);
    let app = h.state_mut();
    app.browser.open = false;
    app.properties_open = false;
    app.views.active.filters_open = false;
    app.net_inspector.open = false;
    h.run();
    let docked = h.get_by_label("Zoom in (Schematic canvas)").rect().center();
    click(&mut h, "Parts Catalog position");
    click(&mut h, "Float");
    let floating = h.get_by_label("Zoom in (Schematic canvas)").rect().center();
    assert!(docked.x > floating.x + 100., "{docked:?} {floating:?}");
    click(&mut h, "Close Parts Catalog");
    assert_eq!(floating, h.get_by_label("Zoom in (Schematic canvas)").rect().center());
    assert_eq!(document(&h), before);
}

/// A nearly full floating panel must not confine verification controls to an unusable strip.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn verification_uses_the_dock_when_the_clear_strip_is_too_short() {
    use crate::workspace_panels::verification_area;
    use egui::{Rect, pos2};
    let canvas = Rect::from_min_max(pos2(0., 0.), pos2(1400., 400.));
    let dock = Rect::from_min_max(pos2(0., 160.), canvas.max);
    let covered = [canvas.shrink(12.)];
    assert_eq!(verification_area(canvas, dock, &covered), dock);
    assert_eq!(verification_area(canvas, Rect::NOTHING, &covered), canvas);
    assert_eq!(verification_area(canvas, dock, &[]), canvas);
}

/// Ordinary drops avoid existing floating cards. Shift intentionally allows overlap without editing the board.
#[test]
fn floating_filter_drops_respect_shift_and_other_panels() {
    use crate::workspace_panels::BROWSER;
    for shift in [false, true] {
        let mut h = fixture(true);
        let before = document(&h);
        h.state_mut().views.active.panels[BROWSER].set_position(Position::Floating, Some([480., 50.]));
        h.run();
        let browser = card_rect(&h, "Move Browser");
        let start = h.get_by_label("Move Selection filters").rect().center();
        let target = browser.center();
        h.drag_at(start);
        h.run();
        h.hover_at(target);
        h.run();
        let modifiers = if shift { Modifiers::SHIFT } else { Modifiers::NONE };
        h.event(egui::Event::ModifiersChanged(modifiers));
        h.event(egui::Event::PointerButton { pos: target, button: egui::PointerButton::Primary, pressed: false, modifiers });
        h.run();
        let filters = card_rect(&h, "Move Selection filters");
        assert_eq!(filters.intersects(browser), shift, "{browser:?} {filters:?}");
        assert_eq!(document(&h), before);
    }
}

/// Dropping by the Browser's outer edge uses the space below filters, even when the pointer
/// is well inside the pane. The layout round-trips without changing either document.
#[test]
fn browser_docks_below_filters_when_dropped_into_the_lower_right_column() {
    use crate::workspace_panels::{BROWSER, SavedPanels};
    for board in [false, true] {
        let mut h = fixture(board);
        h.set_size(egui::vec2(1400., 1100.));
        h.run();
        let before = document(&h);
        let canvas = h.get_by_label(if board { "PCB canvas" } else { "Schematic canvas" }).rect();
        let start = h.get_by_label("Move Browser").rect().center();
        let target = egui::pos2(canvas.right() - 175., canvas.bottom() - 160.);
        h.drag_at(start);
        h.run();
        h.hover_at(target);
        h.run();
        h.drop_at(target);
        h.run();
        let saved = SavedPanels::capture(&h.state().views.active.panels);
        let restored = saved.restore();
        assert_eq!(restored[BROWSER].position(), Position::Right);
        assert!(restored[BROWSER].saved_state().dock_index > restored[FILTERS].saved_state().dock_index);
        let filters = card_rect(&h, "Move Selection filters");
        let browser = card_rect(&h, "Move Browser");
        assert!((browser.top() - filters.bottom() - 12.).abs() < 1., "{filters:?} {browser:?}");
        assert!(canvas.contains_rect(browser));
        assert_eq!(document(&h), before);
    }
}

/// Flush edges should dock even with the pointer over the title. Changing the order
/// must survive arrangement restoration without altering the selection or board data.
#[test]
fn right_edge_drop_orders_properties_and_filters_by_pointer_height() {
    use crate::workspace_panels::SavedPanels;
    let mut h = fixture(true);
    h.set_size(egui::vec2(1600., 1300.));
    h.run();
    let before = document(&h);
    let canvas = h.get_by_label("PCB canvas").rect();
    for (label, top, bottom) in
        [("Move Properties", "Move Selection filters", "Move Properties"), ("Move Selection filters", "Move Properties", "Move Selection filters")]
    {
        let start = h.get_by_label(label).rect().center();
        let target = egui::pos2(canvas.right() - 175., canvas.bottom() - 150.);
        h.drag_at(start);
        h.run();
        h.hover_at(target);
        h.run();
        h.drop_at(target);
        h.run();
        let restored = SavedPanels::capture(&h.state().views.active.panels).restore();
        assert_eq!(restored[PROPERTIES].position(), Position::Right);
        assert_eq!(restored[FILTERS].position(), Position::Right);
        h.state_mut().views.active.panels = restored;
        h.run();
        let first = card_rect(&h, top);
        let last = card_rect(&h, bottom);
        assert!(last.top() >= first.bottom() && last.top() - first.bottom() < 28., "{top} {first:?} {bottom} {last:?}");
        assert_eq!(document(&h), before);
    }
}

#[test]
fn browser_can_dock_between_filters_and_layers_on_the_left() {
    use crate::workspace_panels::{BROWSER, SavedPanels};
    let mut h = fixture(true);
    h.set_size(egui::vec2(1600., 1450.));
    h.state_mut().views.active.panels[BROWSER].set_position(Position::Floating, Some([550., 80.]));
    h.run();
    let before = document(&h);
    let canvas = h.get_by_label("PCB canvas").rect();
    for label in ["Move Selection filters", "Move Browser"] {
        let y = if label == "Move Browser" {
            (card_rect(&h, "Move Selection filters").bottom() + card_rect(&h, "Move Layers").top()) * 0.5
        } else {
            canvas.top() + 40.
        };
        let start = h.get_by_label(label).rect().center();
        let target = egui::pos2(canvas.left() + 85., y);
        h.drag_at(start);
        h.run();
        h.hover_at(target);
        h.run();
        h.drop_at(target);
        h.run();
    }
    let restored = SavedPanels::capture(&h.state().views.active.panels).restore();
    assert_eq!(restored[BROWSER].position(), Position::Left);
    h.state_mut().views.active.panels = restored;
    h.run();
    let filters = card_rect(&h, "Move Selection filters");
    let browser = card_rect(&h, "Move Browser");
    let layers = card_rect(&h, "Move Layers");
    assert!(filters.bottom() < browser.top() && browser.bottom() < layers.top(), "{filters:?} {browser:?} {layers:?}");
    assert_eq!(document(&h), before);
}

#[test]
fn floating_filters_clear_reserved_drc_controls() {
    let mut h = fixture(true);
    h.state_mut().views.active.board.drc.open = true;
    h.state_mut().views.active.panels[FILTERS].set_position(Position::Floating, Some([400., 100.]));
    h.run();
    let drc = card_rect(&h, "Collapse DRC");
    let start = h.get_by_label("Move Selection filters").rect().center();
    let target = egui::pos2(drc.left() - 30., drc.top() + 36.);
    h.drag_at(start);
    h.run();
    h.hover_at(target);
    h.run();
    assert!(card_rect(&h, "Move Selection filters").intersects(drc));
    h.drop_at(target);
    h.run();
    assert_eq!(h.state().views.active.panels[FILTERS].position(), Position::Floating);
    assert!(!card_rect(&h, "Move Selection filters").intersects(card_rect(&h, "Collapse DRC")));
}

#[test]
fn docked_router_settings_keeps_drag_until_release() {
    use crate::workspace_panels::ROUTER;
    let mut h = fixture(true);
    h.set_size(egui::vec2(1600., 1200.));
    h.state_mut().views.active.board.router_settings_open = true;
    h.state_mut().views.active.panels[ROUTER].set_position(Position::Right, None);
    h.run();
    let start = h.get_by_label("Move Router Settings").rect().center();
    let target = h.get_by_label("PCB canvas").rect().center();
    h.drag_at(start);
    h.run();
    for point in [target - egui::vec2(50., 40.), target] {
        h.hover_at(point);
        h.run();
        let panel = &h.state().views.active.panels[ROUTER];
        assert!(panel.is_dragging());
        assert_eq!(panel.position(), Position::Floating);
        assert_eq!(panel.saved_state().position, Position::Right);
    }
    h.drop_at(target);
    h.run();
    let panel = &h.state().views.active.panels[ROUTER];
    assert!(!panel.is_dragging());
    assert_eq!(panel.saved_state().position, Position::Floating);
    assert!(panel.saved_state().at.is_some());
}

#[test]
fn canvas_navigation_bar_sits_above_lower_drc_strip() {
    let mut h = fixture(true);
    h.set_size(egui::vec2(660., 760.));
    let app = h.state_mut();
    app.browser.open = false;
    app.properties_open = false;
    app.views.active.board.properties_panel_hidden = true;
    app.views.active.filters_open = false;
    app.views.active.panels[LAYERS].set_position(Position::Floating, Some([20., 20.]));
    app.views.active.board.drc.open = true;
    h.run();
    let canvas = h.state().views.active.board.drc.canvas;
    assert!(h.state().views.active.board.drc.lower_strip(canvas).is_some(), "{canvas:?}");
    let drc = h.state().views.active.board.drc.rect;
    assert!(drc.is_positive(), "{drc:?}");
    let zoom = h.get_by_label("Zoom in (PCB canvas)").rect();
    assert!(zoom.bottom() <= drc.top() + 1., "canvas navigation bar {zoom:?} must sit above lower DRC strip {drc:?}");
}
