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

/// A new project with a board, populated as [`populate`] does.
fn populated() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    populate(&mut session);
    session
}

/// Outline the open project's board and place two resistors that bind an off-center box to the
/// example package; both placements use the same record. The second is moved to the back.
pub(super) fn populate(session: &mut Session) {
    outline(session, [[-30_000_000, -20_000_000], [70_000_000, -20_000_000], [70_000_000, 40_000_000], [-30_000_000, 40_000_000]]);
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
            session,
            "schematic.place_part",
            json!({"library":"parts-demo","definition":"resistor","definition_revision":1,
        "definition_digest":digest,"package":"0603","x_nm":x,"y_nm":0}),
        );
        let component = session.project().unwrap().components().last().unwrap().id();
        edit(session, "pcb.place_assigned_footprint", json!({"component":component,"x_nm":x,"y_nm":0}));
    }
    let footprint = last_footprint(session);
    edit(session, "pcb.set_footprint_transform", json!({"footprint":footprint,"x_nm":40000000,"y_nm":20000000,"rotation":90,"side":"back"}));
}

/// The placement numbers of the front part and of the part moved to the back.
pub(super) fn placements(s: &Session) -> [u64; 2] {
    let p = s.project().unwrap();
    let numbers: Vec<u64> = p
        .board_view(p.board_target().unwrap())
        .unwrap()
        .footprints()
        .map(|footprint| {
            let number = pick::footprint_number(&footprint.id).unwrap();
            assert_eq!(pick::footprint_id(number), footprint.id);
            number
        })
        .collect();
    [numbers[0], numbers[1]]
}

/// The substrate's box in the scene frame.
fn substrate(mesh: &Mesh) -> Bounds {
    let center = mesh.stock.center();
    Bounds { min: mesh.stock.min - center, max: mesh.stock.max - center }
}

fn near(a: Vec3, b: Vec3) -> bool {
    (a.x - b.x).abs() < 1e-5 && (a.y - b.y).abs() < 1e-5 && (a.z - b.z).abs() < 1e-5
}

/// A body is picked from the side it is mounted on; the board hides it from the other side
/// unless the substrate is hidden.
#[test]
fn bodies_pick_from_their_own_side_of_the_board() {
    let s = populated();
    let [front, back] = placements(&s);
    let mesh = preview(&s, &mut None, true);
    let bodies = mesh.bodies.as_deref();
    let board = substrate(&mesh);
    assert!((board.max.z - 0.8).abs() < 1e-5 && (board.min.z + 0.8).abs() < 1e-5, "{board:?}");
    assert!(board.min.x < -49. && board.max.x > 49. && board.min.y < -29. && board.max.y > 29., "{board:?}");
    let center = |footprint| bodies.unwrap().footprint_bounds(footprint).center();
    let (f, b) = (center(front), center(back));
    assert!(near(f, Vec3::new(-20., 10., 5.8)), "{f:?}");
    assert!(near(b, Vec3::new(20., -10., -5.8)), "{b:?}");
    let pick = |x: f64, y: f64, z: f64, substrate: Option<&Bounds>| {
        let direction = if z > 0. { -Vec3::Z } else { Vec3::Z };
        pick::pick(Vec3::new(x, y, z), direction, bodies, &[], substrate)
    };
    assert_eq!(pick(f.x, f.y, 100., Some(&board)), Some(front), "top part from above");
    assert_eq!(pick(b.x, b.y, -100., Some(&board)), Some(back), "bottom part from below");
    assert_eq!(pick(b.x, b.y, 100., Some(&board)), None, "the board hides the bottom part from above");
    assert_eq!(pick(f.x, f.y, -100., Some(&board)), None, "and the top part from below");
    assert_eq!(pick(b.x, b.y, 100., None), Some(back), "a hidden substrate hides nothing");
    assert_eq!(pick(0., 25., 100., Some(&board)), None, "bare board");
    assert_eq!(bodies.unwrap().footprints(), BTreeSet::from([front, back]));
}

/// A published frame must be interactive before the importer finishes the remaining parts.
#[test]
fn progressive_preview_picks_and_frames_visible_bodies() {
    let mut h = harness();
    h.state_mut().start_new_project_in(crate::editor_view::Workspace::Board);
    populate(&mut h.state_mut().session);
    let ctx = h.ctx.clone();
    h.state_mut().place_render(&ctx, Placement::Beside).unwrap();
    wait_for_preview(&mut h);
    let app = h.state_mut();
    let [front, _] = placements(&app.session);
    let state = app.views.active.render.as_mut().unwrap();
    let request = state.request.unwrap();
    let bodies = state.bodies.take().unwrap();
    let part = bodies.footprint_bounds(front);
    let (bounds, thickness, _) = state.mesh.as_ref().unwrap();
    let frame = pack_scene(*bounds, state.stock, *thickness, GpuScene::default(), Some(Arc::new((*bodies).clone())));
    assert!(!frame.scene.tris.is_empty());
    let (_sender, receiver) = mpsc::channel();
    let (frames, partial) = mpsc::sync_channel(1);
    app.render_worker.pending =
        Some(PreviewJob { request, receiver, partial, progress: Progress::new(&ctx, app.views.host, "Loading 3D components…") });
    frames.send((frame, None)).unwrap();
    app.poll_render(&ctx);
    let state = app.views.active.render.as_mut().unwrap();
    assert!(state.displayed.is_none());
    let canvas = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800., 600.));
    state.camera.set_view(StandardView::Top);
    fit_clear(&mut state.camera, &part, canvas, canvas);
    let board = app.session.project().unwrap().board_view(request.target).unwrap();
    let all_ids: BTreeSet<String> = board.footprint_ids().collect();
    let pads = pick::pad_faces(board, &state.stock, &all_ids);
    let (origin, direction) = state.camera.ray(400., 300., 800., 600.);
    assert_eq!(pick::pick(origin, direction, None, &pads, None), None, "between the pads");
    pick::PAD_FACE_FOOTPRINTS_RESOLVED.with(|count| count.set(0));
    assert_eq!(state.pick_at(board, canvas, canvas.center()), Some(front));
    assert_eq!(state.selection_boxes(board, &BTreeSet::from([front])), vec![part]);
    assert_eq!(pick::PAD_FACE_FOOTPRINTS_RESOLVED.with(|count| count.get()), 0, "bodied parts must not resolve board pads");
}

/// Without bodies, a part is picked by its lands on the face it is mounted on.
#[test]
fn lands_stand_in_for_hidden_bodies_on_their_own_face() {
    let s = populated();
    let [front, back] = placements(&s);
    let mesh = preview(&s, &mut None, false);
    let board = substrate(&mesh);
    let project = s.snapshot().unwrap();
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let all_ids: BTreeSet<String> = view.footprint_ids().collect();
    let pads = pick::pad_faces(view, &mesh.stock, &all_ids);
    let center = mesh.stock.center();
    for pad in &pads {
        let face = if pad.footprint == back { board.min.z } else { board.max.z };
        assert!(pad.corners.iter().all(|corner| (corner.z - face).abs() < 1e-9), "{pad:?}");
    }
    let land = |number: u64| {
        let footprint = view.footprints().find(|footprint| pick::footprint_number(&footprint.id) == Some(number)).unwrap();
        let pad = footprint.pads.iter().find(|pad| pad.copper.is_some() || pad.size_nm.0 > 0).unwrap();
        (pad.center.x_nm as f64 * 1e-6 - center.x, -(pad.center.y_nm as f64) * 1e-6 - center.y)
    };
    let pick = |(x, y): (f64, f64), z: f64| {
        let direction = if z > 0. { -Vec3::Z } else { Vec3::Z };
        pick::pick(Vec3::new(x, y, z), direction, None, &pads, Some(&board))
    };
    assert_eq!(pick(land(front), 100.), Some(front));
    assert_eq!(pick(land(front), -100.), None, "a surface land is on one face only");
    assert_eq!(pick(land(back), -100.), Some(back));
    assert_eq!(pick(land(back), 100.), None);
    let boxes = pick::footprint_boxes(None, &pads, &BTreeSet::from([front]));
    let (x, y) = land(front);
    assert_eq!(boxes.len(), 1);
    assert!(boxes[0].min.x <= x && x <= boxes[0].max.x && boxes[0].min.y <= y && y <= boxes[0].max.y, "{boxes:?}");
    let only_back = BTreeSet::from([pick::footprint_id(back)]);
    pick::PAD_FACE_FOOTPRINTS_RESOLVED.with(|count| count.set(0));
    let back_pads = pick::pad_faces(view, &mesh.stock, &only_back);
    assert!(!back_pads.is_empty());
    assert!(back_pads.iter().all(|pad| pad.footprint == back));
    assert_eq!(pick::PAD_FACE_FOOTPRINTS_RESOLVED.with(|count| count.get()), 1, "only requested unbodied footprint is resolved");
}

/// Highlighting bodied parts does zero board pad resolution; mixed or unbodied selections
/// resolve only the highlighted footprints that lack a 3D body, never the rest of the board.
#[test]
fn selection_boxes_resolve_only_unbodied_highlighted_footprints() {
    let mut h = harness();
    h.state_mut().start_new_project_in(crate::editor_view::Workspace::Board);
    populate(&mut h.state_mut().session);
    // Add a third footprint with no bound 3D model alongside the two bodied resistors.
    edit(&mut h.state_mut().session, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":20_000_000,"y_nm":20_000_000}));
    let bare_symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
    edit(
        &mut h.state_mut().session,
        pcbcraft_engine::PLACE_FOOTPRINT,
        json!({"symbol":bare_symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":20_000_000,"y_nm":20_000_000}),
    );
    let bare = pick::footprint_number(&last_footprint(&h.state().session)).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().place_render(&ctx, Placement::Beside).unwrap();
    wait_for_preview(&mut h);
    let app = h.state();
    let [front, back] = placements(&app.session);
    assert_ne!(bare, front);
    assert_ne!(bare, back);
    let state = app.views.active.render.as_ref().unwrap();
    let board = app.session.project().unwrap().board_view(state.target.unwrap()).unwrap();
    let count = || pick::PAD_FACE_FOOTPRINTS_RESOLVED.with(|count| count.get());
    let reset = || pick::PAD_FACE_FOOTPRINTS_RESOLVED.with(|count| count.set(0));

    // Selecting only bodied footprints skips board pad resolution completely.
    reset();
    let bodied_boxes = state.selection_boxes(board, &BTreeSet::from([front, back]));
    assert_eq!(bodied_boxes.len(), 2);
    assert_eq!(count(), 0);

    // Selecting a mix of bodied and unbodied resolves only the unbodied footprint.
    reset();
    let mixed_boxes = state.selection_boxes(board, &BTreeSet::from([front, bare]));
    assert_eq!(mixed_boxes.len(), 2);
    assert_eq!(count(), 1);

    // Picking resolves only unbodied placements (1 of 3), skipping the two bodied parts.
    let canvas = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800., 600.));
    reset();
    let _ = state.pick_at(board, canvas, canvas.center());
    assert_eq!(count(), 1);

    // When all bodies are hidden, selecting one footprint still resolves only that footprint.
    let mut hidden_bodies = state.fork();
    hidden_bodies.mesh = state.mesh.clone();
    hidden_bodies.stock = state.stock;
    reset();
    let single_pad_box = hidden_bodies.selection_boxes(board, &BTreeSet::from([front]));
    assert_eq!(single_pad_box.len(), 1);
    assert_eq!(count(), 1);
}

/// The box a selection highlights and frames follows its part through a move and its undo.
#[test]
fn picked_parts_follow_a_move_and_its_undo() {
    let mut s = populated();
    let [front, _] = placements(&s);
    let mut cache = None;
    let before = preview(&s, &mut cache, true).bodies.unwrap().footprint_bounds(front);
    edit(&mut s, "pcb.set_footprint_transform", json!({"footprint":pick::footprint_id(front),"x_nm":10000000,"y_nm":0,"rotation":0,"side":"front"}));
    let moved = preview(&s, &mut cache, true);
    let after = moved.bodies.as_deref().unwrap().footprint_bounds(front);
    let step = Vec3::new(10., 0., 0.);
    assert!(near(after.min, before.min + step) && near(after.max, before.max + step), "{before:?} {after:?}");
    let board = substrate(&moved);
    let (c, old) = (after.center(), before.center());
    assert_eq!(pick::pick(Vec3::new(c.x, c.y, 100.), -Vec3::Z, moved.bodies.as_deref(), &[], Some(&board)), Some(front));
    s.execute("edit.undo", &Value::Null).unwrap();
    let undone = preview(&s, &mut cache, true);
    let restored = undone.bodies.as_deref().unwrap().footprint_bounds(front);
    assert!(near(restored.min, before.min) && near(restored.max, before.max), "{restored:?}");
    assert_eq!(pick::pick(Vec3::new(old.x, old.y, 100.), -Vec3::Z, undone.bodies.as_deref(), &[], Some(&board)), Some(front));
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
    // Each body knows the placement it belongs to, so the 3D view can select it.
    let board = project.boards().next().unwrap();
    for placement in project.placed_models().iter().flat_map(|model| &model.placements) {
        let footprint = board.footprints().find(|footprint| footprint.id == pick::footprint_id(placement.footprint)).unwrap();
        assert_eq!(
            (footprint.position.x_nm, footprint.position.y_nm, footprint.bottom),
            (placement.position.x_nm, placement.position.y_nm, placement.bottom),
            "{id}"
        );
    }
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
            assert!(frame.bodies.is_some());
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
