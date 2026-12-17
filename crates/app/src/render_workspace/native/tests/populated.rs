//! Exercise the desktop scene with two packages sharing a real STEP solid.
use super::*;
use pcbcraft_engine::library::{
    parts::{BOUND_PART_FORMAT, Reference},
    sources::{self, NativeSource},
};
use serde_json::Value;
use sha2::{Digest, Sha256};

const BOX: &[u8] = include_bytes!("../../../../../geometry/tests/fixtures/step/box.step");

fn edit(session: &mut Session, id: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(id, &params).unwrap();
}

/// Bind an off-center box to the example package. Both placements use the same record.
fn populated() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    outline(&mut session, [[-30_000_000, -20_000_000], [70_000_000, -20_000_000], [70_000_000, 40_000_000], [-30_000_000, 40_000_000]]);
    let mut docs = sources::Documents::new();
    for path in ["library.json", "symbols/resistor.json", "footprints/resistor-0603.json", "categories/resistor.json", "parts/resistor.json"] {
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/native-parts").join(path);
        docs.insert(path.into(), std::fs::read_to_string(file).unwrap());
    }
    let mut part: Value = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
    part["format"] = json!(BOUND_PART_FORMAT);
    part["packages"]["0603"]["model"] = json!({"kind":"library","definition":{"library":"parts-demo","id":"box","revision":1},
        "alignment":{"offset":{"x_nm":12500000,"y_nm":-10000000,"z_nm":0},"rotation_mdeg":{"x":0,"y":0,"z":90000}}});
    docs.insert("parts/resistor.json".into(), part.to_string());
    docs.insert(
        "models/box.json".into(),
        json!({"format":"pcbcraft-model/1","library":"parts-demo","id":"box","revision":1,
        "name":"Box","license":"CC0-1.0","source":{"kind":"original","reference":"pcbcraft","locator":"tests"},
        "redistribution":"allowed","geometry":{"kind":"step","sha256":format!("{:x}",Sha256::digest(BOX)),"size_bytes":BOX.len()}})
        .to_string(),
    );
    let source = NativeSource::load(&docs).unwrap().with_model_reader(|_| Ok(BOX.to_vec()));
    session.install_library_source("native-parts", Arc::new(source)).unwrap();
    let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let digest = sources::part_digest(session.libraries().resolve_part(&reference).unwrap());
    for x in [0, 40_000_000] {
        edit(
            &mut session,
            "schematic.place_part",
            json!({"library":"parts-demo","definition":"resistor","definition_revision":1,
        "definition_digest":digest,"package":"0603","x_nm":x,"y_nm":0}),
        );
        let component = session.project().unwrap().components().last().unwrap().id();
        edit(&mut session, "pcb.place_assigned_footprint", json!({"component":component,"x_nm":x,"y_nm":0}));
    }
    let footprint = last_footprint(&session);
    edit(&mut session, "pcb.set_footprint_transform", json!({"footprint":footprint,"x_nm":40000000,"y_nm":20000000,"rotation":90,"side":"back"}));
    session
}

fn last_footprint(s: &Session) -> String {
    let p = s.project().unwrap();
    p.board_view(p.board_target().unwrap()).unwrap().footprints().last().unwrap().id
}

/// Build both render paths and compare the presence of their component pass.
fn preview(s: &Session, cache: &mut Option<gpu::PreviewCache>, components: bool) -> Mesh {
    let project = s.snapshot().unwrap();
    let request = Request {
        view: ViewId(0),
        target: project.board_target().unwrap(),
        revision: s.revision(),
        fill_generation: None,
        library_generation: s.libraries().generation(),
        color_generation: 0,
        visible_layers: u128::MAX,
        visibility: Visibility { components, ..Visibility::ALL },
    };
    let input = SceneInput { project, catalog: s.model_catalog(), bodies: None, fill: None, colors: Arc::default() };
    let mesh = build(&input, request, cache).unwrap();
    let trace =
        raytrace::build_scene(&input.project, request, None, &input.colors, mesh.bodies.as_deref(), &solidcraft_render::job::CancelToken::default())
            .unwrap();
    assert_eq!(trace.meshes.iter().any(|m| m.name == "Components"), mesh.bodies.as_ref().is_some_and(|b| b.skipped == 0));
    mesh
}

#[test]
fn linked_and_embedded_models_follow_placement_and_undo() {
    let mut s = populated();
    let mut cache = None;
    let linked = preview(&s, &mut cache, true);
    let mut front = Bounds::EMPTY;
    let mut back = Bounds::EMPTY;
    linked.bodies.as_ref().unwrap().visit(|points, _, _| {
        for p in points {
            if p.z > 0. { front.add(p) } else { back.add(p) }
        }
    });
    let check = |v: Vec3, x: f64, y: f64, z: f64| assert!((v.x - x).abs() < 1e-5 && (v.y - y).abs() < 1e-5 && (v.z - z).abs() < 1e-5, "{v:?}");
    check(front.min, -30., -5., 0.8);
    check(front.max, -10., 25., 10.8);
    check(back.min, 5., -20., -10.8);
    check(back.max, 35., 0., -0.8);
    let bare = preview(&s, &mut cache, false);
    assert!(bare.scene.tris.len() < linked.scene.tris.len());
    edit(&mut s, "project.set_model_storage", json!({"default":"embed"}));
    s.execute(sources::REMOVE, &json!({"source":"native-parts"})).unwrap();
    assert_eq!(preview(&s, &mut cache, true).scene.tris, linked.scene.tris);
    let footprint = last_footprint(&s);
    edit(&mut s, "pcb.set_footprint_transform", json!({"footprint":footprint,"x_nm":40000000,"y_nm":0,"rotation":0,"side":"front"}));
    assert!((preview(&s, &mut cache, true).bounds.min.z + 0.8).abs() < 1e-5);
    s.execute("edit.undo", &Value::Null).unwrap();
    assert_eq!(preview(&s, &mut cache, true).scene.tris, linked.scene.tris);
}

/// A library removal invalidates previously verified bodies without hiding the board.
#[test]
fn missing_link_drops_cached_models() {
    let mut session = populated();
    let mut cache = None;
    let populated = preview(&session, &mut cache, true);
    session.execute(sources::REMOVE, &json!({"source":"native-parts"})).unwrap();
    let missing = preview(&session, &mut cache, true);
    assert_eq!(missing.bodies.unwrap().skipped, 2);
    assert!(!missing.scene.tris.is_empty());
    assert!(missing.scene.tris.len() < populated.scene.tris.len());
}

/// The bundled board must supply its own model bytes to both views in a fresh session.
#[test]
fn demos_render_embedded_colors_offline() {
    for example in &crate::example_projects::EXAMPLES {
        check_embedded_colors(example.id);
    }
}

fn check_embedded_colors(id: &str) {
    let project = crate::example_projects::find(id).unwrap().decode().unwrap();
    let placements = project.placed_models().iter().map(|model| model.placements.len()).sum::<usize>();
    assert_eq!(placements, project.boards().next().unwrap().footprints().count(), "{id}");
    assert!(placements > 0);
    let request = Request {
        view: ViewId(0),
        target: project.board_target().unwrap(),
        revision: 0,
        fill_generation: None,
        library_generation: 0,
        color_generation: 0,
        visible_layers: u128::MAX,
        visibility: Visibility::ALL,
    };
    let input = SceneInput { project, catalog: Session::default().model_catalog(), bodies: None, fill: None, colors: Arc::default() };
    // Use a new in-memory scene cache for each pass, sharing only the on-disk triangles.
    let dir = tempfile::tempdir().unwrap();
    let fresh = || {
        let board = input.project.board_view(request.target).unwrap();
        let mut cache = gpu::PreviewCache::new(&input.project, board, request.revision).unwrap();
        cache.meshes = Some(crate::render_workspace::components::MeshCache(dir.path().to_owned()));
        Some(cache)
    };
    let started = Instant::now();
    let mut frames = Vec::new();
    let mesh = build_progressive(
        &input,
        request,
        &mut fresh(),
        Some(&mut |frame| {
            assert!(frame.bodies.is_none());
            frames.push((started.elapsed(), frame.scene.tris.len()));
        }),
    )
    .unwrap();
    let cold = started.elapsed();
    assert!(!frames.is_empty());
    assert!(frames[0].1 > 0 && frames[0].1 < mesh.scene.tris.len());
    assert!(frames.windows(2).all(|pair| pair[0].1 <= pair[1].1));
    let started = Instant::now();
    let reopened = build(&input, request, &mut fresh()).unwrap();
    eprintln!("{id} intermediate {frames:?}, complete {cold:?}, reopened {:?}", started.elapsed());
    assert_eq!(mesh.scene.tris, reopened.scene.tris);
    assert_eq!(mesh.scene.palette.entries(), reopened.scene.palette.entries());
    assert_eq!(mesh.bodies.as_ref().unwrap().skipped, 0);
    let trace =
        raytrace::build_scene(&input.project, request, None, &input.colors, mesh.bodies.as_deref(), &solidcraft_render::job::CancelToken::default())
            .unwrap();
    let colors: std::collections::BTreeSet<_> = trace.meshes.iter().filter(|m| m.name.starts_with("Components")).map(|m| m.color).collect();
    assert!(colors.len() > 1, "expected multiple component colors, got {colors:?}");
    for [r, g, b] in colors {
        assert!(mesh.scene.palette.entries().contains(&[r, g, b, 255]));
    }
}
