//! Compare inspection with the actual component placement path, before viewport centering.
use std::sync::Arc;

use pcbcraft_engine::{
    INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP, SET_FOOTPRINT_TRANSFORM, Session,
    library::{
        parts::{BOUND_PART_FORMAT, Reference},
        sources::{self, NativeSource},
    },
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use solidcore_record::Vec3;

use super::components::pose;

const BOX: &[u8] = include_bytes!("../../geometry/tests/fixtures/step/box.step");
const THICKNESS: i64 = 1_600_000;

fn edit(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"));
}

/// Pin a nontrivial package alignment with an optional Y-up file frame and origin shift.
fn package(y_up: bool) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    edit(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers": 2}));
    let mut docs = sources::Documents::new();
    for path in ["library.json", "symbols/resistor.json", "footprints/resistor-0603.json", "categories/resistor.json", "parts/resistor.json"] {
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/native-parts").join(path);
        docs.insert(path.into(), std::fs::read_to_string(file).unwrap());
    }
    let mut part: Value = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
    part["format"] = json!(BOUND_PART_FORMAT);
    part["packages"]["0603"]["model"] = json!({
        "kind": "library", "definition": {"library": "parts-demo", "id": "box", "revision": 1},
        "alignment": {"offset": {"x_nm": 1_000_000, "y_nm": 2_000_000, "z_nm": 500_000}, "rotation_mdeg": {"x": 0, "y": 0, "z": 90_000}}
    });
    docs.insert("parts/resistor.json".into(), part.to_string());
    let mut model = json!({
        "format": "pcbcraft-model/1", "library": "parts-demo", "id": "box", "revision": 1, "name": "Box",
        "license": "CC0-1.0", "source": {"kind": "original", "reference": "pcbcraft", "locator": "tests"},
        "redistribution": "allowed", "geometry": {"kind": "step", "sha256": format!("{:x}", Sha256::digest(BOX)), "size_bytes": BOX.len()}
    });
    if y_up {
        model["source_frame"] = json!({"up_axis": "y", "origin_offset": {"x_nm": 250_000, "y_nm": -400_000, "z_nm": 125_000}});
    }
    docs.insert("models/box.json".into(), model.to_string());
    let source = NativeSource::load(&docs).unwrap().with_model_reader(|_| panic!("pose inspection read the STEP payload"));
    session.install_library_source("native-parts", Arc::new(source)).unwrap();
    let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let digest = sources::part_digest(session.libraries().resolve_part(&reference).unwrap());
    edit(
        &mut session,
        "schematic.place_part",
        json!({"library": "parts-demo", "definition": "resistor", "definition_revision": 1, "definition_digest": digest,
            "package": "0603", "x_nm": 0, "y_nm": 0}),
    );
    let component = session.project().unwrap().components().last().unwrap().id();
    edit(&mut session, "pcb.place_assigned_footprint", json!({"component": component, "x_nm": 0, "y_nm": 0}));
    session
}

fn imported() -> Session {
    use pcbcraft_storage::kicad::{ModelOptions, import_with_models};
    let source = tempfile::tempdir().unwrap();
    let path = source.path().join("Board.kicad_pcb");
    std::fs::write(source.path().join("body.step"), BOX).unwrap();
    std::fs::write(
        &path,
        r#"(kicad_pcb (version 20260206)
        (footprint "Demo:Body" (layer "F.Cu") (at 10 10) (attr board_only) (property "Reference" "H1")
          (pad "1" smd circle (at 0 0) (size 0.4 0.4) (layers "F.Cu"))
          (model "body.step" (offset (xyz 1 2 0.5)) (scale (xyz 1 1.5 2)) (rotate (xyz 20 30 40)))))"#,
    )
    .unwrap();
    let project = import_with_models(&path, None, None, Some(&ModelOptions { embed: true, directories: Vec::new() })).unwrap().project;
    let mut session = Session::default();
    session.open_snapshot(project);
    session
}

/// Probe the file origin and a full basis so a wrong axis, scale or side turn cannot hide
/// behind a matching translation. The renderer applies the record frame before `pose`.
#[test]
fn inspected_world_pose_matches_rendered_package_y_up_and_imported_bodies_on_both_sides() {
    for (mut session, y_up, kicad) in [(package(false), false, false), (package(true), true, false), (imported(), false, true)] {
        let mut setup = session.inspect()["project"]["board"]["setup"].clone();
        setup["stackup"]["finished_thickness_nm"] = json!(THICKNESS);
        edit(&mut session, SET_BOARD_SETUP, json!({"setup": setup}));
        let id = session.project().unwrap().placed_models()[0].placements[0].footprint();
        for (side, rotation) in [("front", 90), ("back", 180)] {
            edit(
                &mut session,
                SET_FOOTPRINT_TRANSFORM,
                json!({"footprint": id, "x_nm": 10_000_000, "y_nm": 10_000_000, "rotation": rotation, "side": side}),
            );
            let models = session.project().unwrap().placed_models();
            let model = &models[0];
            let placement = model.placements[0];
            assert_eq!(placement.bottom, side == "back");
            assert_eq!(placement.kicad_rotation, kicad);
            assert_eq!(placement.scale_ppm.is_some(), kicad);
            assert_eq!(model.record.source_frame.is_some(), y_up);
            assert!(placement.alignment.is_some());
            let render = pose(placement, THICKNESS, Vec3::new(0., 0., 0.));
            let report = session.inspect();
            let world = &report["project"]["board"]["footprints"][0]["model"]["world_pose"];
            let origin: [i64; 3] = serde_json::from_value(world["translation_nm"].clone()).unwrap();
            let axes: [[f64; 3]; 3] = serde_json::from_value(world["axes"].clone()).unwrap();
            for point in [[0; 3], [1_000_000, 0, 0], [0, 1_000_000, 0], [0, 0, 1_000_000]] {
                let rendered = render(crate::model_frame::point(point, &model.record));
                for (i, mm) in [rendered.x, rendered.y, rendered.z].into_iter().enumerate() {
                    let nm = origin[i] as f64 + (0..3).map(|j| point[j] as f64 * axes[j][i]).sum::<f64>();
                    assert!((mm * 1e6 - nm).abs() <= 1., "{side} Y-up={y_up} imported={kicad} {point:?} axis {i}: {mm} mm vs {nm} nm");
                }
            }
        }
    }
}
