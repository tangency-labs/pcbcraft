#![allow(clippy::unwrap_used, clippy::panic)]
use super::*;
use egui_kittest::{Harness, kittest::Queryable};
use pcbcraft_engine::{authoring::publishing::new_library, library::model_import};
use serde_json::{Value, json};
use std::{
    path::Path,
    time::{Duration, Instant},
};

pub(super) const BOX: &[u8] = include_bytes!("../../../geometry/tests/fixtures/step/box.step");
const CYLINDER: &[u8] = include_bytes!("../../../geometry/tests/fixtures/step/cylinder.step");

/// Generate the exact library through shared import/publication APIs, with no usable provenance path.
pub(super) fn fixture() -> (PcbApp, tempfile::TempDir, Vec<Input>) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("library");
    let manifest = new_library("preview", "Preview", "MIT").unwrap();
    pcbcraft_storage::library::publishing::create(&root, &manifest).unwrap();
    let mut records = Vec::new();
    for (name, bytes) in [("Box", BOX), ("Cylinder", CYLINDER)] {
        let metadata = model_import::Metadata::parse(&json!({"name":name,"license":"CC0-1.0","redistribution":"allowed",
            "source":{"kind":"original","reference":"pcbcraft","locator":"not-a-readable-path.step"}}))
        .unwrap();
        let prepared = model_import::prepare(bytes, &metadata, &pcbcraft_storage::library::load(&root).unwrap(), &manifest, 0, None, false).unwrap();
        pcbcraft_storage::library::publishing::publish(&root, &prepared).unwrap();
        records.push(Arc::new(prepared.record().clone()));
    }
    let mut app = PcbApp::default();
    app.session.apply("project.new", &json!({})).unwrap();
    let source = Arc::new(pcbcraft_storage::library::load(&root).unwrap());
    let inputs = records
        .into_iter()
        .map(|record| Input {
            embedded: None,
            package: None,
            source: "preview-source".into(),
            root: root.clone(),
            key: source.items().iter().find(|item| item.model().as_deref() == Some(record.as_ref())).unwrap().key.clone(),
            record,
        })
        .collect();
    app.session.install_library_source("preview-source", source).unwrap();
    app.library_sources.registered.push(crate::native_sources::Registration {
        source: "preview-source".into(),
        path: root.to_str().unwrap().into(),
        name: "Preview".into(),
        writable: true,
    });
    app.place_library_workspace(&egui::Context::default(), pcbcraft_chrome::workspace::Placement::Here).unwrap();
    (app, temp, inputs)
}

fn harness(app: PcbApp) -> Harness<'static, PcbApp> {
    Harness::builder().with_max_steps(64).with_size(vec2(1800.0, 1000.0)).build_ui_state(
        |ui, app: &mut PcbApp| {
            app.poll_model_previews(ui.ctx());
            app.frame(ui);
        },
        app,
    )
}

fn select(h: &mut Harness<'_, PcbApp>, input: &Input) {
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id();
    h.state_mut().run_window_command(&ctx, "app.library_browse", &json!({"view":view.0,"source":input.source,"type":0,"item":input.key.id})).unwrap();
    h.step();
}

fn inspect(h: &Harness<'_, PcbApp>) -> Value {
    h.state().views.active.library.as_ref().unwrap().model_preview.inspect()
}

/// Bound asynchronous tests to three seconds without assuming filesystem/kernel scheduling speed.
fn settle(h: &mut Harness<'_, PcbApp>, status: &str) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while inspect(h)["status"] == "loading" && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
        h.step();
    }
    assert_eq!(inspect(h)["status"], status, "{}", inspect(h));
}

fn asset(input: &Input) -> std::path::PathBuf {
    input.root.join(format!("models/assets/{}.step", input.record.geometry.sha256))
}

#[test]
fn saved_models_fit_and_controls_leave_project_and_assets_unchanged() {
    let (app, _temp, inputs) = fixture();
    let snapshot = app.session.snapshot().unwrap();
    let before = std::fs::read(asset(&inputs[0])).unwrap();
    let mut h = harness(app);
    select(&mut h, &inputs[0]);
    settle(&mut h, "ready");
    assert_eq!(inspect(&h)["bounds_mm"], json!([[-5.0, 2.5, 0.0], [25.0, 22.5, 10.0]]));
    assert!(inspect(&h)["triangles"].as_u64().unwrap() >= 12);
    let camera = inspect(&h)["camera"].clone();
    h.get_by_label("Zoom in 3D model preview").click();
    h.run();
    assert_ne!(inspect(&h)["camera"], camera);
    h.get_by_label("Fit 3D model preview").click();
    h.run();
    assert_eq!(inspect(&h)["camera"], camera);
    let canvas = h.get_by_label("3D model preview").rect();
    h.hover_at(canvas.center());
    h.event(egui::Event::MouseWheel {
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, 80.0),
        modifiers: egui::Modifiers::NONE,
    });
    h.run();
    assert_ne!(inspect(&h)["camera"], camera);
    assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
    assert_eq!(std::fs::read(asset(&inputs[0])).unwrap(), before);
    select(&mut h, &inputs[1]);
    settle(&mut h, "ready");
    let bounds = inspect(&h)["bounds_mm"].clone();
    assert_eq!(bounds[0][2], 1.0);
    assert_eq!(bounds[1][2], 13.0);
}

#[test]
fn missing_asset_keeps_metadata_and_retry_can_recover() {
    let (app, _temp, inputs) = fixture();
    let path = asset(&inputs[0]);
    std::fs::remove_file(&path).unwrap();
    let mut h = harness(app);
    select(&mut h, &inputs[0]);
    settle(&mut h, "error");
    assert!(inspect(&h)["error"].as_str().unwrap().contains("missing"));
    assert!(h.query_by_label("CC0-1.0").is_some());
    std::fs::write(&path, BOX).unwrap();
    h.get_by_label("Retry").click();
    h.run();
    settle(&mut h, "ready");
}

#[test]
fn unchanged_navigation_keeps_loaded_scene_and_camera_without_reading_asset_again() {
    let (app, _temp, inputs) = fixture();
    let mut h = harness(app);
    select(&mut h, &inputs[0]);
    settle(&mut h, "ready");
    h.get_by_label("Zoom in 3D model preview").click();
    h.run();
    let before = inspect(&h);
    let scene = h.state().views.active.library.as_ref().unwrap().model_preview.displayed.as_ref().unwrap().scene.clone();
    // A re-read would now fail, so retaining status alone cannot mask a hidden reload.
    std::fs::remove_file(asset(&inputs[0])).unwrap();
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id();
    h.state_mut().run_window_command(&ctx, "app.library_browse", &json!({"view":view.0,"query":""})).unwrap();
    assert_eq!(inspect(&h), before);
    h.step();
    assert_eq!(inspect(&h), before);
    let retained = &h.state().views.active.library.as_ref().unwrap().model_preview.displayed.as_ref().unwrap().scene;
    assert!(Arc::ptr_eq(&scene, retained));
    select(&mut h, &inputs[1]);
    settle(&mut h, "ready");
    select(&mut h, &inputs[0]);
    settle(&mut h, "error");
}

#[test]
fn superseded_request_and_removed_registration_cannot_publish_old_geometry() {
    let (app, _temp, inputs) = fixture();
    let mut h = harness(app);
    select(&mut h, &inputs[0]);
    select(&mut h, &inputs[1]);
    settle(&mut h, "ready");
    assert_eq!(inspect(&h)["selected"]["id"], inputs[1].key.id);
    select(&mut h, &inputs[0]);
    h.state_mut().library_sources.registered.clear();
    h.step();
    assert_eq!(inspect(&h)["status"], "error");
    assert!(inspect(&h)["triangles"].is_null());
    // Let a discarded completion retire, then verify it cannot replace the error state.
    std::thread::sleep(Duration::from_millis(30));
    h.step();
    assert_eq!(inspect(&h)["status"], "error");
}

#[test]
fn pane_clones_have_independent_camera_and_request_authority() {
    let (_app, _temp, inputs) = fixture();
    let mut state = State::default();
    state.select(Some(inputs[0].clone()));
    state.ticket = Some(4);
    state.camera.zoom_at(0.5, None);
    let fork = state.clone();
    assert!(fork.ticket.is_none() && fork.input.is_none() && fork.displayed.is_none());
    assert_ne!(fork.inspect()["camera"], state.inspect()["camera"]);
}

#[test]
fn late_completion_cannot_overwrite_newer_ticket_or_changed_source() {
    let (_app, _temp, inputs) = fixture();
    let mut state = State::default();
    state.select(Some(inputs[0].clone()));
    state.ticket = Some(10);
    state.complete(9, &inputs[0], Some(&inputs[0]), Err("old failure".into()));
    assert_eq!(state.ticket, Some(10));
    assert!(state.error.is_none());
    let mut relocated = inputs[0].clone();
    relocated.root = relocated.root.join("relocated");
    state.complete(10, &inputs[0], Some(&relocated), Err("old failure".into()));
    assert!(state.ticket.is_none() && state.error.is_none() && state.displayed.is_none());
    state.select(Some(inputs[1].clone()));
    state.ticket = Some(11);
    state.complete(10, &inputs[0], Some(&inputs[1]), Err("old failure".into()));
    assert_eq!(state.ticket, Some(11));
    assert!(state.error.is_none());
}

#[test]
fn geometry_respects_units_assembly_placements_and_source_frame() {
    use pcbcraft_engine::library::parts::{PointNm, SourceFrame, UpAxis};
    let (_app, _temp, inputs) = fixture();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../geometry/tests/fixtures/step");
    let expected: Value = serde_json::from_slice(&std::fs::read(dir.join("expected.json")).unwrap()).unwrap();
    for item in expected["fixtures"].as_array().unwrap() {
        let name = item["file"].as_str().unwrap();
        let mesh = geometry::build(&std::fs::read(dir.join(name)).unwrap(), &inputs[0].record).unwrap();
        for (point, key) in [(mesh.bounds.min, "min_nm"), (mesh.bounds.max, "max_nm")] {
            for (actual, wanted) in [point.x, point.y, point.z].into_iter().zip(item[key].as_array().unwrap()) {
                // Curved tessellation may stop within the chosen 10 µm chord error.
                assert!((actual * 1_000_000.0 - wanted.as_f64().unwrap()).abs() < 11_000.0, "{name}: {actual} vs {wanted}");
            }
        }
    }
    let mut record = (*inputs[0].record).clone();
    record.source_frame =
        Some(SourceFrame { up_axis: Some(UpAxis::Y), origin_offset: Some(PointNm { x_nm: 1_000_000, y_nm: 2_000_000, z_nm: 3_000_000 }) });
    let mesh = geometry::build(BOX, &record).unwrap();
    assert_eq!([mesh.bounds.min.x, mesh.bounds.min.y, mesh.bounds.min.z], [-4.0, -8.0, 5.5]);
    assert_eq!([mesh.bounds.max.x, mesh.bounds.max.y, mesh.bounds.max.z], [26.0, 2.0, 25.5]);
    assert!(geometry::build(b"not STEP", &record).is_err());
}

/// A translated model moves relative to the fixed copper, using board-space units.
#[test]
fn aligned_preview_keeps_mounting_pads_at_the_origin() {
    let (app, _temp, inputs) = fixture();
    let footprint = app.session.libraries().footprint("basic-components", "header-1x02-254", 3).unwrap();
    let package = PackagePreview {
        footprint,
        alignment: Some(pcbcraft_engine::library::parts::Alignment {
            offset: Some(pcbcraft_engine::library::parts::PointNm { x_nm: 50_000_000, y_nm: 0, z_nm: 2_000_000 }),
            rotation_mdeg: None,
        }),
    };
    let record = &inputs[0].record;
    let model = geometry::build(BOX, record).unwrap();
    let result = geometry::package_mesh(&geometry::Body::read(BOX, record.clone()).unwrap(), &package).unwrap();
    assert!(result.triangles > model.triangles);
    assert!(result.bounds.min.x < 0.);
    assert!((result.bounds.min.z + 0.445).abs() < 1e-6);
    assert!((result.bounds.max.x - model.bounds.max.x - 50.).abs() < 1e-6);
    assert!((result.bounds.max.z - model.bounds.max.z - 2.).abs() < 1e-6);
}

#[test]
fn project_package_previews_embedded_step_without_a_folder_library() {
    let mut app = PcbApp::default();
    let project = crate::example_projects::find("sensor-node").unwrap().decode().unwrap();
    let component = project.components().find(|c| c.part.as_ref().is_some_and(|p| p.resolved.definition.id == "bme280")).unwrap().id();
    app.session.open_snapshot(project);
    app.edit_placed_package(&egui::Context::default(), &component).unwrap();
    let mut h = harness(app);
    h.step();
    settle(&mut h, "ready");
    assert_eq!(inspect(&h)["selected"]["id"], "bme280");
    assert!(inspect(&h)["triangles"].as_u64().unwrap() > 0);
}

#[test]
fn bundled_chip_models_have_verified_renderable_step_bodies() {
    let catalog = pcbcraft_engine::library::sources::Catalog::bundled();
    for kind in ["resistor", "capacitor"] {
        for size in ["0402", "0603", "0805", "1206"] {
            let id = format!("chip-{kind}-{size}");
            let model = catalog
                .source_items("bundled-basic-components")
                .iter()
                .filter_map(|i| i.model())
                .find(|r| r.id == id)
                .unwrap_or_else(|| panic!("missing {id}"));
            let bytes = catalog.model_asset(&model).unwrap();
            assert!(geometry::build(&bytes, &model).unwrap().triangles >= 36);
        }
    }
}

#[test]
fn browse_generic_package_and_bundled_model_without_source_folders() {
    let mut app = PcbApp::default();
    app.session.open_snapshot(crate::example_projects::find("sensor-node").unwrap().decode().unwrap());
    app.place_library_workspace(&egui::Context::default(), pcbcraft_chrome::workspace::Placement::Here).unwrap();
    let mut h = harness(app);
    let ctx = h.ctx.clone();
    let view = h.state().views.active.id().0;
    for (params, expected) in [
        (json!({"view":view,"scope":"project","library":"pcbcraft-demos","type":3,"item":"lp5907"}), "sot-23-5"),
        (json!({"view":view,"source":"bundled-basic-components","type":5,"item":"chip-resistor-0603"}), "chip-resistor-0603"),
    ] {
        h.state_mut().run_window_command(&ctx, "app.library_browse", &params).unwrap();
        h.step();
        settle(&mut h, "ready");
        assert_eq!(inspect(&h)["selected"]["id"], expected);
    }
}

/// Closing or replacing the project keeps a part draft usable without borrowing another project's assets.
#[test]
fn package_draft_uses_installed_model_after_project_close_or_replacement() {
    let mut app = PcbApp::default();
    app.session.apply("project.new", &json!({})).unwrap();
    let part = app
        .session
        .libraries()
        .source_items("bundled-basic-components")
        .iter()
        .find(|item| item.key.id == "smd-resistor-0603")
        .unwrap()
        .part()
        .unwrap();
    let record = pcbcraft_engine::part_authoring::Record::Part((*part).clone());
    let id = app.library_editors.open_part(record, true, None).unwrap();
    let doc = app.library_editors.parts.get_mut(&id).unwrap();
    doc.project = Some(app.session.project().unwrap().id());
    doc.package = Some("0603".into());
    app.session.close_project();
    app.place_part_document(&egui::Context::default(), id).unwrap();
    let view = app.views.active.id();
    let input = app.model_preview_input(view).unwrap();
    assert_eq!(input.source, "bundled-basic-components");
    assert_eq!(input.record.id, "chip-resistor-0603");
    assert!(input.package.is_some());
    app.session.apply("project.new", &json!({})).unwrap();
    assert_eq!(app.model_preview_input(view).unwrap().source, input.source);
}
