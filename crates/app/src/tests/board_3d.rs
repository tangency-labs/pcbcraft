//! The 3D view card: view keys, camera gestures and the shared snapshots, on a board built
//! through the same commands as MCP.
use super::*;
use pcbcraft_board_3d::{Image, NamedView, Scene, snapshot};
use pcbcraft_engine::{ADD_DRAWING, INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP, board::setup::LayerPurpose, persistence::encode_documents};

fn apply(h: &mut Harness<'_, PcbApp>, command: &str, mut params: Value) {
    params["expected_revision"] = json!(h.state().session.revision());
    h.state_mut().session.apply(command, &params).unwrap();
}

fn outline(h: &mut Harness<'_, PcbApp>, points: &[[i64; 2]]) {
    let project = h.state().session.project().unwrap();
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    let layer = board.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let points: Vec<_> = points.iter().map(|[x, y]| json!({"x_nm": x, "y_nm": y})).collect();
    apply(h, ADD_DRAWING, json!({"layer":layer,"points":points,"closed":true,"stroke_nm":250_000}));
}

/// The fixture of the board-3d goldens, built through shared commands in the app's session:
/// a 50 × 30 mm two-layer board 1.6 mm thick with a cut-out and a 3 mm via drill.
fn fixture<'a>() -> Harness<'a, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().preferences.units = pcbcraft_chrome::units::Unit::Mm;
    h.state_mut().run("project.new", &json!({"create_board":true}));
    apply(&mut h, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let mut setup = h.state().session.inspect()["project"]["board"]["setup"].clone();
    setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    setup["stackup"]["declared_minimum_thickness_nm"] = json!(1_500_000);
    apply(&mut h, SET_BOARD_SETUP, json!({"setup":setup}));
    outline(&mut h, &[[5_000_000, -3_000_000], [55_000_000, -3_000_000], [55_000_000, 27_000_000], [5_000_000, 27_000_000]]);
    outline(&mut h, &[[36_000_000, 8_000_000], [42_000_000, 8_000_000], [42_000_000, 12_000_000], [36_000_000, 12_000_000]]);
    apply(&mut h, "pcb.add_via", json!({"at":{"x_nm":12_000_000,"y_nm":6_000_000},"via_diameter_nm":4_000_000,"via_drill_nm":3_000_000}));
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    h
}

/// The done test through the window: View › 3D view opens the card; with the pointer over it
/// each named view key turns the camera to that view, and the snapshot of that view of the
/// open board matches the committed golden. Orbiting leaves the named views, a key returns,
/// and nothing edits the project.
#[test]
fn view_keys_pick_named_views_that_match_the_goldens_without_editing() {
    let mut h = fixture();
    let revision = h.state().session.revision();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    click(&mut h, "View");
    click(&mut h, "Show the board in 3D: keys 1 to 6 and 0 pick the named views");
    assert!(h.state().views.active.board.view3d.open);
    assert!(h.query_by_label_contains("board 1.6 mm thick").is_some(), "the declared thickness, not labelled nominal");
    assert_eq!(h.state().views.active.board.view3d.camera().and_then(|camera| camera.named_view()), Some(NamedView::Iso));
    let centre = h.state().views.active.board.view3d.viewport.center();
    assert!(h.state().views.active.board.view3d.viewport.is_positive());
    let keys = [
        (egui::Key::Num1, NamedView::Top),
        (egui::Key::Num2, NamedView::Bottom),
        (egui::Key::Num3, NamedView::Front),
        (egui::Key::Num4, NamedView::Back),
        (egui::Key::Num5, NamedView::Left),
        (egui::Key::Num6, NamedView::Right),
        (egui::Key::Num0, NamedView::Iso),
    ];
    let project = h.state().session.project().unwrap();
    let scene = Scene::board(project.board_view(project.board_target().unwrap()).unwrap()).unwrap();
    for (key, view) in keys {
        h.hover_at(centre);
        h.run();
        h.key_press(key);
        h.run();
        assert_eq!(h.state().views.active.board.view3d.camera().and_then(|camera| camera.named_view()), Some(view), "{key:?}");
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../board-3d/tests/snapshots").join(format!("{}.png", view.name()));
        let golden = Image::from_png(&std::fs::read(&path).unwrap()).unwrap();
        let difference = snapshot(&scene, view, [golden.width(), golden.height()]).unwrap().difference(&golden).unwrap();
        assert!(difference.within(8, 0.005), "{}: {difference:?}", view.name());
    }
    h.drag_at(centre);
    h.run();
    h.hover_at(centre + egui::vec2(40., 0.));
    h.run();
    h.drop_at(centre + egui::vec2(40., 0.));
    h.run();
    assert_eq!(h.state().views.active.board.view3d.camera().and_then(|camera| camera.named_view()), None, "orbiting leaves the named views");
    h.hover_at(centre);
    h.run();
    h.key_press(egui::Key::Num1);
    h.run();
    assert_eq!(h.state().views.active.board.view3d.camera().and_then(|camera| camera.named_view()), Some(NamedView::Top));
    assert_eq!(h.state().session.revision(), revision, "the 3D view never edits the project");
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    click(&mut h, "Close");
    assert!(!h.state().views.active.board.view3d.open);
}

/// A digit key away from the card does not change the 3D camera.
#[test]
fn view_keys_need_the_pointer_over_the_card() {
    let mut h = fixture();
    click(&mut h, "View");
    click(&mut h, "Show the board in 3D: keys 1 to 6 and 0 pick the named views");
    let canvas = h.get_by_label("PCB canvas").rect();
    h.hover_at(canvas.left_top() + egui::vec2(40., 40.));
    h.run();
    h.key_press(egui::Key::Num1);
    h.run();
    assert_eq!(h.state().views.active.board.view3d.camera().and_then(|camera| camera.named_view()), Some(NamedView::Iso));
}
