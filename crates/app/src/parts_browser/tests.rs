use super::*;
use crate::{
    PcbApp,
    tests::{click, same_frame_click},
};
use egui::{Key, Modifiers};
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;

#[cfg(not(target_arch = "wasm32"))]
mod catalog_collection;
#[cfg(not(target_arch = "wasm32"))]
mod catalog_query;

/// Open the real chooser in explicit one-shot mode for independent catalog interaction cases.
fn editor(width: f32) -> egui_kittest::Harness<'static, PcbApp> {
    let mut app = PcbApp::default();
    app.parts.set_repeat(false);
    app.run("project.new", &json!({}));
    let mut h = egui_kittest::Harness::builder()
        .with_size(egui::vec2(width, 800.))
        .with_max_steps(40)
        .build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    h.run();
    h.key_press(Key::A);
    h.run();
    h
}

/// The default catalog is a large form with library navigation and preview, rather than a
/// small dock. Confirming starts a placement preview and leaves the full canvas unchanged.
#[test]
fn large_catalog_selects_libraries_and_confirms_before_placement() {
    let mut h = editor(1400.);
    let before = h.state().session.inspect();
    let canvas = h.get_by_label("Schematic canvas").rect();
    h.get_by_label("Basic components");
    h.get_by_label("All libraries");
    for label in ["Small", "Medium", "Large", "List"] {
        assert!(h.query_by_label(label).is_none());
    }
    let close = h.get_by_label("Close Parts Catalog").rect();
    let place = h.get_by_label("Place").rect();
    assert!(close.right() - place.left() < 400.);
    assert!(close.top() + 300. < place.bottom());
    click(&mut h, "Basic components");
    click(&mut h, "Capacitor");
    assert_eq!(h.state().session.inspect(), before);
    assert!(h.state().views.active.schematic.tool.is_none());
    click(&mut h, "Place");
    assert!(!h.state().parts.open);
    assert_eq!(h.get_by_label("Schematic canvas").rect(), canvas);
    click(&mut h, "Schematic canvas");
    assert_eq!(h.state().session.project().unwrap().symbols()[0].definition.id, "capacitor");
}

/// Searches and library filters constrain current definitions; Escape cancels the chooser
/// while leaving its query available when A reopens it.
#[test]
fn catalog_search_scope_and_escape_preserve_document() {
    let mut h = editor(1400.);
    let before = h.state().session.inspect();
    h.get_by_label("Search parts").type_text("cap");
    h.run();
    h.get_by_label("Capacitor");
    assert!(h.query_by_label("Resistor").is_none());
    h.key_press(Key::Escape);
    h.run();
    assert!(!h.state().parts.open);
    assert_eq!(h.state().session.inspect(), before);
    h.key_press(Key::A);
    h.run();
    assert_eq!(h.get_by_label("Search parts").value().as_deref(), Some("cap"));
    h.key_press(Key::Enter);
    h.run();
    assert!(!h.state().parts.open);
    assert!(matches!(h.state().views.active.schematic.tool, Some(crate::Tool::PlaceSymbol { .. })));
}

/// P selects the power collection in the same catalog, and a selected supply has an original
/// graphical preview and editable net name without the former Type/Preset property menu.
#[test]
fn power_uses_catalog_and_custom_net_names() {
    let mut h = editor(1400.);
    click(&mut h, "Cancel");
    h.key_press(Key::P);
    h.run();
    assert_eq!(h.state().parts.collection, Collection::Library("power".into()));
    assert!(h.query_by_label("Type").is_none());
    assert!(h.query_by_label("Preset").is_none());
    click(&mut h, "+3V3");
    assert_eq!(h.get_by_label("Value").value().as_deref(), Some("+3V3"));
    h.get_by_label("Value").click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.key_press(Key::Backspace);
    h.run();
    assert!(h.get_by_label("Place").accesskit_node().is_disabled());
    h.key_press(Key::Enter);
    h.run();
    assert!(h.state().parts.open);
    assert!(h.state().views.active.schematic.tool.is_none());
    h.get_by_label("Value").click();
    h.get_by_label("Value").type_text("+3V3_ANALOG");
    h.run();
    click(&mut h, "Place");
    assert!(matches!(h.state().views.active.schematic.tool,Some(crate::Tool::PlaceSymbol{ref value,..}) if value=="+3V3_ANALOG"));
}

/// The flat-bar VCC is a distinct catalog choice but still names the VCC electrical net.
/// Both catalog presentations preserve its style/name through placement, editing and reopen.
#[test]
fn flat_bar_vcc_is_an_additional_power_choice() {
    use pcbcraft_engine::persistence::{decode_documents, encode_documents};
    for (width, compact) in [(1400., false), (700., false), (1400., true)] {
        let mut h = editor(width);
        click(&mut h, "Cancel");
        if compact {
            h.state_mut().parts.mode = Mode::Compact;
        }
        h.key_press(Key::P);
        h.run();
        let before = h.state().session.inspect();
        h.get_by_label("VCC (bar)").scroll_to_me();
        h.run();
        click(&mut h, "VCC (bar)");
        assert_eq!(h.get_by_label("Value").value().as_deref(), Some("VCC"), "width={width}, compact={compact}");
        assert_eq!(h.state().parts.selected, Some(super::Key::Symbol("power".into(), "vcc-bar".into(), 1)));
        h.get_by_label("VCC").scroll_to_me();
        h.run();
        click(&mut h, "VCC");
        assert_eq!(h.state().parts.selected, Some(super::Key::Symbol("power".into(), "vcc".into(), 1)));
        h.get_by_label("VCC (bar)").scroll_to_me();
        h.run();
        click(&mut h, "VCC (bar)");
        assert_eq!(h.state().session.inspect(), before);
        click(&mut h, "Place");
        assert!(
            matches!(&h.state().views.active.schematic.tool,Some(crate::Tool::PlaceSymbol {definition,value,..}) if definition.id=="vcc-bar" && value=="VCC")
        );
        h.get_by_label("Schematic canvas").click();
        h.run();
        let project = h.state().session.project().unwrap();
        assert_eq!((&*project.symbols()[0].definition.id, project.component(&project.symbols()[0]).unwrap().value()), ("vcc-bar", "VCC"));
        let documents = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        assert_eq!(encode_documents(decode_documents(&documents).unwrap()).unwrap(), documents);
        let ctx = h.ctx.clone();
        h.state_mut().parts.close(&ctx);
        h.run();
        h.key_press(Key::E);
        h.run();
        assert!(matches!(h.state().dialog, crate::Dialog::EditFields(_)));
        assert_eq!(h.get_by_label("Value").value().as_deref(), Some("VCC"));
        h.get_by_label("Value").click();
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.get_by_label("Value").type_text("VCC_ANALOG");
        h.run();
        click(&mut h, "OK");
        let project = h.state().session.project().unwrap();
        assert_eq!(project.component(&project.symbols()[0]).unwrap().value(), "VCC_ANALOG");
        click(&mut h, "Undo");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), documents);
    }
}

/// Compact hosts keep library selection and both result/preview pages inside the form.
/// Neither a closed chooser nor its legacy arrangement data reserves canvas space.
#[test]
fn compact_catalog_keeps_controls_reachable() {
    for width in [420., 700.] {
        let mut h = editor(width);
        let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 800.));
        assert!(viewport.contains_rect(h.get_by_label("Close Parts Catalog").rect()));
        assert!(viewport.contains_rect(h.get_by_label("Place").rect()));
        h.get_by_label("Library");
        click(&mut h, "Cancel");
        assert!(!h.state().parts.rect().is_positive());
    }
}

/// A project edit while the catalog is open invalidates the captured placement authority.
#[test]
fn changed_project_cannot_receive_stale_catalog_choice() {
    let mut h = editor(1400.);
    let revision = h.state().session.revision();
    h.state_mut().session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":revision})).unwrap();
    h.run();
    click(&mut h, "Place");
    assert!(!h.state().parts.open);
    assert!(h.state().views.active.schematic.tool.is_none());
    assert_eq!(h.state().session.project().unwrap().symbols().len(), 1);
}

/// Library management stays available when a search has no matches and placement is disabled.
#[test]
fn catalog_reaches_existing_library_manager() {
    let mut h = editor(1400.);
    h.get_by_label("Search parts").type_text("missing-catalog-item");
    h.run();
    assert!(h.get_by_label("Place").accesskit_node().is_disabled());
    click(&mut h, "Manage libraries…");
    assert!(!h.state().parts.open);
    assert_eq!(h.state().workspace_key(), "library");
    h.get_by_label("Built-in");
}

/// Catalog selection does not use display text as identity, and source filters use library IDs.
#[test]
fn library_search_preserves_native_identity() {
    assert_eq!(matches_sources("CAP", &library::sources::Catalog::bundled())[0].id, "capacitor");
    assert!(matches_sources("zzz", &library::sources::Catalog::bundled()).is_empty());
    assert_eq!(matches_sources("j", &library::sources::Catalog::bundled()).len(), 6);
    let catalog = library::sources::Catalog::bundled();
    assert_eq!(entries("", &catalog).iter().filter(|e| e.in_collection(&Collection::Library("power".into()))).count(), 11);
}

/// Registered libraries appear as selectable collections. If a chosen source is removed,
/// Place becomes unavailable rather than silently substituting the first remaining part.
#[test]
fn loaded_library_filters_and_removed_selection_do_not_alias_starter_parts() {
    for (width, compact) in [(1400., false), (700., false), (1400., true)] {
        let mut h = editor(width);
        click(&mut h, "Cancel");
        let documents: library::sources::Documents = [
            ("library.json".into(), include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-library/library.json")).into()),
            (
                "symbols/resistor.json".into(),
                include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/native-library/symbols/resistor.json")).into(),
            ),
        ]
        .into_iter()
        .collect();
        h.state_mut().session.install_library_source("workshop", Arc::new(library::sources::NativeSource::load(&documents).unwrap())).unwrap();
        h.key_press(Key::A);
        h.run();
        if compact {
            click(&mut h, "Dock Parts Catalog");
        }
        if width < 900. || compact {
            click(&mut h, "Library");
        }
        click(&mut h, "Workshop demo");
        h.get_by_label("Workshop resistor");
        assert!(h.query_by_label("Resistor").is_none());
        assert!(matches!(h.state().parts.selected,Some(super::Key::Symbol(ref library,_,_)) if library=="workshop"));
        h.state_mut().session.apply(library::sources::REMOVE, &json!({"source":"workshop"})).unwrap();
        h.run();
        assert!(h.get_by_label("Place").accesskit_node().is_disabled());
        assert!(h.state().session.project().unwrap().symbols().is_empty());
        assert_eq!(h.state().parts.collection, Collection::Library("workshop".into()));
        h.key_press(Key::Enter);
        h.run();
        assert!(h.state().parts.open);
    }
}

/// Dock/expand share one browsing state, and a fresh compact catalog starts beneath Browser.
#[test]
fn switching_forms_keeps_library_query_selection_and_dock_position() {
    let mut h = editor(1400.);
    click(&mut h, "Basic components");
    click(&mut h, "Search parts");
    h.get_by_label("Search parts").type_text("cap");
    h.run();
    let selected = h.state().parts.selected.clone();
    let before = h.state().session.inspect();
    let canvas = h.get_by_label("Schematic canvas").rect();
    click(&mut h, "Dock Parts Catalog");
    assert!(!h.state().parts.is_modal());
    assert_eq!(h.get_by_label("Search parts").value().as_deref(), Some("cap"));
    assert_eq!(h.state().parts.selected, selected);
    let card = h.state().parts.rect();
    let browser = h.state().browser.rect();
    assert!(card.top() >= browser.bottom());
    assert!((card.left() - browser.left()).abs() < 2.);
    assert_eq!(h.get_by_label("Schematic canvas").rect(), canvas);
    let position = h.state().parts.panel.saved_state();
    click(&mut h, "Expand Parts Catalog");
    assert!(h.state().parts.is_modal());
    h.get_by_label("Preview Capacitor");
    assert_eq!(h.state().parts.collection, Collection::Library("basic-components".into()));
    assert_eq!(h.state().parts.selected, selected);
    assert_eq!(h.get_by_label("Search parts").value().as_deref(), Some("cap"));
    click(&mut h, "Dock Parts Catalog");
    assert_eq!(h.state().parts.panel.saved_state(), position);
    assert_eq!(h.state().session.inspect(), before);
    click(&mut h, "Parts Catalog position");
    click(&mut h, "Float");
    let floating = h.state().parts.panel.saved_state();
    click(&mut h, "Expand Parts Catalog");
    click(&mut h, "Dock Parts Catalog");
    assert_eq!(h.state().parts.panel.saved_state(), floating);
    click(&mut h, "Close Parts Catalog");
    h.key_press(Key::A);
    h.run();
    assert_eq!(h.state().parts.mode, Mode::Compact);
    assert_eq!(h.state().parts.panel.saved_state(), floating);
}

/// Compact browsing leaves the canvas usable, remains open after Place, and yields search
/// focus on Escape before ordinary canvas shortcuts consume keys.
#[test]
fn compact_placement_and_keyboard_focus_leave_the_catalog_open() {
    let mut h = editor(1400.);
    click(&mut h, "Dock Parts Catalog");
    h.get_by_label("Capacitor").scroll_to_me();
    h.run();
    click(&mut h, "Capacitor");
    click(&mut h, "Place");
    assert!(h.state().parts.open);
    assert!(matches!(h.state().views.active.schematic.tool, Some(crate::Tool::PlaceSymbol { .. })));
    click(&mut h, "Schematic canvas");
    assert_eq!(h.state().session.project().unwrap().symbols()[0].definition.id, "capacitor");
    assert!(h.state().parts.open);
    h.key_press(Key::Escape);
    h.run();
    h.key_press(Key::A);
    h.run();
    h.key_press(Key::Escape);
    h.run();
    assert!(h.state().parts.open);
    h.key_press(Key::W);
    h.run();
    assert!(matches!(h.state().views.active.schematic.tool, Some(crate::Tool::Wire { .. })));
}

/// The compact catalog follows the shared Panel style: its docked card meets the canvas edge
/// without changing its saved side, contents or the project.
#[test]
fn compact_catalog_follows_panel_style() {
    let mut h = editor(1400.);
    click(&mut h, "Dock Parts Catalog");
    let before = h.state().session.inspect();
    let placement = h.state().parts.panel.saved_state();
    let floating = h.get_by_label("Move Parts Catalog").rect();
    h.state_mut().preferences.panel_style = pcbcraft_chrome::workspace::PanelStyle::Compact;
    h.run();
    let compact = h.get_by_label("Move Parts Catalog").rect();
    assert!((compact.left() - floating.left()).abs() > 8.0, "the card should move to the edge: {floating:?} {compact:?}");
    assert!((compact.top() - floating.top()).abs() > 8.0, "the floating gap should disappear: {floating:?} {compact:?}");
    assert_eq!(h.state().parts.panel.saved_state(), placement);
    assert_eq!(h.state().session.inspect(), before);
}

/// Supply selection and custom names survive both presentation switches and compact placement.
#[test]
fn power_name_survives_round_trip_and_compact_placement() {
    let mut h = editor(1400.);
    click(&mut h, "Cancel");
    h.key_press(Key::P);
    h.run();
    click(&mut h, "+3V3");
    click(&mut h, "Value");
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.get_by_label("Value").type_text("V_ANALOG");
    h.run();
    click(&mut h, "Dock Parts Catalog");
    assert_eq!(h.get_by_label("Value").value().as_deref(), Some("V_ANALOG"));
    assert!(h.state().parts.rect().contains_rect(h.get_by_label("+3V3").rect()));
    click(&mut h, "Expand Parts Catalog");
    h.get_by_label("Preview +3V3");
    assert_eq!(h.get_by_label("Value").value().as_deref(), Some("V_ANALOG"));
    click(&mut h, "Dock Parts Catalog");
    click(&mut h, "Place");
    assert!(h.state().parts.open);
    assert!(matches!(h.state().views.active.schematic.tool, Some(crate::Tool::PlaceSymbol{ref value,..}) if value=="V_ANALOG"));
}

/// Compact visibility/position persist; the previous arrangement vocabulary remains readable
/// and an expanded modal never reopens from saved presentation data.
#[test]
fn compact_state_restores_without_restoring_modal_or_input_authority() {
    let mut h = editor(1400.);
    let expanded = h.state().parts.saved_state();
    assert!(!PartsBrowser::from_state(&expanded).open);
    let mut previous = serde_json::to_value(&expanded).unwrap();
    previous.as_object_mut().unwrap().remove("mode");
    previous.as_object_mut().unwrap().remove("repeat");
    let previous: PartsState = serde_json::from_value(previous).unwrap();
    assert!(!PartsBrowser::from_state(&previous).open);
    assert!(PartsBrowser::from_state(&previous).repeats());
    click(&mut h, "Dock Parts Catalog");
    let saved = h.state().parts.saved_state();
    let restored = PartsBrowser::from_state(&saved);
    assert!(restored.open);
    assert_eq!(restored.mode, Mode::Compact);
    assert_eq!(restored.panel.saved_state(), saved.panel);
    assert!(restored.source.is_none());
    assert!(restored.focus_ids.is_empty());
}

/// Live commands use the GUI mode handler and validate addresses/modes before changing anything.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn catalog_mode_command_matches_gui_and_rejects_invalid_modes_atomically() {
    let mut h = editor(1400.);
    let ctx = h.ctx.clone();
    let before = h.state().session.inspect();
    h.state_mut().run_window_command(&ctx, "window.set_catalog_mode", &json!({"window":0,"mode":"compact"})).unwrap();
    h.run();
    h.get_by_label("Expand Parts Catalog");
    assert_eq!(crate::window_commands::inspect_editor(h.state())["windows"][0]["catalog_mode"], "compact");
    let saved = h.state().parts.saved_state();
    for params in [json!({"window":0,"mode":"tiny"}), json!({"window":999,"mode":"expanded"}), json!({"window":0})] {
        assert!(h.state_mut().run_window_command(&ctx, "window.set_catalog_mode", &params).is_err());
        assert_eq!(h.state().parts.saved_state(), saved);
    }
    h.state_mut().run_window_command(&ctx, "window.set_catalog_mode", &json!({"window":0,"mode":"expanded"})).unwrap();
    h.run();
    h.get_by_label("Dock Parts Catalog");
    assert_eq!(h.state().session.inspect(), before);
}

/// Compact drags keep their dock open and commit once; an intervening edit invalidates only
/// that captured drag and cannot be overwritten by a later pointer release.
#[test]
fn compact_drags_place_once_and_reject_intervening_edits() {
    for stale in [false, true] {
        let mut h = editor(1400.);
        click(&mut h, "Dock Parts Catalog");
        h.get_by_label("Capacitor").scroll_to_me();
        h.run();
        let from = h.get_by_label("Capacitor").rect().center();
        let to = h.get_by_label("Schematic canvas").rect().center() + egui::vec2(100., 0.);
        h.drag_at(from);
        h.run();
        h.hover_at(from + egui::vec2(8., 0.));
        h.run();
        h.hover_at(to);
        h.run();
        if stale {
            let rev = h.state().session.revision();
            h.state_mut().session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":rev})).unwrap();
            h.run();
        }
        let revision = h.state().session.revision();
        h.drop_at(to);
        h.run();
        assert!(h.state().parts.open);
        assert_eq!(h.state().session.revision(), revision + u64::from(!stale));
        assert_eq!(h.state().session.project().unwrap().symbols().len(), 1);
        assert_eq!(h.state().session.project().unwrap().symbols()[0].definition.id, if stale { "resistor" } else { "capacitor" });
    }
}

/// Power tiles share component dragging in both catalog presentations. A drop commits one
/// marker at the snapped pointer, retains its custom name/style and arms repeat with a fresh ID.
#[test]
fn power_catalog_drags_preview_place_and_repeat_in_both_presentations() {
    for compact in [false, true] {
        for (tile, name, style) in [("GND", "GND", "gnd"), ("VCC (bar)", "VCC_ANALOG", "vcc-bar")] {
            let mut h = editor(1400.);
            h.state_mut().browser.open = false;
            h.run();
            click(&mut h, "Cancel");
            h.key_press(Key::P);
            h.run();
            if compact {
                click(&mut h, "Dock Parts Catalog");
            }
            h.get_by_label(tile).scroll_to_me();
            h.run();
            click(&mut h, tile);
            if name != "GND" {
                h.get_by_label("Value").click();
                h.run();
                h.key_press_modifiers(Modifiers::COMMAND, Key::A);
                h.get_by_label("Value").type_text(name);
                h.run();
            }
            click(&mut h, "Repeat placement");
            let before = h.state().session.snapshot().unwrap();
            let from = h.get_by_label(tile).rect().center();
            let to = h.get_by_label("Schematic canvas").rect().center() + egui::vec2(150., 60.);
            h.drag_at(from);
            h.run();
            h.hover_at(from + egui::vec2(8., 0.));
            h.run();
            assert!(egui::DragAndDrop::payload::<crate::PartDrag>(&h.ctx).is_some(), "power drag starts: compact={compact} tile={tile}");
            h.hover_at(to);
            h.run();
            assert_eq!(h.state().parts.open, compact);
            assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
            let drag = egui::DragAndDrop::payload::<crate::PartDrag>(&h.ctx).expect("power payload follows the pointer onto the canvas");
            assert!(matches!(&drag.placement, Placement { definition,value, .. } if value == name && definition.id == style));
            let canvas = h.get_by_label("Schematic canvas").rect();
            let point = h.state().views.active.camera.snap(to, canvas);
            h.drop_at(to);
            h.run();
            assert_eq!(h.state().session.revision(), drag.source.revision + 1);
            let project = h.state().session.project().unwrap();
            let symbol = project.symbols()[0].clone();
            assert_eq!((symbol.position, project.component(&symbol).unwrap().value(), symbol.definition.id.as_str()), (point, name, style));
            assert!(matches!(&h.state().views.active.schematic.tool, Some(crate::Tool::PlaceSymbol { .. })));
            crate::tests::click_canvas_at(&mut h, to + egui::vec2(100., 60.));
            let after = h.state().session.snapshot().unwrap();
            assert_eq!(after.symbols().len(), 2);
            assert_ne!(after.symbols()[0].id(), after.symbols()[1].id());
            assert!(after.net_labels().is_empty());
            h.key_press(Key::Escape);
            h.run();
            click(&mut h, "Undo");
            assert_eq!(h.state().session.project().unwrap().symbols().len(), 1);
            click(&mut h, "Undo");
            crate::tests::assert_same_content(&before, &h.state().session.snapshot().unwrap());
            click(&mut h, "Redo");
            click(&mut h, "Redo");
            crate::tests::assert_same_content(&after, &h.state().session.snapshot().unwrap());
        }
    }
}

/// Dragging another supply uses that tile's own default name. One-shot, invalid names,
/// stale revisions, Escape and release over the catalog never create unintended markers.
#[test]
fn power_drags_use_their_own_names_and_reject_invalid_or_cancelled_drops() {
    for mode in ["place", "invalid", "stale", "escape", "panel"] {
        let mut h = editor(1400.);
        h.state_mut().browser.open = false;
        h.run();
        click(&mut h, "Cancel");
        h.key_press(Key::P);
        h.run();
        click(&mut h, "Dock Parts Catalog");
        if mode == "invalid" {
            click(&mut h, "+3V3");
            h.get_by_label("Value").click();
            h.run();
            h.key_press_modifiers(Modifiers::COMMAND, Key::A);
            h.key_press(Key::Backspace);
            h.run();
        }
        let from = h.get_by_label("+3V3").rect().center();
        let to = h.get_by_label("Schematic canvas").rect().center() + egui::vec2(150., 60.);
        h.drag_at(from);
        h.run();
        h.hover_at(from + egui::vec2(8., 0.));
        h.run();
        h.hover_at(to);
        h.run();
        if mode == "stale" {
            h.state_mut().run("project.rename", &json!({"name":"Intervening"}));
            h.run();
        } else if mode == "escape" {
            h.key_press(Key::Escape);
            h.run();
        }
        let before = h.state().session.snapshot().unwrap();
        let revision = h.state().session.revision();
        h.drop_at(if mode == "panel" { from } else { to });
        h.run();
        let placed = mode == "place";
        assert_eq!(h.state().session.revision(), revision + u64::from(placed), "{mode}");
        assert!(h.state().views.active.schematic.tool.is_none(), "{mode}");
        if placed {
            assert_eq!(h.state().session.project().unwrap().components().next().unwrap().value(), "+3V3");
        } else {
            assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()), "{mode}");
        }
    }
}

/// Compact controls remain reachable as their dock follows the host, and floating a card
/// does not lose its dock/expand controls when the viewport shrinks.
#[test]
fn compact_docks_and_floats_stay_reachable_on_resize() {
    let mut h = editor(1400.);
    click(&mut h, "Dock Parts Catalog");
    for width in [700., 420., 1400.] {
        h.set_size(egui::vec2(width, 800.));
        h.run();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 800.));
        for label in ["Expand Parts Catalog", "Close Parts Catalog", "Place", "Library"] {
            assert!(screen.contains_rect(h.get_by_label(label).rect()), "{label} at width {width}");
        }
        assert!(h.state().parts.rect().intersect(h.state().browser.rect()).area() <= 0.);
    }
    click(&mut h, "Parts Catalog position");
    click(&mut h, "Float");
    h.set_size(egui::vec2(420., 800.));
    h.run();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(420., 800.));
    assert!(screen.contains_rect(h.get_by_label("Expand Parts Catalog").rect()));
}

/// The explicit Repeat placement choice is shared across forms and persisted as presentation.
/// Once clears its tool after one placement; Repeat refreshes revision and preserves rotation.
#[test]
fn repeat_choice_is_shared_and_places_distinct_parts_until_escape() {
    for repeat in [false, true] {
        let mut h = editor(1400.);
        if repeat {
            click(&mut h, "Repeat placement");
        }
        click(&mut h, "Dock Parts Catalog");
        assert_eq!(h.state().parts.repeats(), repeat);
        let saved = h.state().parts.saved_state();
        assert_eq!(PartsBrowser::from_state(&saved).repeats(), repeat);
        click(&mut h, "Expand Parts Catalog");
        click(&mut h, "Capacitor");
        click(&mut h, "Place");
        h.key_press(Key::R);
        h.run();
        let rect = h.get_by_label("Schematic canvas").rect();
        crate::tests::click_canvas_at(&mut h, rect.center());
        assert_eq!(h.state().session.project().unwrap().symbols().len(), 1);
        if repeat {
            assert!(matches!(h.state().views.active.schematic.tool, Some(crate::Tool::PlaceSymbol { turns: 1, .. })));
            crate::tests::click_canvas_at(&mut h, rect.center() + egui::vec2(100., 80.));
            let project = h.state().session.project().unwrap();
            assert_eq!(project.symbols().len(), 2);
            assert_ne!(project.symbols()[0].id(), project.symbols()[1].id());
            assert_ne!(project.symbols()[0].position, project.symbols()[1].position);
            assert!(project.symbols().iter().all(|s| s.turns() == 1));
            h.key_press(Key::Escape);
            h.run();
        }
        assert!(h.state().views.active.schematic.tool.is_none());
        if repeat {
            click(&mut h, "Undo");
            assert_eq!(h.state().session.project().unwrap().symbols().len(), 1);
            click(&mut h, "Redo");
            assert_eq!(h.state().session.project().unwrap().symbols().len(), 2);
        }
        let count = h.state().session.project().unwrap().symbols().len();
        crate::tests::click_canvas_at(&mut h, rect.center() + egui::vec2(180., 80.));
        assert_eq!(h.state().session.project().unwrap().symbols().len(), count);
    }
}

/// New power anchors repeat with fresh IDs and the chosen name; moving an existing anchor
/// and stale placement previews cannot create extra instances.
#[test]
fn repeat_power_uses_fresh_ids_and_stops_after_intervening_edits() {
    let mut h = editor(1400.);
    click(&mut h, "Repeat placement");
    click(&mut h, "Cancel");
    h.key_press(Key::P);
    h.run();
    h.get_by_label("GND").scroll_to_me();
    h.run();
    click(&mut h, "GND");
    click(&mut h, "Place");
    h.key_press(Key::R);
    h.run();
    let center = h.get_by_label("Schematic canvas").rect().center();
    for offset in [egui::vec2(0., 0.), egui::vec2(100., 60.)] {
        crate::tests::click_canvas_at(&mut h, center + offset);
    }
    let project = h.state().session.project().unwrap();
    assert_eq!(project.symbols().len(), 2);
    assert_ne!(project.symbols()[0].id(), project.symbols()[1].id());
    assert!(project.symbols().iter().all(|s| project.component(s).unwrap().value() == "GND" && s.turns() == 1));
    h.state_mut().run("project.rename", &json!({"name":"Intervening"}));
    h.run();
    let revision = h.state().session.revision();
    crate::tests::click_canvas_at(&mut h, center + egui::vec2(200., 100.));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().session.project().unwrap().symbols().len(), 2);
    assert!(h.state().views.active.schematic.tool.is_none());
}

/// The same live panel command can close the expanded catalog it opened, while engineering
/// commands remain refused by name and the shared project data/history remain untouched.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn live_panel_commands_open_and_close_modal_catalog_without_switching_modes() {
    use crate::live_control::LiveEditor;
    use pcbcraft_mcp::live::call_editor;
    let mut h = editor(1400.);
    click(&mut h, "Cancel");
    let ctx = h.ctx.clone();
    let before = h.state().session.inspect();
    for open in [true, false] {
        let result = call_editor(
            &mut LiveEditor { app: h.state_mut(), ctx: &ctx },
            &json!({"method":"engine.execute","params":{"command":"window.set_panel","params":{"window":0,"panel":"parts","open":open}}}),
        );
        assert!(result.is_ok(), "{result:?}");
        h.run();
        assert_eq!(h.state().parts.is_modal(), open);
        if open {
            let revision = h.state().session.revision();
            let refused = call_editor(
                &mut LiveEditor { app: h.state_mut(), ctx: &ctx },
                &json!({"method":"engine.execute","params":{"command":pcbcraft_engine::PLACE_RESISTOR,"params":{"x_nm":0,"y_nm":0,"expected_revision":revision}}}),
            );
            assert!(format!("{refused:?}").contains("Parts Catalog"));
        }
        assert_eq!(h.state().session.inspect(), before);
    }
}

/// Loading an equivalent bundled folder retains one library filter and one row per identity.
#[test]
fn equivalent_source_registrations_do_not_duplicate_catalog_libraries() {
    let mut h = editor(1400.);
    let catalog = h.state().session.libraries();
    let library_count = collections(&catalog.inspect()).len();
    let entry_count = entries("", catalog).len();
    let (_, docs) = library::bundled_documents().find(|(id, _)| *id == "basic-components").unwrap();
    h.state_mut().session.execute(library::sources::LOAD, &json!({"source":"folder-copy","documents":docs})).unwrap();
    h.run();
    assert_eq!(collections(&h.state().session.libraries().inspect()).len(), library_count);
    assert_eq!(entries("", h.state().session.libraries()).len(), entry_count);
    h.get_by_label("Basic components");
    click(&mut h, "Basic components");
    h.get_by_label("Capacitor");
}

/// A fresh session can place the voltage source from the default Simulation collection.
#[test]
fn simulation_source_is_in_the_default_symbol_catalog() {
    let mut h = editor(1400.);
    click(&mut h, "Simulation");
    click(&mut h, "Voltage source");
    click(&mut h, "Place");
    click(&mut h, "Schematic canvas");
    let source = &h.state().session.project().unwrap().symbols()[0];
    assert_eq!(source.definition.library, "simulation");
    assert_eq!(source.definition.id, "voltage-source");
}

/// Catalog placement and property edits preserve the central native part/MPN relation through the GUI path.
#[test]
fn native_part_catalog_and_requirements_use_shared_transactions() {
    let mut h = editor(1400.);
    click(&mut h, "Cancel");
    let documents = native_documents();
    h.state_mut().session.execute(library::sources::LOAD, &json!({"source":"native-parts","documents":documents})).unwrap();
    h.key_press(Key::A);
    h.run();
    click(&mut h, "Native Parts Demo");
    click(&mut h, "Generic resistor");
    h.get_by_role_and_label(egui::Role::ComboBox, "Manufacturer part").click();
    h.run();
    click(&mut h, "Illustrative Manufacturer · TEST-R100M-0603");
    assert_eq!(h.state().parts.value, "100 mΩ");
    click(&mut h, "Place");
    click(&mut h, "Schematic canvas");
    let project = h.state().session.project().unwrap();
    let part = project.components().next().unwrap();
    assert!(part.part.as_ref().unwrap().manufacturer.is_some());
    assert_eq!(part.value(), "0.1 Ohm");
    assert_eq!(project.footprint_assignments().len(), 1);
    h.state_mut().begin_footprint_assignment(None);
    h.run();
    assert!(matches!(h.state().dialog, crate::Dialog::NativePart(_)));
    let label = h.get_by_role_and_label(egui::Role::Label, "Manufacturer part").rect().width();
    assert!(label > 72.0, "the label is not cut off at the default column width, {label}");
    h.get_by_role_and_label(egui::Role::ComboBox, "Tolerance").click();
    h.run();
    click(&mut h, "At most");
    h.get_by_role_and_label(egui::Role::TextInput, "Tolerance value").click();
    h.run();
    h.get_by_role_and_label(egui::Role::TextInput, "Tolerance value").type_text("0.005");
    h.run();
    assert_eq!(h.get_by_role_and_label(egui::Role::TextInput, "Tolerance value").value().as_deref(), Some("0.005"));
    click(&mut h, "Apply");
    assert!(matches!(h.state().dialog, crate::Dialog::None), "{:?}", h.state().dialog);
    let selection = h.state().session.project().unwrap().components().next().unwrap().part.as_ref().unwrap();
    assert_eq!(selection.compatibility()["status"], "does_not_meet_requirements");
    assert!(selection.manufacturer.is_some());
    let component = h.state().session.project().unwrap().components().next().unwrap().id();
    h.state_mut().begin_footprint_assignment(Some(component));
    h.run();
    assert!(matches!(h.state().dialog, crate::Dialog::NativePart(_)));
    h.get_by_role_and_label(egui::Role::ComboBox, "Resistance").click();
    h.run();
    click(&mut h, "One of");
    click(&mut h, "Add allowed value");
    for width in [1400., 700., 420.] {
        h.set_size(egui::vec2(width, 1000.));
        h.run();
        h.get_by_role_and_label(egui::Role::Button, "Remove Resistance value 2").scroll_to_me();
        h.run();
        let button = h.get_by_role_and_label(egui::Role::Button, "Remove Resistance value 2").rect();
        let input = h.get_by_role_and_label(egui::Role::TextInput, "Resistance value 2").rect();
        assert!(button.right() <= width && input.right() <= button.left(), "one-of row overflows at {width}: {input:?}, {button:?}");
    }
    h.get_by_role_and_label(egui::Role::Button, "Remove Resistance value 2").click();
    h.run();
    assert!(h.query_by_role_and_label(egui::Role::TextInput, "Resistance value 2").is_none());
    click(&mut h, "Cancel");
}

/// Original part fixtures are shared across catalog identity and native-selection workflows.
/// A dropdown reopened in the part dialog after a click in the dialog opens above it and takes
/// the pick: the Tolerance operator moves from At most to Range.
#[test]
fn a_reopened_tolerance_dropdown_takes_the_new_pick() {
    let mut h = editor(1400.);
    click(&mut h, "Cancel");
    let documents = native_documents();
    h.state_mut().session.execute(library::sources::LOAD, &json!({"source":"native-parts","documents":documents})).unwrap();
    h.key_press(Key::A);
    h.run();
    click(&mut h, "Native Parts Demo");
    click(&mut h, "Generic resistor");
    click(&mut h, "Place");
    click(&mut h, "Schematic canvas");
    h.state_mut().begin_footprint_assignment(None);
    h.run();
    assert!(matches!(h.state().dialog, crate::Dialog::NativePart(_)));
    let tolerance = h.get_by_role_and_label(egui::Role::ComboBox, "Tolerance").rect().center();
    same_frame_click(&mut h, tolerance);
    let at_most = h.get_by_label("At most").rect().center();
    same_frame_click(&mut h, at_most);
    let value = h.get_by_role_and_label(egui::Role::TextInput, "Tolerance value").rect().center();
    same_frame_click(&mut h, value);
    let tolerance = h.get_by_role_and_label(egui::Role::ComboBox, "Tolerance").rect().center();
    same_frame_click(&mut h, tolerance);
    let range = h.get_all_by_label("Range").last().unwrap().rect().center();
    same_frame_click(&mut h, range);
    assert!(matches!(h.state().dialog, crate::Dialog::NativePart(_)), "the pick closed the dialog: {:?}", h.state().dialog);
    assert_eq!(h.get_by_role_and_label(egui::Role::ComboBox, "Tolerance").value().as_deref(), Some("Range"), "the pick was missed");
}

fn native_documents() -> library::sources::Documents {
    [
        ("library.json", include_str!("../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../examples/native-parts/parts/resistor.json")),
        ("manufacturer-parts/test.json", include_str!("../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")),
    ]
    .into_iter()
    .map(|(path, text)| (path.into(), text.into()))
    .collect()
}

/// A deleted typed part retains its formatted value in both the real Browser row
/// and selected-footprint Properties without presentation changing the document.
#[test]
fn retained_part_quantity_is_shared_by_board_properties_and_browser() {
    use pcbcraft_engine::{part_instances::PLACE_PART, persistence::encode_documents};
    let mut h = editor(1400.);
    click(&mut h, "Cancel");
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let mut documents = native_documents();
    let mut part: serde_json::Value = serde_json::from_str(&documents["parts/resistor.json"]).unwrap();
    part["fixed_parameters"] = json!({"pcbcraft:resistance":{"type":"quantity","value":"0.1","unit":"Ohm"}});
    documents.insert("parts/resistor.json".into(), part.to_string());
    h.state_mut().session.execute(library::sources::LOAD, &json!({"source":"native","documents":documents})).unwrap();
    let reference = library::parts::Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let resolved = h.state().session.libraries().resolve_part(&reference).unwrap();
    let digest = library::sources::part_digest(resolved);
    let edit = |h: &mut egui_kittest::Harness<'_, PcbApp>, command: &str, mut params: serde_json::Value| {
        params["expected_revision"] = json!(h.state().session.revision());
        h.state_mut().run(command, &params);
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        h.run();
    };
    edit(
        &mut h,
        PLACE_PART,
        json!({"library":"parts-demo","definition":"resistor","definition_revision":1,
        "definition_digest":digest,"x_nm":0,"y_nm":0}),
    );
    let id = h.state().session.project().unwrap().components().next().unwrap().id();
    edit(&mut h, pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT, json!({"component":id,"x_nm":0,"y_nm":0}));
    edit(&mut h, pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, json!({}));
    let symbol = h.state().session.project().unwrap().symbols()[0].id();
    edit(&mut h, pcbcraft_engine::DELETE_SYMBOL, json!({"symbol":symbol}));
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click(&mut h, "Footprint R1  100 mΩ");
    let snapshot = h.state().session.snapshot().unwrap();
    let saved = encode_documents(snapshot.clone()).unwrap();
    let revision = h.state().session.revision();
    for width in [1400., 900.] {
        h.set_size(egui::vec2(width, 900.));
        h.run();
        h.get_by_label("Footprint R1  100 mΩ");
        assert!(
            h.output().shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text)
            if text.galley.job.text == "100 mΩ")),
            "Properties must show the same SI value as the Browser"
        );
        assert_eq!(h.state().session.revision(), revision);
        assert!(std::sync::Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), saved);
    }
}

/// Equally named parts can share a drawing while keeping distinct visible values and identities.
#[test]
fn native_catalog_disambiguates_parts_sharing_a_symbol() {
    let mut h = editor(1400.);
    click(&mut h, "Cancel");
    let mut documents = native_documents();
    let mut part: serde_json::Value = serde_json::from_str(&documents["parts/resistor.json"]).unwrap();
    part["id"] = json!("fixed-resistor");
    part["fixed_parameters"] = json!({"pcbcraft:resistance":{"type":"quantity","value":"1000","unit":"Ohm"}});
    documents.insert("parts/fixed.json".into(), part.to_string());
    h.state_mut().session.execute(library::sources::LOAD, &json!({"source":"native-parts","documents":documents})).unwrap();
    h.key_press(Key::A);
    h.run();
    click(&mut h, "Native Parts Demo");
    h.get_by_label("Generic resistor · parts-demo/resistor r1");
    h.get_by_label("Generic resistor · parts-demo/fixed-resistor r1");
    assert!(h.output().shapes.iter().any(|shape| matches!(&shape.shape,egui::Shape::Text(text) if text.galley.job.text == "1 kΩ")));
    click(&mut h, "Generic resistor · parts-demo/fixed-resistor r1");
    assert_eq!(h.state().parts.value, "1 kΩ");
    click(&mut h, "Place");
    click(&mut h, "Schematic canvas");
    assert_eq!(h.state().session.project().unwrap().components().next().unwrap().value(), "1000 Ohm");
}

/// Switching from a generic symbol to a native part opens native package selection before assignment.
#[test]
fn assignment_component_browser_routes_native_parts() {
    let mut h = editor(1400.);
    click(&mut h, "Cancel");
    h.state_mut().run(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":1}));
    h.state_mut().session.execute(library::sources::LOAD, &json!({"source":"native-parts","documents":native_documents()})).unwrap();
    h.key_press(Key::A);
    h.run();
    click(&mut h, "Native Parts Demo");
    click(&mut h, "Generic resistor");
    click(&mut h, "Place");
    click(&mut h, "Schematic canvas");
    let reference = h.state().session.project().unwrap().components().find(|part| part.part.is_some()).unwrap().reference().to_owned();
    let value = h.state().session.project().unwrap().components().find(|part| part.part.is_some()).unwrap().value().to_owned();
    h.state_mut().begin_footprint_assignment(None);
    h.run();
    assert!(matches!(h.state().dialog, crate::Dialog::Footprint(_)));
    click(&mut h, &format!("{reference} · {value}"));
    assert!(matches!(h.state().dialog, crate::Dialog::NativePart(_)));
    h.get_by_role_and_label(egui::Role::ComboBox, "Package");
    click(&mut h, "Cancel");
}

/// A refused manufacturer part names each unmet requirement in words, with values formatted as the
/// form shows them, instead of printing the engine's structured findings.
#[test]
fn refused_manufacturer_part_names_unmet_requirements_in_words() {
    let mut h = editor(1400.);
    click(&mut h, "Cancel");
    h.state_mut().session.execute(library::sources::LOAD, &json!({"source":"native-parts","documents":native_documents()})).unwrap();
    h.key_press(Key::A);
    h.run();
    click(&mut h, "Native Parts Demo");
    click(&mut h, "Generic resistor");
    click(&mut h, "Place");
    click(&mut h, "Schematic canvas");
    let before = h.state().session.snapshot().unwrap();
    h.state_mut().begin_footprint_assignment(None);
    h.run();
    assert!(matches!(h.state().dialog, crate::Dialog::NativePart(_)));
    h.get_by_role_and_label(egui::Role::ComboBox, "Resistance").click();
    h.run();
    click(&mut h, "Range");
    for (label, text) in [("Resistance minimum", "4.7k"), ("Resistance maximum", "5.1k")] {
        h.get_by_role_and_label(egui::Role::TextInput, label).click();
        h.run();
        h.get_by_role_and_label(egui::Role::TextInput, label).type_text(text);
        h.run();
    }
    h.get_by_role_and_label(egui::Role::ComboBox, "Manufacturer part").click();
    h.run();
    click(&mut h, "Illustrative Manufacturer · TEST-R100M-0603");
    h.set_size(egui::vec2(1400.0, 440.0));
    h.run();
    click(&mut h, "Apply");
    assert!(matches!(h.state().dialog, crate::Dialog::NativePart(_)));
    if let Some(raw) = h.query_by_label_contains("does_not_meet") {
        panic!("refusal shows structured findings: {:?}", raw.accesskit_node().value());
    }
    let refusal = h.query_by_label_contains("Resistance 100 mΩ does not meet 4.7 kΩ to 5.1 kΩ.").expect("unmet resistance in words");
    assert!(refusal.rect().max.y <= h.get_by_label("Apply").rect().min.y, "refusal hidden at {:?}", refusal.rect());
    h.get_by_role_and_label(egui::Role::ComboBox, "Package").scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::Role::ComboBox, "Package").click();
    h.run();
    click(&mut h, "Unassigned");
    click(&mut h, "Apply");
    assert!(h.query_by_label_contains("Selected package differs from the manufacturer's package.").is_some());
    assert!(std::sync::Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    click(&mut h, "Cancel");
}

/// Original bounded scale fixture shares one symbol across many independent reusable part records.
fn scale_catalog(libraries: usize, parts: usize) -> library::sources::Catalog {
    use library::sources::{Catalog, Documents, NativeSource};
    let mut catalog = Catalog::bundled();
    for index in 0..libraries {
        let id = format!("catalog-scale-{index}");
        let mut docs = Documents::from([
            (
                "library.json".into(),
                json!({"format":"pcbcraft-library/1","id":id,"name":format!("Scale library {index}"),"license":"MIT OR Apache-2.0"}).to_string(),
            ),
            ("symbols/connector.json".into(), include_str!("../../../../libraries/basic-components/symbols/connector.json").into()),
        ]);
        for n in 0..parts {
            docs.insert(format!("parts/part-{n}.json"),json!({"format":"pcbcraft-part/2","library":id,"id":format!("part-{n}"),"revision":1,"name":format!("Synthetic part {n}"),"license":"MIT OR Apache-2.0","source":{"kind":"original","reference":"PCBcraft catalog scale fixture","locator":"Synthetic metadata only"},"symbol":{"library":id,"id":"connector","revision":4},"packages":{}}).to_string());
        }
        catalog.install(&id, Arc::new(NativeSource::load(&docs).unwrap())).unwrap();
    }
    catalog
}
/// Opt-in diagnostic compares idle row retrieval on one fixed 3,200-part source set.
#[test]
#[ignore = "opt-in catalog scale diagnostic"]
fn catalog_scale_probe() {
    let catalog = scale_catalog(16, 200);
    let default_sources = library::sources::Catalog::bundled().inspect().as_array().unwrap().len();
    let mut browser = PartsBrowser::default();
    let mut samples = Vec::new();
    for _ in 0..10 {
        let start = std::time::Instant::now();
        let rows = browser.catalog_results(&catalog);
        assert!(rows.all.len() >= 3200);
        assert_eq!(rows.sources.as_array().unwrap().len(), default_sources + 16);
        samples.push(start.elapsed().as_nanos());
    }
    println!("CATALOG_SCALE_NS={samples:?}");
}

/// Cached rows retain identity between idle frames, invalidate on source changes and stay bounded
/// to virtualized geometry even when twenty libraries contribute twenty thousand parts.
#[test]
fn many_libraries_share_cached_rows_and_search_by_library() {
    let mut catalog = scale_catalog(20, 1000);
    let mut browser = PartsBrowser::default();
    let rows = browser.catalog_results(&catalog);
    assert!(rows.all.len() >= 20_000);
    assert!(Arc::ptr_eq(&rows, &browser.catalog_results(&catalog)));
    let query = browser.query_results(&rows, "catalog-scale-19");
    assert_eq!(query.len(), 1000);
    assert!(Arc::ptr_eq(&query, &browser.query_results(&rows, "catalog-scale-19")));
    catalog.set_builtin_enabled("basic-components", false).unwrap();
    assert!(!Arc::ptr_eq(&rows, &browser.catalog_results(&catalog)));
    let other = scale_catalog(1, 1);
    assert!(browser.catalog_results(&other).all.len() < 100);
}

/// Expanded presentation uses wide-screen space and retains an on-screen footer on compact hosts.
#[test]
fn expanded_catalog_defaults_to_seventy_percent_and_remembers_resizing() {
    for (w, h) in [(1800., 800.), (1000., 800.)] {
        let mut harness = editor(w);
        harness.set_size(egui::vec2(w, h));
        harness.run();
        let cancel = harness.get_by_label("Cancel").rect();
        let search = harness.get_by_label("Search parts").rect();
        let title = harness.get_by_label("Parts Catalog").rect();
        let initial_height = cancel.bottom() - title.top();
        let repeat = harness.get_by_label("Repeat placement").rect();
        assert!((repeat.center().y - cancel.center().y).abs() < 4., "repeat is outside the footer: {repeat:?} {cancel:?}");
        assert!((initial_height / h - 0.7).abs() < 0.08, "{title:?} {cancel:?}");
        assert!(cancel.bottom() <= h, "{cancel:?}");
        // The standard resize corner remains interactive inside the shared modal surface.
        let corner = harness.ctx.read_response(egui::Id::unique("parts_catalog").with("size").with("__resize_corner")).unwrap().rect;
        let from = corner.center();
        harness.drag_at(from);
        harness.hover_at(from + egui::vec2(100., 65.));
        harness.run();
        harness.drop_at(from + egui::vec2(100., 65.));
        harness.run();
        let resized = harness.get_by_label("Cancel").rect();
        assert!(resized.bottom() - harness.get_by_label("Parts Catalog").rect().top() > initial_height + 10., "{from:?} {resized:?}");
        assert!(search.left() < w * 0.3);
        click(&mut harness, "Cancel");
        harness.key_press(Key::A);
        harness.run();
        assert_eq!(harness.get_by_label("Cancel").rect().size(), resized.size());
        let remembered = harness.ctx.read_response(egui::Id::unique("parts_catalog").with("size").with("__resize_corner")).unwrap().rect;
        assert!((remembered.center().y - corner.center().y).abs() > 5.);
        harness.set_size(egui::vec2(w, 650.));
        harness.run();
        assert!(harness.get_by_label("Cancel").rect().bottom() <= 650.);
        harness.set_size(egui::vec2(w, h));
        harness.run();
        click(&mut harness, "Filters…");
        click(&mut harness, "Library preferences…");
        harness.get_by_label("Include Basic components");
        harness.get_by_label("Include Power");
        harness.get_by_label("Include Simulation");
        click(&mut harness, "Cancel");
        assert!(harness.state().parts.open);
    }
}

/// Personal source switches and placement filters apply through Preferences without editing a project.
#[test]
fn library_preferences_apply_cancel_and_filter_catalog_only() {
    let mut h = editor(1400.);
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    click(&mut h, "Filters…");
    click(&mut h, "Library preferences…");
    click(&mut h, "Include Basic components");
    click(&mut h, "Include Simulation");
    click(&mut h, "Cancel");
    assert!(h.state().session.libraries().builtin_enabled("basic-components"));
    assert!(h.state().session.libraries().builtin_enabled("simulation"));
    click(&mut h, "Filters…");
    click(&mut h, "Library preferences…");
    click(&mut h, "Include Simulation");
    click(&mut h, "Use placement filters");
    click(&mut h, "Require manufacturer and MPN");
    click(&mut h, "OK");
    h.run();
    assert!(h.query_by_label("Resistor").is_none());
    h.get_by_label("GND");
    assert!(!h.state().session.libraries().builtin_enabled("simulation"));
    assert!(h.state().session.libraries().latest_symbol("simulation", "voltage-source").is_none());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
    // The setting filters choices; ordinary engine editing retains the flexible schema contract.
    h.state_mut()
        .session
        .apply(pcbcraft_engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":revision}))
        .unwrap();
    let roundtrip = crate::placement_filters::Settings::parse(Some(serde_json::to_string(&h.state().library_preferences).unwrap()));
    assert_eq!(roundtrip, h.state().library_preferences);
}

/// With manufacturer and MPN required, a part search keeps the shared row but Place waits for an
/// eligible orderable choice; an exact MPN search selects that choice and places it.
#[test]
fn required_mpn_filters_search_and_every_placement_capture() {
    let mut h = editor(1400.);
    h.state_mut().session.execute(library::sources::LOAD, &json!({"source":"native-parts","documents":native_documents()})).unwrap();
    h.state_mut().library_preferences.filter = library::filter::Filter { enabled: true, manufacturer: true, footprint: true, ..Default::default() };
    h.run();
    h.get_by_label("Search parts").type_text("Generic resistor");
    h.run();
    let selected = h.state().parts.part.as_ref().unwrap();
    assert!(selected.manufacturer.is_none());
    assert!(h.get_by_label("Place").accesskit_node().is_disabled());
    h.get_by_role_and_label(egui::Role::ComboBox, "Manufacturer part").scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::Role::ComboBox, "Manufacturer part").click();
    h.run();
    click(&mut h, "Illustrative Manufacturer · TEST-R100M-0603");
    assert!(!h.get_by_label("Place").accesskit_node().is_disabled());
    let browser = &h.state().parts;
    let rows = browser.results.as_ref().unwrap().1.clone();
    let entry = rows.all.iter().find(|e| Some(e.key()) == browser.selected).unwrap();
    assert!(browser.capture_placement(entry, &browser.value).is_some());

    h.state_mut().parts.query.clear();
    h.run();
    h.get_by_label("Search parts").type_text("test-r100m-0603");
    h.run();
    assert_eq!(h.state().parts.part.as_ref().and_then(|p| p.manufacturer.as_ref()).map(|m| m.mpn.as_str()), Some("TEST-R100M-0603"));
    assert!(!h.get_by_label("Place").accesskit_node().is_disabled());
    click(&mut h, "Place");
    assert!(matches!(h.state().views.active.schematic.tool, Some(crate::Tool::PlaceSymbol { .. })));
}

/// An exact MPN that fails the saved requirements finds nothing, and selecting its part with
/// that query never binds the ineligible orderable choice or allows placement.
#[test]
fn exact_mpn_search_cannot_bypass_saved_requirements() {
    use library::{
        filter::{Filter, Parameter},
        parts::{Requirement, Value},
    };
    let mut docs = native_documents();
    let mut other: serde_json::Value = serde_json::from_str(&docs["manufacturer-parts/test.json"]).unwrap();
    other["id"] = json!("other-resistor");
    other["mpn"] = json!("EXCLUDED-MPN");
    other["specifications"]["pcbcraft:resistance"] = json!({"type":"quantity","value":"1000","unit":"Ohm"});
    docs.insert("manufacturer-parts/other.json".into(), other.to_string());
    let mut catalog = library::sources::Catalog::default();
    catalog.install("fixture", Arc::new(library::sources::NativeSource::load(&docs).unwrap())).unwrap();
    let category = catalog.search("", Some(library::sources::Kind::Category)).into_iter().find_map(|(_, i)| i.category()).unwrap();
    let mut browser = PartsBrowser::default();
    browser.set_filter(Filter {
        enabled: true,
        manufacturer: true,
        category: Some((*category).clone()),
        parameters: vec![Parameter {
            field: "pcbcraft:resistance".into(),
            requirement: Some(Requirement::Exact { value: Value::Quantity { value: "0.1".into(), unit: "Ohm".into() } }),
        }],
        ..Default::default()
    });
    let rows = browser.catalog_results(&catalog);
    assert!(browser.query_results(&rows, "excluded-mpn").is_empty());
    let resistor = rows.all.iter().find(|e| e.name() == "Generic resistor").unwrap().clone();
    browser.query = "EXCLUDED-MPN".into();
    browser.select_entry(&resistor);
    assert!(browser.part.as_ref().unwrap().manufacturer.is_none());
    assert!(browser.capture_placement(&resistor, &browser.value.clone()).is_none());
    browser.query = "TEST-R100M-0603".into();
    browser.select_entry(&resistor);
    assert_eq!(browser.part.as_ref().unwrap().manufacturer.as_ref().unwrap().mpn, "TEST-R100M-0603");
    assert!(browser.capture_placement(&resistor, &browser.value.clone()).is_some());
}

/// The preview sash uses shared pointer/keyboard behavior and saves independently of window size.
#[test]
fn expanded_preview_width_is_resizable_and_saved() {
    let mut h = editor(1800.);
    let before = h.get_by_label("Resize catalog preview").rect().center();
    h.drag_at(before);
    h.hover_at(before - egui::vec2(80., 0.));
    h.run();
    h.drop_at(before - egui::vec2(80., 0.));
    h.run();
    let width = h.state().parts.preview_width.preferred().unwrap();
    assert!(width >= 350., "{width}");
    let saved = h.state().parts.saved_state();
    assert_eq!(PartsBrowser::from_state(&saved).preview_width.preferred(), Some(width));
    assert!(saved.valid());
    click(&mut h, "Cancel");
    h.key_press(Key::A);
    h.run();
    assert_eq!(h.state().parts.preview_width.preferred(), Some(width));
}

/// The side panel sash widens the Categories and Libraries pane; the width is clamped like
/// the preview's and saved independently of window size.
#[test]
fn expanded_side_panel_width_is_resizable_and_saved() {
    let mut h = editor(1800.);
    let before = h.get_by_label("Resize catalog side panel").rect().center();
    h.drag_at(before);
    h.hover_at(before + egui::vec2(80., 0.));
    h.run();
    h.drop_at(before + egui::vec2(80., 0.));
    h.run();
    let width = h.state().parts.side_width.preferred().unwrap();
    assert!(width >= 250., "{width}");
    let saved = h.state().parts.saved_state();
    assert_eq!(PartsBrowser::from_state(&saved).side_width.preferred(), Some(width));
    assert!(saved.valid());
    assert!(!PartsState { side_width: Some(10.), ..saved }.valid());
    click(&mut h, "Cancel");
    h.key_press(Key::A);
    h.run();
    assert_eq!(h.state().parts.side_width.preferred(), Some(width));
}

/// A long category name stays on one line with its count in the default-width side panel.
#[test]
fn long_category_names_do_not_wrap() {
    let mut h = editor(1400.);
    click(&mut h, "Cancel");
    for (source, mut documents) in mpn_documents() {
        let mut category: serde_json::Value = serde_json::from_str(&documents["categories/resistor.json"]).unwrap();
        category["name"] = json!("Passives / Ferrites & chokes");
        documents.insert("categories/resistor.json".into(), category.to_string());
        h.state_mut().session.execute(library::sources::LOAD, &json!({"source":source,"documents":documents})).unwrap();
    }
    h.key_press(Key::A);
    h.run();
    let long = h.get_by_label("Category Passives / Ferrites & chokes").rect();
    let short = h.get_by_label("Category Uncategorized").rect();
    assert_eq!(long.height(), short.height());
    assert!(long.width() >= short.width() - 0.5, "{long:?} {short:?}");
}

/// The detail panel's label column fits its widest label: long labels show in full on one
/// line and every value starts at one x.
#[test]
fn detail_panel_labels_show_in_full_and_values_share_a_column() {
    let mut h = editor(1600.);
    click(&mut h, "Cancel");
    for (source, mut documents) in mpn_documents() {
        let mut category: serde_json::Value = serde_json::from_str(&documents["categories/resistor.json"]).unwrap();
        category["fields"]["parts-demo:supplier-code"]["name"] = json!("Supplier order code #");
        documents.insert("categories/resistor.json".into(), category.to_string());
        h.state_mut().session.execute(library::sources::LOAD, &json!({"source":source,"documents":documents})).unwrap();
    }
    h.key_press(Key::A);
    h.run();
    h.get_by_label("Search parts").type_text("TEST-R100M-0603");
    h.run();
    let label = |h: &egui_kittest::Harness<'static, PcbApp>, text: &str| {
        // The preview pane is drawn last, after any results header with the same text.
        h.get_all_by_label(text).rfind(|node| node.accesskit_node().role() == egui::accesskit::Role::Label).unwrap().rect()
    };
    let height = label(&h, "Stock code").height();
    let value_x = h.get_by_label("STK-000123").rect().left();
    // Full widths: about 105 and 117 points, well past the 72-point default column.
    for (text, width) in [("Manufacturer part", 100.), ("Supplier order code #", 110.)] {
        let rect = label(&h, text);
        assert!(rect.width() > width && rect.right() < value_x, "{text} truncated: {rect:?}");
        assert_eq!(rect.height(), height, "{text}");
    }
    assert_eq!(h.get_by_label("SUP-25076").rect().left(), value_x);
    assert_eq!(h.get_by_role_and_label(egui::Role::ComboBox, "Manufacturer part").rect().left(), value_x);
    assert_eq!(label(&h, "Stock code").left(), label(&h, "Manufacturer part").left());
}

/// An excluded MPN must not advertise a reusable parent through hidden manufacturer metadata.
#[test]
fn typed_filters_exclude_ineligible_mpn_search_metadata() {
    use library::{
        filter::{Filter, Parameter},
        parts::{Requirement, Value},
    };
    let mut docs = native_documents();
    let mut other: serde_json::Value = serde_json::from_str(&docs["manufacturer-parts/test.json"]).unwrap();
    other["id"] = json!("other-resistor");
    other["mpn"] = json!("EXCLUDED-MPN");
    other["specifications"]["pcbcraft:resistance"] = json!({"type":"quantity","value":"1000","unit":"Ohm"});
    docs.insert("manufacturer-parts/other.json".into(), other.to_string());
    let mut catalog = library::sources::Catalog::default();
    catalog.install("fixture", Arc::new(library::sources::NativeSource::load(&docs).unwrap())).unwrap();
    let category = catalog.search("", Some(library::sources::Kind::Category)).into_iter().find_map(|(_, i)| i.category()).unwrap();
    let mut browser = PartsBrowser::default();
    browser.set_filter(Filter {
        enabled: true,
        manufacturer: true,
        category: Some((*category).clone()),
        parameters: vec![Parameter {
            field: "pcbcraft:resistance".into(),
            requirement: Some(Requirement::Exact { value: Value::Quantity { value: "0.1".into(), unit: "Ohm".into() } }),
        }],
        ..Default::default()
    });
    let rows = browser.catalog_results(&catalog);
    assert!(browser.query_results(&rows, "excluded-mpn").is_empty());
    assert_eq!(browser.query_results(&rows, "test-r100m-0603").len(), 1);
}

/// Catalog previews use independent library-manager cameras without changing part or project data.
#[test]
fn catalog_symbol_and_package_previews_zoom_pan_and_fit_independently() {
    let mut h = editor(1400.);
    h.state_mut().session.execute(library::sources::LOAD, &json!({"source":"native-parts","documents":native_documents()})).unwrap();
    h.run();
    click(&mut h, "Generic resistor");
    let before = h.state().session.snapshot().unwrap();
    let revision = h.state().session.revision();
    let symbol = h.get_by_label("Symbol preview").rect();
    let footprint = h.get_by_label("Footprint preview").rect();
    assert!(symbol.bottom() < footprint.top());
    assert!(footprint.bottom() < h.get_by_label("Cancel").rect().top());
    click(&mut h, "Zoom in Symbol preview");
    assert_eq!(h.state().parts.symbol_camera.inspect()["zoom_percent"], 125.);
    assert_eq!(h.state().parts.footprint_camera.inspect()["zoom_percent"], 100.);
    let at = h.get_by_label("Symbol preview").rect().center();
    h.drag_at(at);
    h.hover_at(at + egui::vec2(20., 10.));
    h.run();
    h.drop_at(at + egui::vec2(20., 10.));
    h.run();
    assert_ne!(h.state().parts.symbol_camera.inspect()["pan"], json!([0., 0.]));
    click(&mut h, "Fit Symbol preview");
    assert_eq!(h.state().parts.symbol_camera.inspect()["zoom_percent"], 100.);
    assert_eq!(h.state().parts.symbol_camera.inspect()["pan"], json!([0., 0.]));
    click(&mut h, "Zoom in Footprint preview");
    assert_eq!(h.state().parts.footprint_camera.inspect()["zoom_percent"], 125.);
    h.get_by_role_and_label(egui::Role::ComboBox, "Package").click();
    h.run();
    click(&mut h, "Unassigned");
    h.get_by_label("Choose a package");
    assert!(h.query_by_label("Zoom in Footprint preview").is_none());
    assert!(Arc::ptr_eq(&before, &h.state().session.snapshot().unwrap()));
    assert_eq!(h.state().session.revision(), revision);
}

/// Search results retain editable category selection and typed criteria, rather than hiding them.
#[test]
fn library_preferences_search_finds_category_and_parameter_controls() {
    let mut h = editor(1400.);
    h.state_mut().session.execute(library::sources::LOAD, &json!({"source":"native-parts","documents":native_documents()})).unwrap();
    click(&mut h, "Filters…");
    click(&mut h, "Library preferences…");
    h.get_by_label("Search preferences").click();
    h.run();
    h.get_by_label("Search preferences").type_text("Category");
    h.run();
    assert!(h.query_by_label("Include Basic components").is_none());
    h.get_by_role_and_label(egui::Role::ComboBox, "Category").click();
    h.run();
    click(&mut h, "Resistor · parts-demo/resistor r1");
    h.get_by_label("Search preferences").click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.get_by_label("Search preferences").type_text("Resistance");
    h.run();
    h.get_by_role_and_label(egui::Role::ComboBox, "Parameter").click();
    h.run();
    click(&mut h, "Resistance");
    click(&mut h, "Add parameter");
    h.get_by_role_and_label(egui::Role::ComboBox, "Resistance").click();
    h.run();
    click(&mut h, "At least");
    h.get_by_label("Resistance value").click();
    h.run();
    h.get_by_label("Resistance value").type_text("100 Ohm");
    h.run();
    click(&mut h, "OK");
    assert!(!matches!(h.state().dialog, crate::Dialog::Preferences(_)), "{:?}", h.state().dialog);
    let parameter = &h.state().library_preferences.filter.parameters[0];
    assert_eq!(parameter.field, "pcbcraft:resistance");
    assert!(matches!(parameter.requirement, Some(library::parts::Requirement::AtLeast { .. })));
}

/// Catalog search uses the engine's canonical metadata text: descriptions and keywords match,
/// while labeled reference links stay out of the cached search string.
#[test]
fn catalog_search_uses_engine_part_search_text() {
    use pcbcraft_engine::library::parts::{METADATA_PART_FORMAT, PartDefinition, PartLink};
    let mut docs = native_documents();
    let mut part: PartDefinition = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
    part.format = METADATA_PART_FORMAT.into();
    part.description = Some("Precision low ESR resistor".into());
    part.keywords = vec!["low-esr".into(), "precision".into()];
    part.links = vec![PartLink { label: "Datasheet".into(), url: "https://example.com/ds.pdf".into() }];
    docs.insert("parts/resistor.json".into(), part.encode().unwrap());
    let mut catalog = library::sources::Catalog::default();
    catalog.install("fixture", Arc::new(library::sources::NativeSource::load(&docs).unwrap())).unwrap();
    let mut browser = PartsBrowser::default();
    let rows = browser.catalog_results(&catalog);
    let expected = "precision low esr resistor low-esr precision";
    for query in ["low esr resistor", "low-esr", "precision"] {
        let matches = browser.query_results(&rows, query);
        assert_eq!(matches.len(), 1, "query={query:?}");
        let entry = &matches[0];
        assert_eq!(entry.1.as_ref().unwrap().definition.search_text(), expected);
    }
    for query in ["datasheet", "example.com"] {
        assert!(browser.query_results(&rows, query).is_empty(), "query={query:?}");
    }
}

/// Two libraries share a "Resistor" category name. Demo MPNs carry stock and supplier code text
/// specifications; the second library adds one MPN and one part without a category or MPN.
fn mpn_documents() -> [(&'static str, library::sources::Documents); 2] {
    let mut demo = native_documents();
    let mut category: serde_json::Value = serde_json::from_str(&demo["categories/resistor.json"]).unwrap();
    category["fields"]["parts-demo:stock-code"] = json!({"name":"Stock code","value_type":{"type":"text"}});
    category["fields"]["parts-demo:supplier-code"] = json!({"name":"Supplier code","value_type":{"type":"text"}});
    demo.insert("categories/resistor.json".into(), category.to_string());
    let mut mpn: serde_json::Value = serde_json::from_str(&demo["manufacturer-parts/test.json"]).unwrap();
    let mut second = mpn.clone();
    mpn["specifications"]["parts-demo:stock-code"] = json!({"type":"text","value":"STK-000123"});
    mpn["specifications"]["parts-demo:supplier-code"] = json!({"type":"text","value":"SUP-25076"});
    demo.insert("manufacturer-parts/test.json".into(), mpn.to_string());
    second["id"] = json!("test-resistor-1k");
    second["mpn"] = json!("TEST-R1K-0603");
    second["name"] = json!("Illustrative 1 kohm resistor");
    second["specifications"] = json!({"pcbcraft:resistance":{"type":"quantity","value":"1000","unit":"Ohm"}});
    demo.insert("manufacturer-parts/second.json".into(), second.to_string());

    let library = "other-parts";
    let mut other = library::sources::Documents::new();
    other.insert(
        "library.json".into(),
        json!({"format":"pcbcraft-library/1","id":library,"name":"Other Parts","license":"MIT OR Apache-2.0"}).to_string(),
    );
    category["library"] = json!(library);
    other.insert("categories/resistor.json".into(), category.to_string());
    let mut part: serde_json::Value = serde_json::from_str(&demo["parts/resistor.json"]).unwrap();
    part["library"] = json!(library);
    part["category"]["definition"]["library"] = json!(library);
    other.insert("parts/resistor.json".into(), part.to_string());
    let mut plain = part.clone();
    plain["id"] = json!("plain");
    plain["name"] = json!("Plain resistor");
    plain.as_object_mut().unwrap().remove("category");
    other.insert("parts/plain.json".into(), plain.to_string());
    let mut mpn: serde_json::Value = serde_json::from_str(&demo["manufacturer-parts/second.json"]).unwrap();
    mpn["library"] = json!(library);
    mpn["id"] = json!("other-resistor");
    mpn["mpn"] = json!("OTHER-R10K");
    mpn["manufacturer"] = json!("Other Manufacturer");
    mpn["name"] = json!("Other 10 kohm resistor");
    mpn["part"]["library"] = json!(library);
    mpn["specifications"] = json!({"pcbcraft:resistance":{"type":"quantity","value":"10000","unit":"Ohm"}});
    other.insert("manufacturer-parts/other.json".into(), mpn.to_string());
    [("native-parts", demo), ("other-parts", other)]
}

/// Load the two MPN fixture libraries without bundled sources, so row counts are exact.
fn mpn_catalog() -> library::sources::Catalog {
    let mut catalog = library::sources::Catalog::default();
    for (source, documents) in mpn_documents() {
        catalog.install(source, Arc::new(library::sources::NativeSource::load(&documents).unwrap())).unwrap();
    }
    catalog
}

/// Visible rows as (part name, library), in list order.
fn rows_of(entries: &[Entry]) -> Vec<(String, String)> {
    entries.iter().map(|e| (e.name().to_owned(), e.library().to_owned())).collect()
}

/// Same-named categories merge across libraries, parts without one count as Uncategorized, and
/// a category choice combines with the library choice.
#[test]
fn category_tree_merges_names_counts_uncategorized_and_combines_with_library() {
    let catalog = mpn_catalog();
    let mut browser = PartsBrowser::default();
    let rows = browser.catalog_results(&catalog);
    assert_eq!(
        browser.category_rows(&rows),
        [
            (CategoryFilter::All, "All categories".to_owned(), 3),
            (CategoryFilter::Named("Resistor".into()), "Resistor".to_owned(), 2),
            (CategoryFilter::Uncategorized, "Uncategorized".to_owned(), 1),
        ]
    );
    let row = |name: &str, library: &str| (name.to_owned(), library.to_owned());
    browser.category = CategoryFilter::Named("Resistor".into());
    assert_eq!(rows_of(&browser.query_results(&rows, "")), [row("Generic resistor", "other-parts"), row("Generic resistor", "parts-demo")]);
    browser.collection = Collection::Library("other-parts".into());
    assert_eq!(rows_of(&browser.query_results(&rows, "")), [row("Generic resistor", "other-parts")]);
    browser.category = CategoryFilter::Uncategorized;
    assert_eq!(rows_of(&browser.query_results(&rows, "")), [row("Plain resistor", "other-parts")]);
    browser.collection = Collection::Library("parts-demo".into());
    assert!(browser.query_results(&rows, "").is_empty());

    let mut demo = library::sources::Catalog::default();
    let [(source, documents), _] = mpn_documents();
    demo.install(source, Arc::new(library::sources::NativeSource::load(&documents).unwrap())).unwrap();
    let mut browser = PartsBrowser::default();
    let rows = browser.catalog_results(&demo);
    assert!(!browser.category_rows(&rows).iter().any(|(filter, _, _)| *filter == CategoryFilter::Uncategorized));
}

/// The MPN fixture libraries plus four loaded categories that no part uses.
fn documents_with_empty_category() -> [(&'static str, library::sources::Documents); 2] {
    let mut documents = mpn_documents();
    let mut category: serde_json::Value = serde_json::from_str(&documents[0].1["categories/resistor.json"]).unwrap();
    for name in ["Capacitor", "Diode", "Fuse", "Inductor"] {
        category["id"] = json!(name.to_lowercase());
        category["name"] = json!(name);
        documents[0].1.insert(format!("categories/{}.json", name.to_lowercase()), category.to_string());
    }
    documents
}

/// A category with no row in the current scope is hidden, unless it is the current choice.
#[test]
fn empty_categories_are_hidden_unless_selected() {
    let mut catalog = library::sources::Catalog::default();
    for (source, documents) in documents_with_empty_category() {
        catalog.install(source, Arc::new(library::sources::NativeSource::load(&documents).unwrap())).unwrap();
    }
    let mut browser = PartsBrowser::default();
    let rows = browser.catalog_results(&catalog);
    assert!(rows.categories.contains("Capacitor"));
    let names = |browser: &PartsBrowser| browser.category_rows(&rows).into_iter().map(|(_, name, _)| name).collect::<Vec<_>>();
    assert_eq!(names(&browser), ["All categories", "Resistor", "Uncategorized"]);
    browser.category = CategoryFilter::Named("Capacitor".into());
    assert_eq!(names(&browser), ["All categories", "Capacitor", "Resistor", "Uncategorized"]);
}

/// A chosen Uncategorized stays listed, with a zero count, after its last row goes.
#[test]
fn selected_uncategorized_stays_listed_when_empty() {
    let mut catalog = library::sources::Catalog::default();
    for (source, mut documents) in mpn_documents() {
        documents.remove("parts/plain.json");
        catalog.install(source, Arc::new(library::sources::NativeSource::load(&documents).unwrap())).unwrap();
    }
    let mut browser = PartsBrowser::default();
    let rows = browser.catalog_results(&catalog);
    let uncategorized =
        |browser: &PartsBrowser| browser.category_rows(&rows).into_iter().find(|(category, _, _)| *category == CategoryFilter::Uncategorized);
    assert_eq!(uncategorized(&browser), None);
    browser.category = CategoryFilter::Uncategorized;
    assert_eq!(uncategorized(&browser), Some((CategoryFilter::Uncategorized, "Uncategorized".to_owned(), 0)));
}

/// The side list shows no row for an empty category and its header counts the visible ones.
#[test]
fn categories_list_hides_empty_rows_and_counts_visible_ones() {
    let mut h = editor(1400.);
    // This fixture requires no other source supplying either test category.
    h.state_mut().library_preferences.basic_components = false;
    h.state_mut().sync_library_preferences();
    click(&mut h, "Cancel");
    for (source, documents) in documents_with_empty_category() {
        h.state_mut().session.execute(library::sources::LOAD, &json!({"source":source,"documents":documents})).unwrap();
    }
    h.key_press(Key::A);
    h.run();
    h.get_by_label("Category Resistor");
    assert!(h.query_by_label("Category Capacitor").is_none());
    // Resistor and Uncategorized are visible; five category records are loaded.
    let heading = h.get_by_label("Categories").parent().unwrap();
    assert!(heading.query_by_label("5").is_none());
    heading.get_by_label("2");
}

/// The catalog is one list: one row per reusable part, with its orderable options kept on the
/// row for the details pane. There is no Manufacturer parts / Generic parts switch.
#[test]
fn catalog_lists_one_row_per_reusable_part() {
    let catalog = mpn_catalog();
    let mut browser = PartsBrowser::default();
    let rows = browser.catalog_results(&catalog);
    let list = browser.query_results(&rows, "");
    let keys: Vec<_> = list.iter().map(Entry::key).collect();
    assert!(keys.iter().all(|key| matches!(key, super::Key::Part(..))), "{keys:?}");
    assert_eq!(list.len(), 3);
    let mpns = |e: &Entry| {
        let mut mpns: Vec<_> = e.3.iter().map(|m| m.mpn.clone()).collect();
        mpns.sort();
        mpns
    };
    let demo = list.iter().find(|e| e.library() == "parts-demo").unwrap();
    assert_eq!(mpns(demo), ["TEST-R100M-0603", "TEST-R1K-0603"]);
    assert!(mpns(list.iter().find(|e| e.name() == "Plain resistor").unwrap()).is_empty());

    let mut h = editor(1600.);
    click(&mut h, "Cancel");
    for (source, documents) in mpn_documents() {
        h.state_mut().session.execute(library::sources::LOAD, &json!({"source":source,"documents":documents})).unwrap();
    }
    h.key_press(Key::A);
    h.run();
    // Bundled parts share the list; one library keeps the demo row inside the virtualized view.
    h.state_mut().parts.collection = Collection::Library("parts-demo".into());
    h.run();
    h.get_by_label("Generic resistor · parts-demo/resistor r1");
    for gone in ["Manufacturer parts", "Generic parts", "TEST-R1K-0603"] {
        assert!(h.query_by_label(gone).is_none(), "{gone} is still shown");
    }
    click(&mut h, "Dock Parts Catalog");
    for gone in ["MPN", "Generic"] {
        assert!(h.query_by_label(gone).is_none(), "{gone} is still shown in the compact dock");
    }
}

/// Search matches the MPN, manufacturer, package and specification text of a part's orderable
/// options and lists the part itself.
#[test]
fn search_finds_the_part_by_its_orderable_options() {
    let catalog = mpn_catalog();
    let mut browser = PartsBrowser::default();
    let rows = browser.catalog_results(&catalog);
    let row = |name: &str, library: &str| (name.to_owned(), library.to_owned());
    let demo = [row("Generic resistor", "parts-demo")];
    let other = [row("Generic resistor", "other-parts")];
    for (query, expected) in
        [("test-r1k", &demo[..]), ("stk-000123", &demo), ("other manufacturer", &other), ("other-r10k", &other), ("10 kω", &other)]
    {
        assert_eq!(rows_of(&browser.query_results(&rows, query)), expected, "query={query:?}");
    }
    let mut by_package = documents_with_package("0805-ALT");
    let mut catalog = library::sources::Catalog::default();
    catalog.install("native-parts", Arc::new(library::sources::NativeSource::load(&by_package.remove(0).1).unwrap())).unwrap();
    let mut browser = PartsBrowser::default();
    let rows = browser.catalog_results(&catalog);
    assert_eq!(rows_of(&browser.query_results(&rows, "0805-alt")), demo);
}

/// The demo library with its manufacturer part's package renamed to `name`.
fn documents_with_package(name: &str) -> Vec<(&'static str, library::sources::Documents)> {
    let mut documents = native_documents();
    let mut part: serde_json::Value = serde_json::from_str(&documents["parts/resistor.json"]).unwrap();
    for package in part["packages"].as_object_mut().unwrap().values_mut() {
        package["name"] = json!(name);
    }
    documents.insert("parts/resistor.json".into(), part.to_string());
    vec![("native-parts", documents)]
}

/// An exact MPN search finds the part and selects that orderable option and its package in the
/// details pane; Place binds both.
#[test]
fn exact_mpn_search_selects_its_option_and_package() {
    let mut h = editor(1400.);
    click(&mut h, "Cancel");
    for (source, documents) in mpn_documents() {
        h.state_mut().session.execute(library::sources::LOAD, &json!({"source":source,"documents":documents})).unwrap();
    }
    h.key_press(Key::A);
    h.run();
    h.get_by_label("Search parts").type_text("TEST-R1K-0603");
    h.run();
    assert_eq!(
        h.get_by_role_and_label(egui::Role::ComboBox, "Manufacturer part").value().as_deref(),
        Some("Illustrative Manufacturer · TEST-R1K-0603")
    );
    assert_eq!(h.get_by_role_and_label(egui::Role::ComboBox, "Package").value().as_deref(), Some("0603"));
    assert_eq!(h.state().parts.value, "1 kΩ");
    click(&mut h, "Place");
    click(&mut h, "Schematic canvas");
    let project = h.state().session.project().unwrap();
    let part = project.components().next().unwrap();
    let selection = part.part.as_ref().unwrap();
    assert_eq!(selection.manufacturer.as_ref().unwrap().mpn, "TEST-R1K-0603");
    assert_eq!(selection.package.as_deref(), Some("0603"));
    assert_eq!(part.value(), "1000 Ohm");
}

/// "Has manufacturer parts" narrows the shared list to parts with an eligible orderable option;
/// off, parts without one stay listed.
#[test]
fn has_manufacturer_parts_filter_keeps_parts_with_orderable_options() {
    let catalog = mpn_catalog();
    let mut browser = PartsBrowser::default();
    let rows = browser.catalog_results(&catalog);
    assert!(rows_of(&browser.query_results(&rows, "")).contains(&("Plain resistor".to_owned(), "other-parts".to_owned())));
    browser.manufacturer_only = true;
    let row = |name: &str, library: &str| (name.to_owned(), library.to_owned());
    assert_eq!(rows_of(&browser.query_results(&rows, "")), [row("Generic resistor", "other-parts"), row("Generic resistor", "parts-demo")]);
}

/// The shared list sorts by library (the default, keeping each library's catalog order, as
/// before) or by part name.
#[test]
fn shared_list_sorts_by_part_name_or_library() {
    let mut catalog = mpn_catalog();
    let mut documents = library::sources::Documents::new();
    documents.insert("library.json".into(), json!({"format":"pcbcraft-library/1","id":"aaa-parts","name":"AAA","license":"MIT"}).to_string());
    let mut zener: serde_json::Value = serde_json::from_str(&native_documents()["parts/resistor.json"]).unwrap();
    zener["library"] = json!("aaa-parts");
    zener["id"] = json!("zener");
    zener["name"] = json!("Zener part");
    zener.as_object_mut().unwrap().remove("category");
    documents.insert("parts/zener.json".into(), zener.to_string());
    catalog.install("aaa", Arc::new(library::sources::NativeSource::load(&documents).unwrap())).unwrap();
    let mut browser = PartsBrowser::default();
    let rows = browser.catalog_results(&catalog);
    let row = |name: &str, library: &str| (name.to_owned(), library.to_owned());
    assert_eq!(browser.sort, Sort::Library);
    assert_eq!(
        rows_of(&browser.query_results(&rows, "")),
        [
            row("Zener part", "aaa-parts"),
            row("Plain resistor", "other-parts"),
            row("Generic resistor", "other-parts"),
            row("Generic resistor", "parts-demo")
        ]
    );
    browser.sort = Sort::Name;
    assert_eq!(
        rows_of(&browser.query_results(&rows, "")),
        [
            row("Generic resistor", "other-parts"),
            row("Generic resistor", "parts-demo"),
            row("Plain resistor", "other-parts"),
            row("Zener part", "aaa-parts")
        ]
    );
}

/// The Filters menu holds the list's sort and "Has manufacturer parts" choices and the saved
/// Parts Catalog placement requirements. A requirement change is saved to the preferences and
/// keeps a row only while one of its placement choices meets it.
#[test]
fn filters_menu_sorts_narrows_and_edits_saved_placement_requirements() {
    let mut h = editor(1400.);
    click(&mut h, "Cancel");
    for (source, documents) in mpn_documents() {
        h.state_mut().session.execute(library::sources::LOAD, &json!({"source":source,"documents":documents})).unwrap();
    }
    h.key_press(Key::A);
    h.run();
    h.state_mut().parts.collection = Collection::Library("other-parts".into());
    h.run();
    h.get_by_label("Plain resistor");
    click(&mut h, "Filters…");
    click(&mut h, "Sort by part name");
    assert_eq!(h.state().parts.sort, Sort::Name);
    click(&mut h, "Has manufacturer parts");
    assert!(h.state().parts.manufacturer_only);
    assert!(h.query_by_label("Plain resistor").is_none());
    click(&mut h, "Has manufacturer parts");
    h.get_by_label("Plain resistor");
    click(&mut h, "Use placement filters");
    click(&mut h, "Require manufacturer and MPN");
    let filter = &h.state().library_preferences.filter;
    assert!(filter.enabled && filter.manufacturer && !filter.footprint);
    assert!(h.query_by_label("Plain resistor").is_none());
    h.get_by_label("Generic resistor · other-parts/resistor r1");
    click(&mut h, "Library preferences…");
    h.get_by_label("Include Basic components");
}

/// P opens the Power library with all categories, so a chosen part category cannot hide supplies.
#[test]
fn power_shortcut_clears_the_category_choice() {
    let mut h = editor(1400.);
    click(&mut h, "Cancel");
    for (source, documents) in mpn_documents() {
        h.state_mut().session.execute(library::sources::LOAD, &json!({"source":source,"documents":documents})).unwrap();
    }
    h.key_press(Key::A);
    h.run();
    click(&mut h, "Category Resistor");
    click(&mut h, "Cancel");
    h.key_press(Key::P);
    h.run();
    assert_eq!(h.state().parts.category, CategoryFilter::All);
    h.get_by_label("GND");
}

/// Open the MPN fixture libraries in a 1600-point catalog with TEST-R100M-0603 searched and selected;
/// `long_code` replaces its stock code with a value too long for one line of the detail panel.
fn mpn_editor(long_code: Option<&str>) -> egui_kittest::Harness<'static, PcbApp> {
    let mut h = editor(1600.);
    click(&mut h, "Cancel");
    for (source, mut documents) in mpn_documents() {
        if let Some(code) = long_code.filter(|_| source == "native-parts") {
            let mut mpn: serde_json::Value = serde_json::from_str(&documents["manufacturer-parts/test.json"]).unwrap();
            mpn["specifications"]["parts-demo:stock-code"] = json!({"type":"text","value":code});
            documents.insert("manufacturer-parts/test.json".into(), mpn.to_string());
        }
        h.state_mut().session.execute(library::sources::LOAD, &json!({"source":source,"documents":documents})).unwrap();
    }
    h.key_press(Key::A);
    h.run();
    h.get_by_label("Search parts").type_text("TEST-R100M-0603");
    h.run();
    h
}

/// A wider side panel never squeezes the results headings: each keeps its full width and the
/// table scrolls sideways instead.
#[test]
fn results_headings_keep_their_width_beside_a_wide_side_panel() {
    let mut h = mpn_editor(None);
    let headings = ["Part", "Default value", "Library source"];
    // The results table is drawn before the preview, whose labels may repeat a heading.
    let widths = |h: &egui_kittest::Harness<'static, PcbApp>| headings.map(|text| h.get_all_by_label(text).next().unwrap().rect().width());
    let full = widths(&h);
    h.state_mut().parts.side_width.set_width(400.).unwrap();
    h.run();
    assert_eq!(widths(&h), full, "headings {headings:?} narrowed beside a 400-point side panel");
}

/// A specification value longer than the detail panel wraps inside it, below its label
/// column, instead of running past the panel's right edge.
#[test]
fn long_detail_values_wrap_inside_the_panel() {
    const LONG: &str = "Thick film resistor 10 kohm 1% 0603 100 mW 75 V AEC-Q200 anti-sulfur";
    let h = mpn_editor(Some(LONG));
    let edge = h.get_by_role_and_label(egui::Role::ComboBox, "Manufacturer part").rect();
    let value = h.get_by_label(LONG).rect();
    let line = h.get_by_label("SUP-25076").rect().height();
    assert!(value.right() <= edge.right() + 0.5, "the value ends at {} past the panel edge {}", value.right(), edge.right());
    assert!(value.height() > line * 1.5, "the value wraps onto more lines: {value:?}");
    assert_eq!(value.left(), h.get_by_label("SUP-25076").rect().left(), "wrapped values keep the value column");
}

/// P clears "Has manufacturer parts", so the power symbols, which have no orderable option, are
/// listed; the saved placement requirements stay in effect.
#[test]
fn power_shortcut_clears_has_manufacturer_parts_and_keeps_saved_requirements() {
    let mut h = editor(1400.);
    click(&mut h, "Cancel");
    for (source, documents) in mpn_documents() {
        h.state_mut().session.execute(library::sources::LOAD, &json!({"source":source,"documents":documents})).unwrap();
    }
    h.key_press(Key::A);
    h.run();
    click(&mut h, "Filters…");
    click(&mut h, "Has manufacturer parts");
    click(&mut h, "Use placement filters");
    click(&mut h, "Require manufacturer and MPN");
    assert!(h.state().parts.manufacturer_only);
    let ctx = h.ctx.clone();
    h.state_mut().parts.close(&ctx);
    h.run();
    h.key_press(Key::P);
    h.run();
    assert!(!h.state().parts.manufacturer_only);
    h.get_by_label("GND");
    let filter = &h.state().library_preferences.filter;
    assert!(filter.enabled && filter.manufacturer, "{filter:?}");
    assert!(h.state().parts.filter.enabled && h.state().parts.filter.manufacturer);
}

/// Removing every library source of the chosen category keeps that category chosen with a zero
/// count, instead of falling back to All categories and selecting an unrelated part.
#[test]
fn selected_category_stays_chosen_after_its_sources_are_removed() {
    let mut h = editor(1400.);
    // This fixture requires no other source supplying either test category.
    h.state_mut().library_preferences.basic_components = false;
    h.state_mut().sync_library_preferences();
    click(&mut h, "Cancel");
    for (source, documents) in mpn_documents() {
        h.state_mut().session.execute(library::sources::LOAD, &json!({"source":source,"documents":documents})).unwrap();
    }
    h.key_press(Key::A);
    h.run();
    click(&mut h, "Category Resistor");
    for (source, _) in mpn_documents() {
        h.state_mut().session.execute(library::sources::REMOVE, &json!({"source":source})).unwrap();
    }
    h.run();
    let resistor = CategoryFilter::Named("Resistor".into());
    assert_eq!(h.state().parts.category, resistor);
    assert_eq!(h.state().parts.selected, None);
    let browser = &mut h.state_mut().parts;
    let catalog = library::sources::Catalog::default();
    let rows = browser.catalog_results(&catalog);
    assert!(browser.category_rows(&rows).contains(&(resistor, "Resistor".to_owned(), 0)));
}

/// With "Has manufacturer parts" on, category counts and visibility use the same rule as the
/// results: a category with no eligible part is hidden unless it is the current choice.
#[test]
fn has_manufacturer_parts_counts_and_hides_categories_like_the_results() {
    let catalog = mpn_catalog();
    let mut browser = PartsBrowser::default();
    let rows = browser.catalog_results(&catalog);
    browser.manufacturer_only = true;
    assert_eq!(
        browser.category_rows(&rows),
        [(CategoryFilter::All, "All categories".to_owned(), 2), (CategoryFilter::Named("Resistor".into()), "Resistor".to_owned(), 2),]
    );
    for (category, _, count) in browser.category_rows(&rows) {
        browser.category = category.clone();
        assert_eq!(browser.query_results(&rows, "").len(), count, "{category:?}");
    }
    browser.category = CategoryFilter::Uncategorized;
    assert!(browser.query_results(&rows, "").is_empty());
    assert_eq!(browser.category_rows(&rows).last(), Some(&(CategoryFilter::Uncategorized, "Uncategorized".to_owned(), 0)));
}

/// A chosen category kept after its sources are removed still shows its control, in the tree
/// and in the compact dropdown, so All categories can be chosen again.
#[test]
fn retained_category_keeps_a_control_to_choose_all_categories() {
    for compact in [false, true] {
        let mut h = editor(1400.);
        click(&mut h, "Cancel");
        if compact {
            h.state_mut().parts.mode = Mode::Compact;
        }
        for (source, documents) in mpn_documents() {
            h.state_mut().session.execute(library::sources::LOAD, &json!({"source":source,"documents":documents})).unwrap();
        }
        h.key_press(Key::A);
        h.run();
        h.state_mut().parts.set_category(CategoryFilter::Named("Resistor".into()));
        for (source, _) in mpn_documents() {
            h.state_mut().session.execute(library::sources::REMOVE, &json!({"source":source})).unwrap();
        }
        h.run();
        assert_eq!(h.state().parts.category, CategoryFilter::Named("Resistor".into()), "compact={compact}");
        if compact {
            h.get_by_role_and_label(egui::Role::ComboBox, "Category").click();
            h.run();
            h.get_by_label_contains("All categories (").click();
            h.run();
        } else {
            click(&mut h, "All categories");
        }
        assert_eq!(h.state().parts.category, CategoryFilter::All, "compact={compact}");
    }
}

/// The MPN fixture libraries with the plain part's one package renamed, so package names differ.
fn named_package_documents() -> [(&'static str, library::sources::Documents); 2] {
    let mut sources = mpn_documents();
    let other = &mut sources[1].1;
    let mut plain: serde_json::Value = serde_json::from_str(&other["parts/plain.json"]).unwrap();
    plain["packages"]["0603"]["name"] = json!("0805");
    other.insert("parts/plain.json".into(), plain.to_string());
    sources
}

/// The fixture-library rows the Parts Catalog keeps for the current placement filter, sorted;
/// power symbols always stay and are left out here.
fn kept_rows(h: &egui_kittest::Harness<'static, PcbApp>) -> Vec<(String, String)> {
    let mut rows = rows_of(&h.state().parts.results.as_ref().unwrap().1.all);
    rows.retain(|(_, library)| ["other-parts", "parts-demo"].contains(&library.as_str()));
    rows.sort();
    rows
}

/// Choose `item` in the Filters menu's `submenu`, opening the menu first when a pick closed it.
fn pick(h: &mut egui_kittest::Harness<'static, PcbApp>, submenu: &str, item: &str) {
    if h.query_by_label("Use placement filters").is_none() {
        click(h, "Filters…");
    }
    h.get_by_label(submenu).hover();
    h.run();
    click(h, item);
}

/// The Filters menu lists loaded package and manufacturer names and narrows rows by the one
/// chosen; a part without an orderable record never meets a manufacturer name. The live MCP
/// preference command sets the same filter and keeps the same rows, and refuses a bad name.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn filters_menu_and_live_mcp_narrow_by_package_and_manufacturer_names() {
    use crate::live_control::LiveEditor;
    use pcbcraft_mcp::live::call_editor;
    let mut h = editor(1400.);
    click(&mut h, "Cancel");
    for (source, documents) in named_package_documents() {
        h.state_mut().session.execute(library::sources::LOAD, &json!({"source":source,"documents":documents})).unwrap();
    }
    h.key_press(Key::A);
    h.run();
    click(&mut h, "Filters…");
    click(&mut h, "Use placement filters");
    pick(&mut h, "Package name: Any package", "0805");
    assert_eq!(h.state().library_preferences.filter.package_name.as_deref(), Some("0805"));
    assert_eq!(kept_rows(&h), [("Plain resistor".to_owned(), "other-parts".to_owned())]);
    pick(&mut h, "Package name: 0805", "Any package");
    pick(&mut h, "Manufacturer name: Any manufacturer", "Other Manufacturer");
    let gui = h.state().library_preferences.filter.clone();
    assert_eq!((gui.package_name.as_deref(), gui.manufacturer_name.as_deref()), (None, Some("Other Manufacturer")));
    let rows = kept_rows(&h);
    assert_eq!(rows.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["Generic resistor"]);
    assert_eq!(rows[0].1, "other-parts");

    let ctx = h.ctx.clone();
    // The modal catalog refuses preference commands, so each call closes it and opens it again.
    let set = |h: &mut egui_kittest::Harness<'static, PcbApp>, filter: serde_json::Value| {
        let mut call = |command: &str, params: serde_json::Value| {
            call_editor(
                &mut LiveEditor { app: h.state_mut(), ctx: &ctx },
                &json!({"method":"engine.execute","params":{"command":command,"params":params}}),
            )
        };
        call("window.set_panel", json!({"window":0,"panel":"parts","open":false})).unwrap();
        let result = call("app.set_preferences", json!({"placement_filter":filter}));
        call("window.set_panel", json!({"window":0,"panel":"parts","open":true})).unwrap();
        h.run();
        result
    };
    set(&mut h, json!({})).unwrap();
    assert!(kept_rows(&h).len() > rows.len());
    set(&mut h, json!({"enabled":true,"manufacturer_name":"other MANUFACTURER"})).unwrap();
    assert_eq!(kept_rows(&h), rows);
    let refused = set(&mut h, json!({"enabled":true,"package_name":" 0603"}));
    assert!(format!("{refused:?}").contains("package_name"), "{refused:?}");
    assert_eq!(h.state().library_preferences.filter.manufacturer_name.as_deref(), Some("other MANUFACTURER"));
}

/// Load a synthetic capacitor library made through the shared publication command: one generic
/// part and three orderables typed from user text, `CAP-50V` (0.1 µF, 50 V), `CAP-16V` (100 nF,
/// 16000 mV) and `CAP-UNRATED` (100 nF, no rating). Returns the capacitor category.
pub(crate) fn load_capacitors(session: &mut pcbcraft_engine::Session) -> library::parts::Category {
    use library::{
        parts::{CATEGORY_FORMAT, Category, CategoryBinding, Field, FieldType, Package, Quantity, Reference},
        sources::{Documents, LOAD, PREPARE_PART_PUBLICATION},
    };
    use pcbcraft_engine::{authoring::publishing::new_library, part_authoring::Record as Draft};
    use std::collections::BTreeMap;
    const LIBRARY: &str = "compare-fixture";
    let field = |name: &str, quantity, unit: &str| Field { name: name.into(), value_type: FieldType::Quantity { quantity, unit: unit.into() } };
    let category = Category {
        format: CATEGORY_FORMAT.into(),
        library: LIBRARY.into(),
        id: "capacitor".into(),
        revision: 1,
        name: "Synthetic capacitor".into(),
        license: "MIT OR Apache-2.0".into(),
        fields: BTreeMap::from([
            ("fixture:capacitance".into(), field("Capacitance", Quantity::Capacitance, "F")),
            ("fixture:voltage-rating".into(), field("Voltage rating", Quantity::Voltage, "V")),
        ]),
    };
    let mut documents = Documents::from([
        ("library.json".into(), new_library(LIBRARY, "Synthetic comparison fixture", "MIT OR Apache-2.0").unwrap()),
        ("categories/capacitor.json".into(), category.encode().unwrap()),
    ]);
    session.execute(LOAD, &json!({"source":LIBRARY,"documents":documents})).unwrap();
    let mut publish = |session: &mut pcbcraft_engine::Session, draft: &Draft| {
        let prepared = session.execute(PREPARE_PART_PUBLICATION, &json!({"record":draft,"documents":documents})).unwrap();
        documents.extend(serde_json::from_value::<Documents>(prepared["documents"].clone()).unwrap());
        session.execute(LOAD, &json!({"source":LIBRARY,"documents":documents})).unwrap();
    };
    let mut generic = Draft::new_part(Reference { library: "basic-components".into(), id: "capacitor".into(), revision: 3 }).unwrap();
    let Draft::Part(part) = &mut generic else { panic!("expected a generic draft") };
    part.id = "capacitor".into();
    part.name = "Synthetic capacitor".into();
    part.category = Some(CategoryBinding { definition: category.reference(), primary_value: Some("fixture:capacitance".into()) });
    part.packages.insert(
        "test".into(),
        Package {
            model: None,
            name: "Synthetic package".into(),
            footprint: Reference { library: "basic-components".into(), id: "capacitor-0603".into(), revision: 4 },
            mapping: BTreeMap::from([("1".into(), vec!["1".into()]), ("2".into(), vec!["2".into()])]),
            unconnected_pads: Vec::new(),
        },
    );
    publish(session, &generic);
    let part = Reference { library: LIBRARY.into(), id: "capacitor".into(), revision: 1 };
    for (mpn, capacitance, voltage) in [("CAP-50V", "0.1 µF", Some("50 V")), ("CAP-16V", "100 nF", Some("16000 mV")), ("CAP-UNRATED", "100 nF", None)]
    {
        let mut orderable = Draft::new_orderable(session.libraries(), part.clone()).unwrap();
        let Draft::Orderable(record) = &mut orderable else { panic!("expected a manufacturer draft") };
        record.id = mpn.to_lowercase();
        record.manufacturer = "Synthetic manufacturer".into();
        record.mpn = mpn.into();
        record.specifications.insert("fixture:capacitance".into(), category.fields["fixture:capacitance"].parse_input(capacitance).unwrap());
        if let Some(voltage) = voltage {
            record.specifications.insert("fixture:voltage-rating".into(), category.fields["fixture:voltage-rating"].parse_input(voltage).unwrap());
        }
        publish(session, &orderable);
    }
    category
}

/// Choose the selected part's orderable option `label` and add it to the comparison.
fn add_to_comparison(h: &mut egui_kittest::Harness<'static, PcbApp>, label: &str) {
    h.get_by_role_and_label(egui::Role::ComboBox, "Manufacturer part").scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::Role::ComboBox, "Manufacturer part").click();
    h.run();
    click(h, label);
    h.get_by_label("Add to comparison").scroll_to_me();
    h.run();
    click(h, "Add to comparison");
}

/// Two orderable capacitors picked in the Parts Catalog show side by side through the shared
/// comparison: 0.1 µF and 100 nF agree. Turning on the saved "at least 25 V" placement filter
/// judges the shown pair: a 16 V rating fails and a missing rating stays Unknown. Closing the
/// comparison returns to the parts list.
#[test]
fn catalog_compares_two_picked_candidates_against_the_placement_filter() {
    use library::{
        filter::{Filter, Parameter},
        parts::Requirement,
    };
    let mut h = editor(1600.);
    let category = load_capacitors(&mut h.state_mut().session);
    let at_least = category.fields["fixture:voltage-rating"].parse_input("25 V").unwrap();
    // Saved but off: an insufficient or unrated candidate stays listed and can be picked.
    h.state_mut().library_preferences.filter = Filter {
        enabled: false,
        category: Some(category),
        parameters: vec![Parameter { field: "fixture:voltage-rating".into(), requirement: Some(Requirement::AtLeast { value: at_least }) }],
        ..Default::default()
    };
    h.run();
    let before = h.state().session.inspect();
    h.get_by_label("Search parts").type_text("Synthetic capacitor");
    h.run();
    add_to_comparison(&mut h, "Synthetic manufacturer · CAP-50V");
    add_to_comparison(&mut h, "Synthetic manufacturer · CAP-16V");
    h.get_by_label("Comparison");
    assert!(h.query_by_label("Parts").is_none(), "the comparison takes the place of the parts list");
    h.get_by_label("Capacitance · 100 nF · 100 nF · Same");
    h.get_by_label("Voltage rating · 50 V · 16 V · Different");
    h.get_by_label("Package · Synthetic package · Synthetic package");
    assert!(h.query_by_label_contains("Suitability").is_none(), "no requirements apply while the filter is off");
    h.state_mut().library_preferences.filter.enabled = true;
    h.run();
    h.get_by_label("Voltage rating · 50 V (meets) · 16 V (fails) · at least 25 V · Different");
    h.get_by_label("Suitability · Meets · Fails");

    click(&mut h, "Close comparison");
    h.get_by_label("Parts");
    h.state_mut().library_preferences.filter.enabled = false;
    h.run();
    add_to_comparison(&mut h, "Synthetic manufacturer · CAP-50V");
    add_to_comparison(&mut h, "Synthetic manufacturer · CAP-UNRATED");
    h.state_mut().library_preferences.filter.enabled = true;
    h.run();
    h.get_by_label("Voltage rating · 50 V (meets) · Unknown · at least 25 V · Unknown");
    h.get_by_label("Suitability · Meets · Unknown");
    assert_eq!(h.state().session.inspect(), before, "comparing leaves the project unchanged");
}

/// Enter on a focused comparison button acts on that button only: it never also confirms the
/// catalog, so the catalog stays open and no placement tool is armed.
#[test]
fn enter_on_a_comparison_button_does_not_place_the_part() {
    let mut h = editor(1600.);
    load_capacitors(&mut h.state_mut().session);
    h.run();
    h.get_by_label("Search parts").type_text("Synthetic capacitor");
    h.run();
    h.get_by_role_and_label(egui::Role::ComboBox, "Manufacturer part").scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::Role::ComboBox, "Manufacturer part").click();
    h.run();
    click(&mut h, "Synthetic manufacturer · CAP-50V");
    h.get_by_label("Add to comparison").scroll_to_me();
    h.run();
    h.get_by_label("Add to comparison").focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().parts.compare.picks.len(), 1, "Enter pressed the focused Add to comparison button");
    assert!(h.state().parts.open, "Enter on Add to comparison closed the catalog");
    assert!(h.state().views.active.schematic.tool.is_none(), "Enter on Add to comparison armed placement");
    add_to_comparison(&mut h, "Synthetic manufacturer · CAP-16V");
    h.get_by_label("Comparison");
    h.get_by_label("Close comparison").focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(h.state().parts.compare.picks.is_empty(), "Enter pressed the focused Close comparison button");
    assert!(h.state().parts.open, "Enter on Close comparison closed the catalog");
    assert!(h.state().views.active.schematic.tool.is_none(), "Enter on Close comparison armed placement");
}

/// A placement filter that requires a voltage rating to be present judges the comparison too:
/// with capacitance exactly 100 nF and voltage rating Present, the unrated capacitor's
/// suitability stays Unknown instead of Meets.
#[test]
fn catalog_comparison_keeps_a_present_filter_on_a_missing_value() {
    use library::{
        filter::{Filter, Parameter},
        parts::Requirement,
    };
    let mut h = editor(1600.);
    let category = load_capacitors(&mut h.state_mut().session);
    let exact = category.fields["fixture:capacitance"].parse_input("100 nF").unwrap();
    h.state_mut().library_preferences.filter = Filter {
        enabled: false,
        category: Some(category),
        parameters: vec![
            Parameter { field: "fixture:capacitance".into(), requirement: Some(Requirement::Exact { value: exact }) },
            Parameter { field: "fixture:voltage-rating".into(), requirement: None },
        ],
        ..Default::default()
    };
    h.run();
    h.get_by_label("Search parts").type_text("Synthetic capacitor");
    h.run();
    add_to_comparison(&mut h, "Synthetic manufacturer · CAP-50V");
    add_to_comparison(&mut h, "Synthetic manufacturer · CAP-UNRATED");
    h.state_mut().library_preferences.filter.enabled = true;
    h.run();
    h.get_by_label("Capacitance · 100 nF (meets) · 100 nF (meets) · 100 nF · Same");
    h.get_by_label("Voltage rating · 50 V (meets) · Unknown · Present · Unknown");
    h.get_by_label("Suitability · Meets · Unknown");
}

/// Right-click the catalog row `label` and pick Add to comparison from its context menu: the
/// menu row that opens over the clicked row, not the button under the selected part's details.
fn add_row_to_comparison(h: &mut egui_kittest::Harness<'static, PcbApp>, label: &str) {
    h.get_by_label(label).scroll_to_me();
    h.run();
    let row = h.get_by_label(label).rect();
    h.get_by_label(label).click_secondary();
    h.run();
    let item = h.query_all_by_label("Add to comparison").map(|node| node.rect()).find(|item| row.x_range().contains(item.left()));
    let item = item.expect("the row menu offers Add to comparison").center();
    h.hover_at(item);
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: item, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run();
    }
}

/// Add to comparison on two catalog rows' context menus compares parts of different libraries
/// and categories: after the second pick the Comparison tab shows each category's specs on its
/// own side and the missing values as Unknown. The Results tab shows the parts again with the
/// pair kept, and the project is not changed.
#[test]
fn catalog_row_menu_compares_parts_of_different_categories_in_a_tab() {
    let mut h = editor(1600.);
    load_capacitors(&mut h.state_mut().session);
    h.state_mut().session.execute(library::sources::LOAD, &json!({"source":"native-parts","documents":native_documents()})).unwrap();
    h.run();
    let before = h.state().session.inspect();
    add_row_to_comparison(&mut h, "Generic resistor");
    assert!(h.query_by_label("Close comparison").is_none(), "one pick does not open the comparison");
    add_row_to_comparison(&mut h, "Synthetic capacitor");
    h.get_by_label("Resistance · Unknown · —");
    h.get_by_label("Capacitance · — · Unknown");
    h.get_by_label("Package · 0603 · Synthetic package");
    click(&mut h, "Results");
    h.get_by_label("Parts");
    h.get_by_label("Generic resistor");
    assert_eq!(h.state().parts.compare.picks.len(), 2, "the Results tab keeps the pair");
    click(&mut h, "Comparison");
    h.get_by_label("Resistance · Unknown · —");
    assert_eq!(h.state().session.inspect(), before, "comparing leaves the project unchanged");
}

/// Two picks from compact catalog tiles open the expanded catalog, where the Comparison tab and
/// Close comparison are shown; compact mode has no room for the comparison table.
#[test]
fn a_second_compact_pick_opens_the_expanded_comparison() {
    let mut h = editor(1600.);
    // Leave space for the package controls above the compact tile grid.
    h.set_size(egui::vec2(1600., 1200.));
    load_capacitors(&mut h.state_mut().session);
    h.state_mut().session.execute(library::sources::LOAD, &json!({"source":"native-parts","documents":native_documents()})).unwrap();
    h.state_mut().parts.mode = Mode::Compact;
    h.run();
    add_row_to_comparison(&mut h, "Generic resistor");
    assert_eq!(h.state().parts.mode, Mode::Compact, "one pick keeps the compact catalog");

    add_row_to_comparison(&mut h, "Synthetic capacitor");
    assert_eq!(h.state().parts.mode, Mode::Expanded, "the second pick opens the expanded catalog");
    h.get_by_label("Close comparison");
    h.get_by_label("Resistance · Unknown · —");
}

/// Enter on a focused Results or Comparison tab switches the tab only: it never also confirms
/// the catalog, so the catalog stays open and no placement tool is armed.
#[test]
fn enter_on_a_comparison_tab_does_not_place_the_part() {
    let mut h = editor(1600.);
    load_capacitors(&mut h.state_mut().session);
    h.run();
    h.get_by_label("Search parts").type_text("Synthetic capacitor");
    h.run();
    add_to_comparison(&mut h, "Synthetic manufacturer · CAP-50V");
    add_to_comparison(&mut h, "Synthetic manufacturer · CAP-16V");
    h.get_by_label("Results").focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(h.state().parts.open, "Enter on the Results tab closed the catalog");
    assert!(h.state().views.active.schematic.tool.is_none(), "Enter on the Results tab armed placement");
    assert!(!h.state().parts.compare.shown, "Enter on the focused Results tab shows the results");
}
