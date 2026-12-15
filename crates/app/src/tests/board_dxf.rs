//! The Export DXF window against the command agents use.
use super::{board_views::board_harness, *};
use pcbcraft_engine::board::{dxf::EXPORT_DXF, setup::LayerPurpose};
use serde_json::{Value, json};

/// Initialize a two-layer setup, draw a closed outline and open PCB Layout's Manufacture tab.
fn dxf_harness<'a>() -> Harness<'a, PcbApp> {
    let mut h = board_harness();
    let edit = |h: &mut Harness<'_, PcbApp>, id: &str, mut params: Value| {
        params["expected_revision"] = json!(h.state().session.revision());
        h.state_mut().run(id, &params);
        assert!(h.state().message.is_none(), "{id}: {:?}", h.state().message);
    };
    edit(&mut h, pcbcraft_engine::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2, "resolve_existing_footprints":true}));
    let outline = layer(&h, LayerPurpose::Outline);
    let points = [[-20_000_000, -20_000_000], [20_000_000, -20_000_000], [20_000_000, 20_000_000], [-20_000_000, 20_000_000]]
        .map(|[x, y]| json!({"x_nm":x,"y_nm":y}));
    edit(&mut h, "pcb.add_drawing", json!({"layer":outline,"points":points,"closed":true}));
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click_tab(&mut h, "Manufacture");
    h
}

fn layer(h: &Harness<'_, PcbApp>, purpose: LayerPurpose) -> uuid::Uuid {
    let project = h.state().session.project().unwrap();
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    board.dxf_layers().into_iter().find(|layer| layer.purpose == purpose).unwrap().id
}

/// The window starts with the Board Outline and holes, writes what `pcb.export_dxf` writes for
/// the same choices, and edits nothing.
#[test]
fn export_dxf_saves_the_drawing_the_command_writes() {
    let mut h = dxf_harness();
    let outline = layer(&h, LayerPurpose::Outline);
    let revision = h.state().session.revision();
    let expected = h.state_mut().session.execute(EXPORT_DXF, &json!({"layers":[outline],"units":"inch"})).unwrap();
    click_ribbon(&mut h, "Export board layers as DXF", "Fabrication", "Export DXF");
    assert!(matches!(h.state().dialog, Dialog::Dxf(_)));
    h.get_by_role_and_label(egui::Role::ComboBox, "Units").click();
    h.run();
    click(&mut h, "Inches");
    click(&mut h, "Export");
    assert_eq!(h.state().message, None);
    let (name, bytes) = h.state().fabrication_exports.captured_file.clone().unwrap();
    let file = &expected["dxf"]["files"][0];
    assert_eq!(name, file["name"].as_str().unwrap());
    assert_eq!(bytes, file["contents"].as_str().unwrap().as_bytes());
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.revision(), revision);
}

/// One file per layer is saved as a ZIP when there are several.
#[test]
fn separate_layers_are_saved_as_a_zip() {
    let mut h = dxf_harness();
    click_ribbon(&mut h, "Export board layers as DXF", "Fabrication", "Export DXF");
    click(&mut h, "Select all");
    h.get_by_role_and_label(egui::Role::ComboBox, "Files").click();
    h.run();
    click(&mut h, "One file per layer");
    click(&mut h, "Export");
    let (name, bytes) = h.state().fabrication_exports.captured_file.clone().unwrap();
    assert!(name.ends_with("-DXF.zip"), "{name}");
    assert!(bytes.starts_with(b"PK"));
}

/// One file per layer with a single file chosen saves that DXF itself, not a ZIP, and the
/// window says that only several files are packaged.
#[test]
fn one_separate_file_is_saved_as_a_dxf() {
    let mut h = dxf_harness();
    click_ribbon(&mut h, "Export board layers as DXF", "Fabrication", "Export DXF");
    click(&mut h, "Holes");
    h.get_by_role_and_label(egui::Role::ComboBox, "Files").click();
    h.run();
    click(&mut h, "One file per layer");
    assert!(h.query_by_label("Several files are saved as one ZIP; a single file is saved as DXF.").is_some());
    click(&mut h, "Export");
    let (name, bytes) = h.state().fabrication_exports.captured_file.clone().unwrap();
    assert!(name.ends_with(".dxf"), "{name}");
    assert!(!bytes.starts_with(b"PK"));
}

/// Nothing chosen disables Export, and a bad coordinate or a refusal is shown in the window.
#[test]
fn export_dxf_explains_what_it_cannot_write() {
    let mut h = dxf_harness();
    click_ribbon(&mut h, "Export board layers as DXF", "Fabrication", "Export DXF");
    click(&mut h, "Clear layers");
    click(&mut h, "Holes");
    assert!(h.get_by_label("Export").accesskit_node().is_disabled());
    assert!(h.query_by_label("Choose at least one layer or the holes.").is_some());
    click(&mut h, "Holes");
    h.get_by_role_and_label(egui::Role::ComboBox, "Origin").click();
    h.run();
    click(&mut h, "Fixed point");
    h.get_by_role_and_label(egui::Role::TextInput, "Origin X (mm)").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run();
    h.get_by_role_and_label(egui::Role::TextInput, "Origin X (mm)").type_text("wide");
    h.run();
    assert!(h.get_by_label("Export").accesskit_node().is_disabled());
    assert!(h.query_by_label_contains("Origin X:").is_some());
    assert!(h.state().fabrication_exports.captured_file.is_none());
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
}
