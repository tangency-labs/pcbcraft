use super::*;
use egui_kittest::kittest::Queryable;
use pcbcraft_engine::{
    Session,
    authoring::{Action, Item, Kind, Primitive, publishing},
    library_graphics::{Geometry, Graphic},
    persistence::{ENTRY_POINT, decode_documents, encode_documents},
    schematic::{AlternatePinFunction, ElectricalType, GRID_NM, MAX_CENTER_NM, Shape},
    selection::Selection,
};
use serde_json::Value;
use std::sync::Arc;

const SIDE: usize = 64;

/// Build one pinned symbol through normal commands, then expand a synthetic in-memory native
/// fixture in one pass. The production decoder validates every placement and stable ID.
fn project_with_alternate(alternate: &str, placements: usize) -> Arc<pcbcraft_engine::Project> {
    let item = Item::new(Kind::Symbol).unwrap();
    let mut primitive = item.objects[&1].clone();
    let Primitive::Pin { name, alternates, .. } = &mut primitive else { panic!("expected starter pin") };
    *name = Some("GPIO".into());
    *alternates = vec![AlternatePinFunction { name: alternate.into(), electrical_type: ElectricalType::Input }];
    let mut editor = pcbcraft_engine::authoring::Session::new(item, false).unwrap();
    editor.execute(0, Action::Replace { object: 1, primitive }).unwrap();
    let manifest = publishing::new_library("large-fixture", "Synthetic fixture", "MIT OR Apache-2.0").unwrap();
    let published = publishing::prepare_copy(editor.snapshot(), &manifest).unwrap();
    let item = published.item();
    let mut library = published.documents().clone();
    library.insert("library.json".into(), manifest);
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    session.execute("library.load_source", &json!({"source":"fixture","documents":library})).unwrap();
    // The loaded catalog adds portable provenance, which is part of the placement digest.
    let symbol = session.libraries().symbol(&item.library, &item.id, item.revision).unwrap();
    let digest = pcbcraft_engine::library::sources::symbol_digest(&symbol).unwrap();
    session.apply(pcbcraft_engine::PLACE_SYMBOL, &json!({"library":item.library,"definition":item.id,"definition_revision":item.revision,"definition_digest":digest,"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let snapshot = session.snapshot().unwrap();
    if placements == 1 {
        return snapshot;
    }
    let mut docs = encode_documents(snapshot).unwrap();
    let mut entry: Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
    let path = entry["sheets"][0]["file"].as_str().unwrap().to_owned();
    let mut sheet: Value = serde_json::from_slice(&docs[&path]).unwrap();
    let component = entry["components"][0].clone();
    let symbol = sheet["symbols"][0].clone();
    let reference = component["reference"].as_str().unwrap();
    let prefix = reference.trim_end_matches(|c: char| c.is_ascii_digit());
    for index in 1..placements {
        let component_id = 2 * index + 1;
        let mut part = component.clone();
        part["id"] = json!(component_id);
        part["reference_number"] = json!(index + 1);
        part["reference"] = json!(format!("{prefix}{}", index + 1));
        // Every saved part and placement holds its own permanent UUID.
        part["uuid"] = json!(uuid::Uuid::from_u128(0xa000_0000 + index as u128).to_string());
        entry["components"].as_array_mut().unwrap().push(part);
        let mut placement = symbol.clone();
        placement["id"] = json!(component_id + 1);
        placement["component"] = json!(component_id);
        placement["uuid"] = json!(uuid::Uuid::from_u128(0xb000_0000 + index as u128).to_string());
        let x = (index % SIDE) as i64 * 10 * GRID_NM;
        let y = (index / SIDE) as i64 * 10 * GRID_NM;
        assert!(x.max(y) <= MAX_CENTER_NM);
        placement["x_nm"] = json!(x);
        placement["y_nm"] = json!(y);
        sheet["symbols"].as_array_mut().unwrap().push(placement);
    }
    entry["numeric_id_high_water"] = json!(2 * placements);
    docs.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
    docs.insert(path, serde_json::to_vec(&sheet).unwrap());
    decode_documents(&docs).unwrap()
}

/// The live properties frame resolves the last placement by address. The same canvas projection
/// used to paint pin labels produces only one graphic list in a tightly clipped viewport.
#[test]
fn pin_functions_modal_and_canvas_project_one_visible_owner_in_large_sheet() {
    let project = project_with_alternate("ADC_IN", SIDE * SIDE);
    assert_eq!(project.symbols().len(), SIDE * SIDE);
    let last = project.symbols().last().unwrap();
    let id = last.id();
    let part = last.component_id();
    let mut h = crate::tests::harness();
    {
        let app = h.state_mut();
        app.session.open_snapshot(project);
        // The public command addresses the part by UUID; the editor maps its display address.
        let request = json!({"target":{"part":part,"terminal":"1"},"function":"ADC_IN","expected_revision":app.session.revision()});
        let request = app.session.project().unwrap().editor_command_params(pcbcraft_engine::pin_functions::SET, &request).into_owned();
        assert_ne!(request["target"]["part"], json!(part));
        app.session.apply(pcbcraft_engine::pin_functions::SET, &request).unwrap();
        let sheet = app.session.project().unwrap().sheet_target();
        app.views.active.open_document(crate::editor_view::DocumentTarget::Sheet(sheet), &app.session);
        app.home = false;
        app.browser.open = false;
        app.properties_open = false;
        app.views.active.schematic.selection = Selection::one_symbol(id.clone());
        let mut edit = app.read_property_edit().unwrap();
        edit.tab = Tab::Terminals;
        app.dialog = crate::Dialog::EditFields(Box::new(edit));
    }
    h.run();
    PIN_MODAL_LOOKUPS.set(0);
    h.step();
    assert!((1..=4).contains(&PIN_MODAL_LOOKUPS.get()), "one indexed owner query per modal render, including any egui layout passes");
    h.get_by_label("input");
    assert_eq!(h.get_by_role_and_label(egui::Role::ComboBox, "Pin function for terminal 1").value().as_deref(), Some("ADC_IN"));

    let project = h.state().session.project().unwrap();
    let target = project.symbol(&id).unwrap().position;
    let visible = egui::Rect::from_center_size(egui::Pos2::ZERO, egui::vec2(2., 2.));
    let projected: Vec<_> = project
        .symbols()
        .iter()
        .filter_map(|symbol| {
            let center = egui::pos2(
                (symbol.position.x_nm - target.x_nm) as f32 / GRID_NM as f32,
                (symbol.position.y_nm - target.y_nm) as f32 / GRID_NM as f32,
            );
            crate::schematic_canvas::visible_symbol_graphics(&h.ctx, project, symbol, center, visible, 1.)
        })
        .collect();
    assert_eq!(projected.len(), 1);
    let names = |shapes: &[Shape], wanted: &str| {
        shapes.iter().filter(|shape| matches!(shape, Shape::Graphic(Graphic { geometry: Geometry::Text { text, .. }, .. }) if text == wanted)).count()
    };
    assert_eq!(names(&projected[0], "ADC_IN"), 1);
    assert_eq!(names(&projected[0], "GPIO"), 0);
}

/// A selected alternate can reach the viewport while the default drawing and even the
/// expanded culling rectangle are disjoint. Measuring every candidate name once lets the
/// same cached unit serve the placement before and after choosing the alternate.
#[test]
fn alternate_pin_name_keeps_the_symbol_drawn_at_the_canvas_edge() {
    let alternate = "M".repeat(32);
    let project = project_with_alternate(&alternate, 1);
    let symbol = &project.symbols()[0];
    let part = symbol.component_id();
    let step = pcbcraft_chrome::theme::SCHEMATIC_GRID_SPACING;
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400., 200.));
    let visible = rect.expand((step * 5.).max(pcbcraft_chrome::theme::SCHEMATIC_FIT_MARGIN));
    let defaults = crate::schematic_canvas::grid_bounds(symbol.unit_definition(), 0, false);
    let center = egui::pos2(visible.left() - defaults.right() * step - 1., rect.center().y);
    assert!(center.x + defaults.right() * step < visible.left());

    let ctx = egui::Context::default();
    crate::schematic_canvas::UNTURNED_BOUNDS.set(0);
    assert!(crate::schematic_canvas::visible_symbol_graphics(&ctx, &project, symbol, center, visible, step).is_some());

    let mut session = Session::default();
    session.open_snapshot(project);
    session
        .apply(
            pcbcraft_engine::pin_functions::SET,
            &json!({"target":{"part":part,"terminal":"1"},"function":alternate,"expected_revision":session.revision()}),
        )
        .unwrap();
    let project = session.snapshot().unwrap();
    let symbol = &project.symbols()[0];
    let labels = crate::schematic_canvas::visible_symbol_graphics(&ctx, &project, symbol, center, visible, step).unwrap();
    let ink = labels.into_iter().find_map(|shape| {
        let Shape::Graphic(graphic) = shape else { return None };
        matches!(&graphic.geometry, Geometry::Text { text, .. } if text == &alternate).then_some(graphic)
    });
    let right = ink.unwrap().paths().into_iter().flatten().map(|point| point.x_nm).max().unwrap();
    assert!(center.x + right as f32 / GRID_NM as f32 * step > rect.left(), "the alternate name must reach beyond the margin into the canvas");
    assert_eq!(crate::schematic_canvas::UNTURNED_BOUNDS.get(), 1);
}
