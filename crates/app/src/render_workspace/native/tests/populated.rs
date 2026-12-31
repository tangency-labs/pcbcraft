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
        pick::pick(Vec3::new(x, y, z), direction, bodies, &[], substrate, None, &mesh.source.openings)
    };
    assert_eq!(pick(f.x, f.y, 100., Some(&board)), Some(front), "top part from above");
    assert_eq!(pick(b.x, b.y, -100., Some(&board)), Some(back), "bottom part from below");
    assert_eq!(pick(b.x, b.y, 100., Some(&board)), None, "the board hides the bottom part from above");
    assert_eq!(pick(f.x, f.y, -100., Some(&board)), None, "and the top part from below");
    assert_eq!(pick(b.x, b.y, 100., None), Some(back), "a hidden substrate hides nothing");
    assert_eq!(pick(0., 25., 100., Some(&board)), None, "bare board");
    assert_eq!(bodies.unwrap().footprints(), BTreeSet::from([front, back]));
}

/// The back component becomes pickable only once the transparent board has replaced the old frame.
#[test]
fn substrate_occlusion_tracks_the_displayed_frame() {
    let mut h = harness();
    h.state_mut().start_new_project_in(crate::editor_view::Workspace::Board);
    populate(&mut h.state_mut().session);
    let ctx = h.ctx.clone();
    h.state_mut().place_render(&ctx, Placement::Beside).unwrap();
    wait_for_preview(&mut h);
    let app = h.state_mut();
    let id = app.views.active.id();
    let [_, back] = placements(&app.session);
    let pick_back = |state: &mut State| {
        let canvas = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800., 600.));
        let bounds = state.mesh.as_ref().unwrap().0;
        state.camera.set_view(StandardView::Top);
        fit_clear(&mut state.camera, &bounds, canvas, canvas);
        let point = state.bodies.as_ref().unwrap().footprint_bounds(back).center();
        let (x, y, _) = state.camera.to_screen(point, 800., 600., bounds.diagonal()).unwrap();
        state.pick_at(canvas, egui::pos2(x as f32, y as f32))
    };
    app.run_window_command(&ctx, "view.set_render_opacity", &json!({"view":id.0,"filter":"substrate","percent":0})).unwrap();
    assert_eq!(pick_back(app.views.active.render.as_mut().unwrap()), None);
    wait_for_preview(&mut h);
    assert_eq!(pick_back(h.state_mut().views.active.render.as_mut().unwrap()), Some(back));
}

/// Unsupported connectivity must leave the ordinary geometry and opacity settings available.
#[test]
fn teardrop_probe_keeps_the_preview() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    edit(&mut s, "pcb.initialize_board_setup", json!({"copper_layers":2}));
    outline(&mut s, [[-20_000_000, -20_000_000], [60_000_000, -20_000_000], [60_000_000, 40_000_000], [-20_000_000, 40_000_000]]);
    let target = s.project().unwrap().board_target().unwrap();
    let top = crate::render_workspace::copper::layers(s.project().unwrap().board_view(target).unwrap())[0].id;
    let at = json!({"x_nm":0,"y_nm":20_000_000});
    edit(&mut s, pcbcraft_engine::ADD_VIA, json!({"at":at,"via_diameter_nm":500_000,"via_drill_nm":300_000}));
    edit(&mut s, pcbcraft_engine::ADD_TRACKS, json!({"layer":top,"width_nm":100_000,"points":[at,{"x_nm":600_000,"y_nm":20_000_000}]}));
    let board = s.project().unwrap().board_view(target).unwrap();
    let (via, track) = (board.vias()[0].id, board.tracks()[0].id);
    edit(
        &mut s,
        pcbcraft_engine::board::teardrop::EDIT_TEARDROPS,
        json!({"board":target.board,"edits":{"add":[{
        "id":Uuid::from_u128(1),"via":via,"track":track,"parameters":{"length":{"percent":20},"width_pct":80}
    }],"remove":[]}}),
    );
    let mut colors = crate::render_workspace::scene::Colors::default();
    colors.1.net = Some(0);
    colors.1.opacity.substrate = 40;
    let request = Request {
        view: ViewId(0),
        target,
        revision: s.revision(),
        net_inspected: true,
        scene: 0,
        fill_generation: None,
        library_generation: s.libraries().generation(),
        color_generation: 1,
        visible_layers: u128::MAX,
        visibility: Visibility { pours: false, ..Visibility::ALL },
    };
    let input = SceneInput {
        enclosure: None,
        project: s.snapshot().unwrap(),
        catalog: s.model_catalog(),
        bodies: None,
        fill: None,
        colors: Arc::new(colors),
    };
    let mesh = build(&input, request, &mut None).unwrap();
    assert_eq!(mesh.source.inspection.net, None);
    assert_eq!(mesh.source.inspection.opacity.substrate, 40);
    assert!(!mesh.scene.trans.is_empty());
}

/// A reference in front of the board must not hide the highlighted net: with a probe it moves
/// from the opaque pass to the translucent one, as the rest of the assembly does.
#[test]
fn step_reference_fades_while_a_net_is_inspected() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let mut symbols = Vec::new();
    for x in [0, 10_000_000] {
        edit(&mut s, pcbcraft_engine::PLACE_SYMBOL, json!({"definition":"resistor","x_nm":x,"y_nm":0}));
        let symbol = s.project().unwrap().symbols().last().unwrap().id();
        edit(
            &mut s,
            pcbcraft_engine::PLACE_FOOTPRINT,
            json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"2","2":"1"},"x_nm":x,"y_nm":0}),
        );
        symbols.push(symbol);
    }
    edit(&mut s, pcbcraft_engine::CONNECT_PINS, json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[1],"terminal":"1"}}));
    edit(&mut s, "pcb.initialize_board_setup", json!({"copper_layers":2,"resolve_existing_footprints":true}));
    edit(&mut s, pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, json!({}));
    outline(&mut s, [[-5_000_000, -5_000_000], [25_000_000, -5_000_000], [25_000_000, 25_000_000], [-5_000_000, 25_000_000]]);
    let target = s.project().unwrap().board_target().unwrap();
    let board = s.project().unwrap().board_view(target).unwrap();
    let net = board.footprints().flat_map(|footprint| footprint.pads).find_map(|pad| pad.net_membership).unwrap();

    let body = pcbcraft_geometry::Body::cuboid("Lid", [-10_000_000, -10_000_000, 5_000_000], [40_000_000, 40_000_000, 2_000_000]).unwrap();
    let bytes = pcbcraft_geometry::write_step("Lid", &[body]).unwrap();
    let lid = Arc::new(pcbcraft_board_solid::enclosure::preview(&bytes, StepPlacement::default()).unwrap());
    let faces = lid.meshes[0].triangles.len();
    let frame = |net: Option<usize>| {
        let mut colors = crate::render_workspace::scene::Colors::default();
        colors.1.net = net;
        let request = Request {
            view: ViewId(0),
            target,
            revision: s.revision(),
            net_inspected: net.is_some(),
            fill_generation: None,
            library_generation: s.libraries().generation(),
            scene: 1,
            color_generation: 0,
            visible_layers: u128::MAX,
            visibility: Visibility::ALL,
        };
        let input = SceneInput {
            enclosure: Some(Arc::clone(&lid)),
            project: s.snapshot().unwrap(),
            catalog: s.model_catalog(),
            bodies: None,
            fill: None,
            colors: Arc::new(colors),
        };
        build(&input, request, &mut None).unwrap()
    };
    // Each face is three vertices that carry the same palette slot after position and normal.
    let slots = |pass: &[u8]| -> Vec<u32> {
        pass.as_chunks::<{ 3 * solidcraft_viewport_gpu::view::TRI_SIZE }>()
            .0
            .iter()
            .map(|face| u32::from_le_bytes([face[24], face[25], face[26], face[27]]))
            .collect()
    };
    let lid_faces = |pass: &[u8]| {
        let slot = crate::render_workspace::scene::Material::Enclosure as u32;
        slots(pass).into_iter().filter(|&index| index == slot).count()
    };

    let normal = frame(None);
    assert_eq!((lid_faces(&normal.scene.tris), lid_faces(&normal.scene.trans)), (faces, 0));
    let probed = frame(Some(net));
    assert_eq!(probed.source.inspection.net, Some(net));
    assert_eq!((lid_faces(&probed.scene.tris), lid_faces(&probed.scene.trans)), (0, faces));
    let opaque = slots(&probed.scene.tris);
    assert!(!opaque.is_empty(), "the highlighted net stays opaque");
    assert!(opaque.into_iter().all(|slot| {
        let index = solidcraft_viewport_gpu::view::PaletteIndex(slot);
        probed.scene.palette.get(index).is_some_and(|rgba| rgba[..] == [255, 225, 117, 255])
    }));
    assert!((probed.bounds.max.z - normal.bounds.max.z).abs() < 1e-9, "fading keeps the reference in the fitted bounds");
    assert!(normal.source.reference.is_some() && probed.source.reference.is_none(), "only an opaque reference blocks clicks");
}

/// A lid over the front part takes the click on screen, so the part behind it stays unselected
/// until a net probe fades the lid. The reference in the displayed frame decides, and it does
/// not hide a part in front of it.
#[test]
fn an_opaque_step_reference_hides_the_parts_behind_it_from_clicks() {
    let mut h = harness();
    h.state_mut().start_new_project_in(crate::editor_view::Workspace::Board);
    populate(&mut h.state_mut().session);
    let ctx = h.ctx.clone();
    h.state_mut().place_render(&ctx, Placement::Beside).unwrap();
    wait_for_preview(&mut h);
    let app = h.state_mut();
    let [front, back] = placements(&app.session);
    let lid = |z_nm| {
        let body = pcbcraft_geometry::Body::cuboid("Lid", [-30_000_000, -40_000_000, z_nm], [100_000_000, 60_000_000, 2_000_000]).unwrap();
        let bytes = pcbcraft_geometry::write_step("Lid", &[body]).unwrap();
        Arc::new(pcbcraft_board_solid::enclosure::preview(&bytes, StepPlacement::default()).unwrap())
    };
    let state = app.views.active.render.as_mut().unwrap();
    let canvas = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800., 600.));
    let pick_from = |state: &mut State, footprint: u64, view: StandardView| {
        let bounds = state.mesh.as_ref().unwrap().0;
        state.camera.set_view(view);
        fit_clear(&mut state.camera, &bounds, canvas, canvas);
        let point = state.bodies.as_ref().unwrap().footprint_bounds(footprint).center();
        let (x, y, _) = state.camera.to_screen(point, 800., 600., bounds.diagonal()).unwrap();
        state.pick_at(canvas, egui::pos2(x as f32, y as f32))
    };
    assert_eq!(pick_from(state, front, StandardView::Top), Some(front));

    // A reference still waiting for its frame hides nothing.
    state.enclosure = Some(lid(30_000_000));
    assert_eq!(pick_from(state, front, StandardView::Top), Some(front));
    state.frame_source.as_mut().unwrap().reference = state.enclosure.clone();
    assert_eq!(pick_from(state, front, StandardView::Top), None, "the lid is in front of the part");
    assert_eq!(pick_from(state, back, StandardView::Bottom), Some(back), "the lid is behind this part");
    // The frame of a net probe carries no opaque reference.
    state.frame_source.as_mut().unwrap().reference = None;
    assert_eq!(pick_from(state, front, StandardView::Top), Some(front));
}

/// A zero-opacity request immediately retires readiness and drops body hit targets on completion.
#[test]
fn invisible_components_leave_no_pickable_bodies() {
    let mut h = harness();
    h.state_mut().start_new_project_in(crate::editor_view::Workspace::Board);
    populate(&mut h.state_mut().session);
    let ctx = h.ctx.clone();
    h.state_mut().place_render(&ctx, Placement::Beside).unwrap();
    wait_for_preview(&mut h);
    let app = h.state_mut();
    let id = app.views.active.id();
    let previous = app.views.active.render.as_ref().unwrap().displayed.unwrap();
    assert!(app.views.active.render.as_ref().unwrap().bodies.is_some());
    app.run_window_command(&ctx, "view.set_render_opacity", &json!({"view":id.0,"filter":"components","percent":0})).unwrap();
    assert!(app.views.active.render.as_ref().unwrap().request.is_none());
    wait_for_preview(&mut h);
    let state = h.state().views.active.render.as_ref().unwrap();
    assert!(state.error.is_none(), "{:?}", state.error);
    assert!(state.mesh.is_some());
    assert_ne!(state.displayed.unwrap(), previous);
    assert_eq!(state.displayed, state.request);
    assert!(state.visibility.components);
    assert!(state.bodies.is_none());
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
    let frame =
        pack_scene(state.frame_source.clone().unwrap(), *bounds, state.stock, *thickness, GpuScene::default(), Some(Arc::new((*bodies).clone())));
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
    let pads = pick::pad_faces(board, &state.stock, state.copper_pass, request.visible_layers, request.visibility, &Default::default(), &all_ids);
    let (origin, direction) = state.camera.ray(400., 300., 800., 600.);
    assert_eq!(pick::pick(origin, direction, None, &pads, None, None, &state.frame_source.as_ref().unwrap().openings), None, "between the pads");
    pick::PAD_FACE_FOOTPRINTS_RESOLVED.with(|count| count.set(0));
    assert_eq!(state.pick_at(canvas, canvas.center()), Some(front));
    assert_eq!(state.selection_boxes(&BTreeSet::from([front])), vec![part]);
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
    let pads = pick::pad_faces(view, &mesh.stock, pick::CopperPass::Raster, u128::MAX, Visibility::ALL, &Default::default(), &all_ids);
    let center = mesh.stock.center();
    for pad in &pads {
        let face = if pad.footprint == back { board.min.z - copper::RASTER_OFFSET_MM } else { board.max.z + copper::RASTER_OFFSET_MM };
        assert!(pad.corners.iter().all(|corner| (corner.z - face).abs() < 1e-9), "{pad:?}");
    }
    let land = |number: u64| {
        let footprint = view.footprints().find(|footprint| pick::footprint_number(&footprint.id) == Some(number)).unwrap();
        let pad = footprint.pads.iter().find(|pad| pad.copper.is_some() || pad.size_nm.0 > 0).unwrap();
        (pad.center.x_nm as f64 * 1e-6 - center.x, -(pad.center.y_nm as f64) * 1e-6 - center.y)
    };
    let pick = |(x, y): (f64, f64), z: f64| {
        let direction = if z > 0. { -Vec3::Z } else { Vec3::Z };
        pick::pick(Vec3::new(x, y, z), direction, None, &pads, Some(&board), None, &mesh.source.openings)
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
    let back_pads = pick::pad_faces(view, &mesh.stock, pick::CopperPass::Raster, u128::MAX, Visibility::ALL, &Default::default(), &only_back);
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
    let count = || pick::PAD_FACE_FOOTPRINTS_RESOLVED.with(|count| count.get());
    let reset = || pick::PAD_FACE_FOOTPRINTS_RESOLVED.with(|count| count.set(0));

    // Selecting only bodied footprints skips board pad resolution completely.
    reset();
    let bodied_boxes = state.selection_boxes(&BTreeSet::from([front, back]));
    assert_eq!(bodied_boxes.len(), 2);
    assert_eq!(count(), 0);

    // Selecting a mix of bodied and unbodied resolves only the unbodied footprint.
    reset();
    let mixed_boxes = state.selection_boxes(&BTreeSet::from([front, bare]));
    assert_eq!(mixed_boxes.len(), 2);
    assert_eq!(count(), 1);

    // Picking resolves only unbodied placements (1 of 3), skipping the two bodied parts.
    let canvas = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800., 600.));
    reset();
    let _ = state.pick_at(canvas, canvas.center());
    assert_eq!(count(), 1);

    // When all bodies are hidden, selecting one footprint still resolves only that footprint.
    let mut hidden_bodies = state.fork();
    hidden_bodies.mesh = state.mesh.clone();
    hidden_bodies.stock = state.stock;
    hidden_bodies.frame_source = state.frame_source.clone();
    reset();
    let single_pad_box = hidden_bodies.selection_boxes(&BTreeSet::from([front]));
    assert_eq!(single_pad_box.len(), 1);
    assert_eq!(count(), 1);
}

/// Hidden pad categories, hidden copper layers and explicit copper omissions must not pick or
/// produce selection boxes for unbodied footprints.
#[test]
fn hidden_lands_do_not_pick_or_outline() {
    use pcbcraft_engine::board::padstack::{CopperOverride, CopperSelector, LayerFeature, PadStack};

    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    edit(&mut s, "pcb.initialize_board_setup", json!({"copper_layers":2}));
    outline(&mut s, [[-20_000_000, -20_000_000], [60_000_000, -20_000_000], [60_000_000, 40_000_000], [-20_000_000, 40_000_000]]);

    // Place a front SMD, a back SMD and a through-hole header, all without 3D models.
    let place = |s: &mut Session, definition: &str, x_nm: i64, y_nm: i64| {
        edit(s, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":x_nm,"y_nm":y_nm}));
        let symbol = s.project().unwrap().symbols().last().unwrap().id();
        edit(
            s,
            pcbcraft_engine::PLACE_FOOTPRINT,
            json!({"symbol":symbol,"definition":definition,"mapping":{"1":"1","2":"2"},"x_nm":x_nm,"y_nm":y_nm}),
        );
        pick::footprint_number(&last_footprint(s)).unwrap()
    };
    let front_smd = place(&mut s, "resistor-0402", 0, 0);
    let back_smd = place(&mut s, "resistor-0402", 20_000_000, 0);
    edit(
        &mut s,
        "pcb.set_footprint_transform",
        json!({"footprint":pick::footprint_id(back_smd),"x_nm":20_000_000,"y_nm":0,"rotation":0,"side":"back"}),
    );
    let th = place(&mut s, "header-1x02-254", 40_000_000, 0);

    let mesh = preview(&s, &mut None, false);
    let board_box = substrate(&mesh);
    let project = s.snapshot().unwrap();
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let center = mesh.stock.center();
    let all_ids: BTreeSet<String> = view.footprint_ids().collect();

    let pad_point = |view: BoardView<'_>, number: u64, pad_num: &str| {
        let fp = view.footprints().find(|fp| pick::footprint_number(&fp.id) == Some(number)).unwrap();
        let pad = fp.pads.iter().find(|pad| pad.number == pad_num).unwrap();
        // Offset onto the annular ring for drilled pads so the hit lands on copper, not the hole.
        let dx_nm = pad.drill_nm.map_or(0, |d| (d + pad.size_nm.0) / 4);
        ((pad.center.x_nm + dx_nm) as f64 * 1e-6 - center.x, -(pad.center.y_nm as f64) * 1e-6 - center.y)
    };
    let pick_pt = |pads: &[pick::PadFace], (x, y): (f64, f64), z: f64| {
        let dir = if z > 0. { -Vec3::Z } else { Vec3::Z };
        pick::pick(Vec3::new(x, y, z), dir, None, pads, Some(&board_box), None, &mesh.source.openings)
    };

    let mut style = mesh.source.inspection.clone();
    style.opacity.smd = 0;
    let faded = pick::pad_faces(view, &mesh.stock, pick::CopperPass::Raster, u128::MAX, Visibility::ALL, &style, &all_ids);
    assert_eq!(pick_pt(&faded, pad_point(view, front_smd, "1"), 100.), None);
    assert!(pick::footprint_boxes(None, &faded, &BTreeSet::from([front_smd])).is_empty());
    assert_eq!(pick_pt(&faded, pad_point(view, th, "1"), 100.), Some(th));
    style.opacity.smd = 100;
    style.layers.insert(crate::render_workspace::copper::layers(view)[0].id, 0);
    let faded = pick::pad_faces(view, &mesh.stock, pick::CopperPass::Raster, u128::MAX, Visibility::ALL, &style, &all_ids);
    assert_eq!(pick_pt(&faded, pad_point(view, front_smd, "1"), 100.), None);
    assert_eq!(pick_pt(&faded, pad_point(view, back_smd, "1"), -100.), Some(back_smd));
    assert!(pick::footprint_boxes(None, &faded, &BTreeSet::from([front_smd])).is_empty());

    // Hiding SMD pads suppresses SMD picks and boxes while keeping through-hole picks intact.
    let no_smd = pick::pad_faces(
        view,
        &mesh.stock,
        pick::CopperPass::Raster,
        u128::MAX,
        Visibility { smd: false, ..Visibility::ALL },
        &Default::default(),
        &all_ids,
    );
    assert_eq!(pick_pt(&no_smd, pad_point(view, front_smd, "1"), 100.), None);
    assert_eq!(pick_pt(&no_smd, pad_point(view, back_smd, "1"), -100.), None);
    assert!(pick::footprint_boxes(None, &no_smd, &BTreeSet::from([front_smd])).is_empty());
    assert_eq!(pick_pt(&no_smd, pad_point(view, th, "1"), 100.), Some(th));

    // Hiding through-hole pads suppresses TH picks while keeping SMD picks intact.
    let no_th = pick::pad_faces(
        view,
        &mesh.stock,
        pick::CopperPass::Raster,
        u128::MAX,
        Visibility { through_hole: false, ..Visibility::ALL },
        &Default::default(),
        &all_ids,
    );
    assert_eq!(pick_pt(&no_th, pad_point(view, th, "1"), 100.), None);
    assert_eq!(pick_pt(&no_th, pad_point(view, th, "1"), -100.), None);
    assert!(pick::footprint_boxes(None, &no_th, &BTreeSet::from([th])).is_empty());
    assert_eq!(pick_pt(&no_th, pad_point(view, front_smd, "1"), 100.), Some(front_smd));

    // Hiding F.Cu (layer bit 0) hides front SMD and front TH face, while B.Cu (bit 1) stays active.
    let back_only_layers = crate::render_workspace::scene::layer_bit(1);
    let back_only = pick::pad_faces(view, &mesh.stock, pick::CopperPass::Raster, back_only_layers, Visibility::ALL, &Default::default(), &all_ids);
    assert_eq!(pick_pt(&back_only, pad_point(view, front_smd, "1"), 100.), None);
    assert!(pick::footprint_boxes(None, &back_only, &BTreeSet::from([front_smd])).is_empty());
    assert_eq!(pick_pt(&back_only, pad_point(view, back_smd, "1"), -100.), Some(back_smd));
    assert_eq!(pick_pt(&back_only, pad_point(view, th, "1"), 100.), None, "F.Cu hidden");
    assert_eq!(pick_pt(&back_only, pad_point(view, th, "1"), -100.), Some(th), "B.Cu still visible");

    // Hiding all copper layers does no footprint resolution and returns nothing.
    pick::PAD_FACE_FOOTPRINTS_RESOLVED.with(|c| c.set(0));
    assert!(pick::pad_faces(view, &mesh.stock, pick::CopperPass::Raster, 0, Visibility::ALL, &Default::default(), &all_ids).is_empty());
    assert_eq!(pick::PAD_FACE_FOOTPRINTS_RESOLVED.with(|c| c.get()), 0);

    // Explicitly omitting mounting-side (F.Cu) copper on TH pad 1 prevents top clicks on pad 1
    // while keeping bottom clicks on pad 1 and top clicks on pad 2 working.
    let th_id = pick::footprint_id(th);
    let mut omitted = view.pad_properties(&th_id, "1").unwrap().default.clone();
    omitted.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Omitted }],
        ..PadStack::default()
    }));
    edit(&mut s, "pcb.set_pad_properties", json!({"footprint":th_id,"pad":"1","properties":omitted}));
    let project2 = s.snapshot().unwrap();
    let view2 = project2.board_view(project2.board_target().unwrap()).unwrap();
    let pads2 =
        pick::pad_faces(view2, &mesh.stock, pick::CopperPass::Raster, u128::MAX, Visibility::ALL, &Default::default(), &BTreeSet::from([th_id]));
    assert_eq!(pick_pt(&pads2, pad_point(view2, th, "1"), 100.), None, "omitted top face of pad 1 must not pick");
    assert_eq!(pick_pt(&pads2, pad_point(view2, th, "1"), -100.), Some(th), "bottom face of pad 1 still picks");
    assert_eq!(pick_pt(&pads2, pad_point(view2, th, "2"), 100.), Some(th), "non-omitted pad 2 still picks");
}

/// Pad fallback uses each layer's resolved copper land (including padstack overrides) and tests
/// the actual land contour minus any round drill or plated slot opening.
#[test]
fn pad_fallback_uses_resolved_overrides_and_exact_land_shapes() {
    use pcbcraft_engine::board::{
        definition::PadShape,
        padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack},
        slot::PlatedSlot,
    };
    use pcbcraft_engine::schematic::Point;

    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    edit(&mut s, "pcb.initialize_board_setup", json!({"copper_layers":2}));
    outline(&mut s, [[-20_000_000, -20_000_000], [60_000_000, -20_000_000], [60_000_000, 40_000_000], [-20_000_000, 40_000_000]]);

    let place = |s: &mut Session, definition: &str, x_nm: i64, y_nm: i64| {
        edit(s, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":x_nm,"y_nm":y_nm}));
        let symbol = s.project().unwrap().symbols().last().unwrap().id();
        edit(
            s,
            pcbcraft_engine::PLACE_FOOTPRINT,
            json!({"symbol":symbol,"definition":definition,"mapping":{"1":"1","2":"2"},"x_nm":x_nm,"y_nm":y_nm}),
        );
        pick::footprint_number(&last_footprint(s)).unwrap()
    };
    let smd = place(&mut s, "resistor-1206", 0, 0);
    let th = place(&mut s, "header-1x02-254", 30_000_000, 0);

    // SMD pad 1: 1.0 mm default circle with a 2.0 mm mounting-side circle override.
    // SMD pad 2: 1.0 mm default circle with no override (preserves default-land path).
    let smd_id = pick::footprint_id(smd);
    let view = s.project().unwrap().board_view(s.project().unwrap().board_target().unwrap()).unwrap();
    let mut smd_p1 = view.pad_properties(&smd_id, "1").unwrap().default.clone();
    smd_p1.width_nm = 1_000_000;
    smd_p1.height_nm = 1_000_000;
    smd_p1.shape = PadShape::Circle;
    smd_p1.corner_radius_nm = 0;
    smd_p1.process = None;
    smd_p1.finished_hole = None;
    smd_p1.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride {
            layer: CopperSelector::Mounting,
            feature: LayerFeature::Shape {
                land: OffsetLand {
                    geometry: LandGeometry { width_nm: 2_000_000, height_nm: 2_000_000, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 },
                    offset: Point { x_nm: 0, y_nm: 0 },
                },
            },
        }],
        ..PadStack::default()
    }));
    let mut smd_p2 = view.pad_properties(&smd_id, "2").unwrap().default.clone();
    smd_p2.width_nm = 1_000_000;
    smd_p2.height_nm = 1_000_000;
    smd_p2.shape = PadShape::Circle;
    smd_p2.corner_radius_nm = 0;
    smd_p2.process = None;
    smd_p2.finished_hole = None;

    // TH pad 1: 2.4 x 1.6 mm oval with a 1.4 x 0.6 mm plated slot.
    // TH pad 2: 2.0 mm circle with a 1.0 mm round drill.
    let th_id = pick::footprint_id(th);
    let mut th_p1 = view.pad_properties(&th_id, "1").unwrap().default.clone();
    th_p1.width_nm = 2_400_000;
    th_p1.height_nm = 1_600_000;
    th_p1.shape = PadShape::Oval;
    th_p1.corner_radius_nm = 0;
    th_p1.drill_nm = None;
    th_p1.plated_slot = Some(PlatedSlot::new(600_000, 1_400_000, 0).unwrap());
    th_p1.process = None;
    th_p1.finished_hole = None;
    let mut th_p2 = view.pad_properties(&th_id, "2").unwrap().default.clone();
    th_p2.width_nm = 2_000_000;
    th_p2.height_nm = 2_000_000;
    th_p2.shape = PadShape::Circle;
    th_p2.corner_radius_nm = 0;
    th_p2.drill_nm = Some(1_000_000);
    th_p2.plated_slot = None;
    th_p2.process = None;
    th_p2.finished_hole = None;

    edit(&mut s, "pcb.set_pad_properties", json!({"footprint":smd_id,"pad":"1","properties":smd_p1}));
    edit(&mut s, "pcb.set_pad_properties", json!({"footprint":smd_id,"pad":"2","properties":smd_p2}));
    edit(&mut s, "pcb.set_pad_properties", json!({"footprint":th_id,"pad":"1","properties":th_p1}));
    edit(&mut s, "pcb.set_pad_properties", json!({"footprint":th_id,"pad":"2","properties":th_p2}));

    let mesh = preview(&s, &mut None, false);
    let board_box = substrate(&mesh);
    let center = mesh.stock.center();
    let project = s.snapshot().unwrap();
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let all_ids: BTreeSet<String> = view.footprint_ids().collect();
    let pads = pick::pad_faces(view, &mesh.stock, pick::CopperPass::Raster, u128::MAX, Visibility::ALL, &Default::default(), &all_ids);

    let pad_center = |number: u64, pad_num: &str| {
        let fp = view.footprints().find(|fp| pick::footprint_number(&fp.id) == Some(number)).unwrap();
        let pad = fp.pads.iter().find(|pad| pad.number == pad_num).unwrap();
        (pad.center.x_nm as f64 * 1e-6 - center.x, -(pad.center.y_nm as f64) * 1e-6 - center.y)
    };
    let pick_at = |(x, y): (f64, f64), dx: f64, dy: f64| {
        pick::pick(Vec3::new(x + dx, y + dy, 100.), -Vec3::Z, None, &pads, Some(&board_box), None, &mesh.source.openings)
    };

    // 2 mm mounting-side override on SMD pad 1: hits at 0.75 mm, misses in square corner (0.85, 0.85).
    let c1 = pad_center(smd, "1");
    assert_eq!(pick_at(c1, -0.75, 0.0), Some(smd), "click on 2 mm mounting override must hit");
    assert_eq!(pick_at(c1, -0.85, 0.85), None, "corner of bounding square outside 2 mm circle must miss");

    // Selection box covers the full 2 mm override (extends 1.0 mm past pad 1's center).
    let smd_boxes = pick::footprint_boxes(None, &pads, &BTreeSet::from([smd]));
    assert_eq!(smd_boxes.len(), 1);
    assert!(smd_boxes[0].min.x <= c1.0 - 0.99 && smd_boxes[0].max.y >= c1.1 + 0.99, "{:?} vs {c1:?}", smd_boxes[0]);

    // Default-land path on SMD pad 2 (1 mm circle, radius 0.5 mm): hits at 0.3 mm, misses outside.
    let c2 = pad_center(smd, "2");
    assert_eq!(pick_at(c2, 0.3, 0.0), Some(smd), "default land hits inside 0.5 mm radius");
    assert_eq!(pick_at(c2, 0.45, 0.45), None, "corner of bounding square outside 1 mm circle must miss");

    // Drilled circular TH pad 2 (2 mm land, 1 mm drill): hole misses, ring hits, square corner misses.
    let t2 = pad_center(th, "2");
    assert_eq!(pick_at(t2, 0.0, 0.0), None, "empty center of 1 mm drill must miss");
    assert_eq!(pick_at(t2, 0.75, 0.0), Some(th), "annular ring copper must hit");
    assert_eq!(pick_at(t2, 0.85, 0.85), None, "corner outside circular land must miss");

    // At a 4:1 slope the laminate plane would move both hits across the drill edge.
    // Show just the facing layer, so a ray through the opening cannot hit the far ring.
    for (pass, offset) in [(pick::CopperPass::Raster, copper::RASTER_OFFSET_MM), (pick::CopperPass::Traced, copper::RAYTRACE_OFFSET_MM)] {
        for (mask, side, surface) in [(1, 1., board_box.max.z), (2, -1., board_box.min.z)] {
            let faces = pick::pad_faces(view, &mesh.stock, pass, mask, Visibility::ALL, &Default::default(), &all_ids);
            let boxes = pick::footprint_boxes(None, &faces, &BTreeSet::from([th]));
            let z = surface + side * offset;
            assert!((boxes[0].min.z - z).abs() < 1e-9 && (boxes[0].max.z - z).abs() < 1e-9);
            let oblique = |sign: f64| {
                let at = Vec3::new(t2.0 + 0.5 + sign * 2. * offset, t2.1, z);
                let direction = Vec3::new(-4. * sign, 0., -side) * (1. / 17_f64.sqrt());
                pick::pick(at - direction, direction, None, &faces, None, None, &mesh.source.openings)
            };
            assert_eq!(oblique(1.), Some(th), "{pass:?} ring, side {side}");
            assert_eq!(oblique(-1.), None, "{pass:?} opening, side {side}");
        }
    }

    // Slotted oval TH pad 1 (2.4 x 1.6 mm oval, 1.4 x 0.6 mm slot): slot interior misses, copper hits.
    let t1 = pad_center(th, "1");
    assert_eq!(pick_at(t1, 0.4, 0.0), None, "inside plated slot opening must miss");
    assert_eq!(pick_at(t1, 1.0, 0.0), Some(th), "copper outside slot must hit");
}

/// Moving an unbodied footprint while a replacement 3D frame is still building must keep both
/// picking and selection boxes aligned with the retained displayed frame, including partial frames.
#[test]
fn unbodied_fallback_stays_aligned_with_displayed_frame_during_rebuild() {
    let mut h = harness();
    h.state_mut().start_new_project_in(crate::editor_view::Workspace::Board);
    populate(&mut h.state_mut().session);
    edit(&mut h.state_mut().session, pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm":20_000_000,"y_nm":20_000_000}));
    let bare_symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
    edit(
        &mut h.state_mut().session,
        pcbcraft_engine::PLACE_FOOTPRINT,
        json!({"symbol":bare_symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":20_000_000,"y_nm":20_000_000}),
    );
    let bare_id = last_footprint(&h.state().session);
    let bare = pick::footprint_number(&bare_id).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().place_render(&ctx, Placement::Beside).unwrap();
    wait_for_preview(&mut h);

    let canvas = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800., 600.));
    let project_pad = |state: &State, board: BoardView<'_>| {
        let center = state.stock.center();
        let fp = board.footprints().find(|fp| pick::footprint_number(&fp.id) == Some(bare)).unwrap();
        let pad = &fp.pads[0];
        let pt = Vec3::new(pad.center.x_nm as f64 * 1e-6 - center.x, -(pad.center.y_nm as f64) * 1e-6 - center.y, state.stock.max.z - center.z);
        let bounds = state.mesh.as_ref().unwrap().0;
        let (x, y, _) = state.camera.to_screen(pt, 800., 600., bounds.diagonal()).unwrap();
        (pt, canvas.min + egui::vec2(x as f32, y as f32))
    };

    {
        let app = h.state_mut();
        let state = app.views.active.render.as_mut().unwrap();
        let bounds = state.mesh.as_ref().unwrap().0;
        state.camera.set_view(StandardView::Top);
        fit_clear(&mut state.camera, &bounds, canvas, canvas);
    }
    let old_snapshot = h.state().session.snapshot().unwrap();
    let target = h.state().views.active.render.as_ref().unwrap().target.unwrap();
    let (old_pt, old_screen) = project_pad(h.state().views.active.render.as_ref().unwrap(), old_snapshot.board_view(target).unwrap());
    let old_boxes = h.state().views.active.render.as_ref().unwrap().selection_boxes(&BTreeSet::from([bare]));
    assert_eq!(old_boxes.len(), 1);
    assert_eq!(h.state().views.active.render.as_ref().unwrap().pick_at(canvas, old_screen), Some(bare));

    // Request a zoom against the retained preview, but let the partial frame arrive before paint.
    let render = h.state().views.active.id();
    h.state_mut().run_window_command(&ctx, "view.select_footprints", &json!({"view":render.0,"footprints":[bare_id]})).unwrap();
    h.state_mut().run_window_command(&ctx, "view.zoom_to_selection", &json!({"view":render.0})).unwrap();

    // Move the unbodied footprint to an intermediate position and capture a snapshot for a partial frame.
    edit(
        &mut h.state_mut().session,
        "pcb.set_footprint_transform",
        json!({"footprint":bare_id,"x_nm":35_000_000,"y_nm":20_000_000,"rotation":0,"side":"front"}),
    );
    let mid_snapshot = h.state().session.snapshot().unwrap();
    let mid_rev = h.state().session.revision();

    // Move again to the final position without letting the 3D worker publish a new frame yet.
    edit(
        &mut h.state_mut().session,
        "pcb.set_footprint_transform",
        json!({"footprint":bare_id,"x_nm":50_000_000,"y_nm":20_000_000,"rotation":0,"side":"front"}),
    );
    let new_snapshot = h.state().session.snapshot().unwrap();
    let (mid_pt, mid_screen) = project_pad(h.state().views.active.render.as_ref().unwrap(), mid_snapshot.board_view(target).unwrap());
    let (new_pt, new_screen) = project_pad(h.state().views.active.render.as_ref().unwrap(), new_snapshot.board_view(target).unwrap());

    // While the old frame is still retained, clicking old_screen hits and new_screen misses, and
    // selection_boxes stays aligned with old_pt.
    let state = h.state().views.active.render.as_ref().unwrap();
    assert_eq!(state.pick_at(canvas, old_screen), Some(bare), "still-displayed old pad must remain pickable");
    assert_eq!(state.pick_at(canvas, new_screen), None, "unrendered new position must not pick yet");
    let retained_boxes = state.selection_boxes(&BTreeSet::from([bare]));
    assert_eq!(retained_boxes, old_boxes, "selection box must stay on the displayed frame");
    assert!((retained_boxes[0].center().x - old_pt.x).abs() < 2.0);

    // Adopt a partial frame built from mid_snapshot while session is already at new_snapshot
    // (temporarily matching the session revision in request so poll_render accepts the partial frame).
    {
        let app = h.state_mut();
        let state = app.views.active.render.as_mut().unwrap();
        let mut partial_req = state.request.unwrap();
        partial_req.revision = app.session.revision();
        state.request = Some(partial_req);
        let (bounds, thickness, _) = state.mesh.as_ref().unwrap();
        let source = FrameSource {
            inspection: Default::default(),
            project: Arc::clone(&mid_snapshot),
            request: partial_req,
            openings: Arc::new(pick::Openings::new(mid_snapshot.board_view(target).unwrap())),
            reference: None,
        };
        let partial_mesh = pack_scene(source, *bounds, state.stock, *thickness, GpuScene::default(), state.bodies.clone());
        let (_sender, receiver) = mpsc::channel();
        let (frames, partial) = mpsc::sync_channel(1);
        app.render_worker.pending =
            Some(PreviewJob { request: partial_req, receiver, partial, progress: Progress::new(&ctx, app.views.host, "Loading 3D components…") });
        frames.send((partial_mesh, None)).unwrap();
        app.poll_render(&ctx);
    }
    let state = h.state().views.active.render.as_ref().unwrap();
    assert!(state.displayed.is_none(), "partial frame is not complete");
    assert_ne!(mid_rev, h.state().session.revision());
    assert_eq!(state.pick_at(canvas, mid_screen), Some(bare), "partial frame picks at its own snapshot");
    assert_eq!(state.pick_at(canvas, old_screen), None);
    assert_eq!(state.pick_at(canvas, new_screen), None);
    let partial_boxes = state.selection_boxes(&BTreeSet::from([bare]));
    assert_eq!(partial_boxes.len(), 1);
    assert!((partial_boxes[0].center().x - mid_pt.x).abs() < 2.0, "{partial_boxes:?} vs {mid_pt:?}");

    let state = h.state_mut().views.active.render.as_mut().unwrap();
    // A partial upload with no visible lands must not consume the zoom. A later upload
    // showing the part resolves it once, at the displayed pad rather than its old position.
    // This board has no configured copper stack, so hide the 0402 lands via the SMD filter.
    state.frame_source.as_mut().unwrap().request.visibility.smd = false;
    assert_eq!(state.take_selection_frame(true), Ok(None));
    assert_eq!(state.frame, Some(BTreeSet::from([bare])));
    state.frame_source.as_mut().unwrap().request.visibility.smd = true;
    assert_ne!(partial_boxes, old_boxes);
    assert_eq!(state.take_selection_frame(false), Ok(None), "wait for a drawable canvas");
    assert_eq!(state.take_selection_frame(true), Ok(Some(partial_boxes[0])));
    assert_eq!(state.take_selection_frame(true), Ok(None));

    // Drop the synthetic pending job and let the real preview rebuild settle to the final revision.
    {
        let app = h.state_mut();
        app.render_worker.pending = None;
        app.views.active.render.as_mut().unwrap().request = None;
    }
    wait_for_preview(&mut h);
    let state = h.state().views.active.render.as_ref().unwrap();
    assert_eq!(state.pick_at(canvas, new_screen), Some(bare), "rebuilt frame picks at the new position");
    assert_eq!(state.pick_at(canvas, old_screen), None);
    let final_boxes = state.selection_boxes(&BTreeSet::from([bare]));
    assert_eq!(final_boxes.len(), 1);
    assert!((final_boxes[0].center().x - new_pt.x).abs() < 2.0, "{final_boxes:?} vs {new_pt:?}");

    // Accept the command against visible lands, then deliver a completed filter rebuild
    // before the focused pane paints. Its notice must not depend on the 2D status bar.
    let app = h.state_mut();
    app.run_window_command(&ctx, "view.select_footprints", &json!({"view":render.0,"footprints":[bare_id]})).unwrap();
    app.run_window_command(&ctx, "view.zoom_to_selection", &json!({"view":render.0})).unwrap();
    let state = app.views.active.render.as_mut().unwrap();
    let camera = state.camera;
    let mut request = state.request.unwrap();
    request.visibility.smd = false;
    state.visibility = request.visibility;
    state.request = Some(request);
    let (bounds, thickness, _) = state.mesh.as_ref().unwrap();
    let source = FrameSource {
        inspection: Default::default(),
        project: Arc::clone(&new_snapshot),
        request,
        openings: Arc::new(pick::Openings::new(new_snapshot.board_view(target).unwrap())),
        reference: None,
    };
    let mesh = pack_scene(source, *bounds, state.stock, *thickness, GpuScene::default(), state.bodies.clone());
    let (sender, receiver) = mpsc::channel();
    let (_frames, partial) = mpsc::sync_channel(1);
    app.render_worker.pending =
        Some(PreviewJob { request, receiver, partial, progress: Progress::new(&ctx, app.views.host, "Updating 3D preview…") });
    sender.send((Ok((mesh, None)), None)).unwrap();
    app.poll_render(&ctx);
    h.step();
    assert_eq!(h.state().views.active.id(), render);
    let state = h.state().views.active.render.as_ref().unwrap();
    assert_eq!(state.displayed, Some(request));
    assert!(state.error.is_none());
    assert_eq!(state.camera, camera);
    assert!(state.frame.is_none());
    assert!(h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(text)
        if text.galley.text().contains("Cannot zoom") && s.clip_rect.intersects(text.visual_bounding_rect()))));

    h.state_mut().views.active.render.as_mut().unwrap().visibility.smd = true;
    wait_for_preview_matching(&mut h, |request| request.visibility.smd);
    let state = h.state().views.active.render.as_ref().unwrap();
    assert_eq!(state.selection_boxes(&BTreeSet::from([bare])), final_boxes);
    assert_eq!(state.camera, camera);
    assert!(state.frame.is_none());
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
    assert_eq!(
        pick::pick(Vec3::new(c.x, c.y, 100.), -Vec3::Z, moved.bodies.as_deref(), &[], Some(&board), None, &moved.source.openings),
        Some(front)
    );
    s.execute("edit.undo", &Value::Null).unwrap();
    let undone = preview(&s, &mut cache, true);
    let restored = undone.bodies.as_deref().unwrap().footprint_bounds(front);
    assert!(near(restored.min, before.min) && near(restored.max, before.max), "{restored:?}");
    assert_eq!(
        pick::pick(Vec3::new(old.x, old.y, 100.), -Vec3::Z, undone.bodies.as_deref(), &[], Some(&board), None, &undone.source.openings),
        Some(front)
    );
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
        net_inspected: false,
        fill_generation: None,
        library_generation: s.libraries().generation(),
        scene: 0,
        color_generation: 0,
        visible_layers: u128::MAX,
        visibility: Visibility { components, ..Visibility::ALL },
    };
    let input = SceneInput { project, enclosure: None, catalog: s.model_catalog(), bodies: None, fill: None, colors: Arc::default() };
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
        net_inspected: false,
        fill_generation: None,
        library_generation: 0,
        scene: 0,
        color_generation: 0,
        visible_layers: u128::MAX,
        visibility: Visibility::ALL,
    };
    let input =
        SceneInput { project, enclosure: None, catalog: Session::default().model_catalog(), bodies: None, fill: None, colors: Arc::default() };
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
