#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pcbcraft_engine::{
    INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP, Session,
    board::{drawing::ADD_DRAWING, setup::LayerPurpose, view::BoardView},
};
use pcbcraft_geometry::{BoundingBox, ErrorCode};
use serde_json::{Value, json};

use super::*;
use crate::{
    camera::{MAX_NM_PER_PIXEL, MIN_NM_PER_PIXEL},
    render::{BACKGROUND, MAX_SIDE, check_size},
};

/// The snapshot size of the committed goldens.
const SIZE: [u32; 2] = [240, 160];
/// The golden tolerance: no channel off by more than 8 of 255 and at most 0.5% of pixels
/// differing at all. An estimate, to be revised once CI has rendered on more machines.
const MAX_CHANNEL: u8 = 8;
const MAX_FRACTION: f64 = 0.005;

fn apply(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

fn view(session: &Session) -> BoardView<'_> {
    let project = session.project().unwrap();
    project.board_view(project.board_target().unwrap()).unwrap()
}

fn draw(session: &mut Session, points: &[[i64; 2]]) {
    let layer = view(session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let points: Vec<_> = points.iter().map(|[x, y]| json!({"x_nm": x, "y_nm": y})).collect();
    apply(session, ADD_DRAWING, json!({"layer":layer,"points":points,"closed":true,"stroke_nm":250_000}));
}

/// A two-layer 50 × 30 mm board built only through shared commands, away from board zero, with
/// a 6 × 4 mm cut-out and a 3 mm via drill so that every named view has something asymmetric.
fn fixture(thickness_nm: Option<i64>) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    if let Some(nm) = thickness_nm {
        let mut setup = session.inspect()["project"]["board"]["setup"].clone();
        setup["stackup"]["finished_thickness_nm"] = json!(nm);
        setup["stackup"]["declared_minimum_thickness_nm"] = json!(nm - 100_000);
        apply(&mut session, SET_BOARD_SETUP, json!({"setup":setup}));
    }
    draw(&mut session, &[[5_000_000, -3_000_000], [55_000_000, -3_000_000], [55_000_000, 27_000_000], [5_000_000, 27_000_000]]);
    draw(&mut session, &[[36_000_000, 8_000_000], [42_000_000, 8_000_000], [42_000_000, 12_000_000], [36_000_000, 12_000_000]]);
    apply(&mut session, "pcb.add_via", json!({"at":{"x_nm":12_000_000,"y_nm":6_000_000},"via_diameter_nm":4_000_000,"via_drill_nm":3_000_000}));
    session
}

/// The scene of the fixture, or `None` on a browser build without the solid kernel, where the
/// refusal itself is checked.
fn scene(session: &Session) -> Option<Scene> {
    let scene = Scene::board(view(session));
    if cfg!(all(target_arch = "wasm32", not(feature = "wasm-kernel"))) {
        assert!(matches!(scene.unwrap_err(), Error::Geometry(error) if error.code() == ErrorCode::KernelUnavailable));
        return None;
    }
    Some(scene.unwrap())
}

fn golden_path(view: NamedView) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots").join(format!("{}.png", view.name()))
}

/// The done test: each named view of the command-built fixture renders headlessly to an image
/// that matches its committed golden PNG within the tolerance. `UPDATE_SNAPSHOTS=1` rewrites
/// the goldens instead, as for the app's other snapshot tests.
#[test]
fn named_view_snapshots_match_the_committed_goldens() {
    let session = fixture(Some(1_600_000));
    let Some(scene) = scene(&session) else { return };
    let update = std::env::var_os("UPDATE_SNAPSHOTS").is_some();
    let mut failures = Vec::new();
    for view in NamedView::ALL {
        let image = snapshot(&scene, view, SIZE).unwrap();
        let path = golden_path(view);
        if update {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, image.to_png().unwrap()).unwrap();
            continue;
        }
        let golden = Image::from_png(&std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))).unwrap();
        match image.difference(&golden) {
            Some(difference) if difference.within(MAX_CHANNEL, MAX_FRACTION) => {}
            difference => failures.push(format!("{}: {difference:?}", view.name())),
        }
    }
    assert!(failures.is_empty(), "snapshots differ from their goldens: {failures:?}");
}

/// The top view shows material at the board and the background through the via drill and the
/// cut-out, so a golden cannot pass by being empty. The project is never touched.
#[test]
fn top_snapshot_shows_the_board_and_its_openings_without_editing() {
    let session = fixture(Some(1_600_000));
    let revision = session.revision();
    let before = pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    let Some(scene) = scene(&session) else { return };
    let image = snapshot(&scene, NamedView::Top, SIZE).unwrap();
    let camera = Camera::named(NamedView::Top, &scene.bounds(), SIZE);
    // Authored board points; board/1 negates Y.
    let pixel = |x_nm: i64, y_nm: i64| {
        let [x, y, _] = camera.project([x_nm as f64, -y_nm as f64, 0.0], SIZE);
        image.pixel(x as u32, y as u32).unwrap()
    };
    assert_ne!(pixel(20_000_000, 20_000_000), BACKGROUND, "solid board material");
    assert_eq!(pixel(12_000_000, 6_000_000), BACKGROUND, "through the via drill");
    assert_eq!(pixel(39_000_000, 10_000_000), BACKGROUND, "through the cut-out");
    assert_eq!(pixel(3_000_000, 1_000_000), BACKGROUND, "outside the outline");
    assert_eq!(session.revision(), revision);
    assert_eq!(pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// Without a declared finished thickness the scene carries the labelled nominal fallback.
#[test]
fn undeclared_thickness_is_the_labelled_nominal_fallback() {
    let session = fixture(None);
    let Some(scene) = scene(&session) else { return };
    assert_eq!(scene.thickness(), pcbcraft_board_solid::Thickness::NominalFallback);
    assert_eq!(scene.bounds().min_nm[2], -pcbcraft_board_solid::NOMINAL_THICKNESS_NM);
    assert!(scene.triangle_count() > 0);
}

/// Each named view looks at the board from its own side, round-trips through its name and key,
/// and is recognised again from the fitted camera.
#[test]
fn named_views_look_from_their_sides() {
    let bounds = BoundingBox { min_nm: [0, -30_000_000, -1_600_000], max_nm: [50_000_000, 0, 0] };
    let toward = |view| Camera::named(view, &bounds, SIZE).toward_viewer();
    assert_eq!(toward(NamedView::Top), [0.0, 0.0, 1.0]);
    assert_eq!(toward(NamedView::Bottom), [0.0, 0.0, -1.0]);
    assert_eq!(toward(NamedView::Front), [0.0, -1.0, 0.0]);
    assert_eq!(toward(NamedView::Back), [0.0, 1.0, 0.0]);
    assert_eq!(toward(NamedView::Left), [-1.0, 0.0, 0.0]);
    assert_eq!(toward(NamedView::Right), [1.0, 0.0, 0.0]);
    let iso = toward(NamedView::Iso);
    assert!(iso.iter().map(|v| v.abs()).all(|v| (v - 1.0 / 3f64.sqrt()).abs() < 1e-12) && iso[0] > 0.0 && iso[1] < 0.0 && iso[2] > 0.0, "{iso:?}");
    // The bottom view is turned over about Y, like the 2D flipped view: board X runs left.
    assert_eq!(Camera::named(NamedView::Bottom, &bounds, SIZE).right(), [-1.0, 0.0, 0.0]);
    for view in NamedView::ALL {
        assert_eq!(NamedView::from_name(view.name()), Some(view));
        assert_eq!(NamedView::from_key(view.key()), Some(view));
        assert_eq!(Camera::named(view, &bounds, SIZE).named_view(), Some(view));
    }
    assert_eq!(NamedView::from_name("Top"), None);
    assert_eq!(NamedView::from_key('7'), None);
}

/// A named view frames the box: centred, and filling 90% of the tighter viewport axis.
#[test]
fn named_views_fit_the_board() {
    let bounds = BoundingBox { min_nm: [0, -30_000_000, -1_600_000], max_nm: [50_000_000, 0, 0] };
    let camera = Camera::named(NamedView::Top, &bounds, SIZE);
    assert_eq!(camera.target_nm(), [25_000_000.0, -15_000_000.0, -800_000.0]);
    // 50 mm across 216 px is tighter than 30 mm across 144 px.
    assert!((camera.nm_per_px() - 50_000_000.0 / 216.0).abs() < 1e-6, "{}", camera.nm_per_px());
    let [left, top, _] = camera.project([0.0, 0.0, 0.0], SIZE);
    assert!((left - 12.0).abs() < 1e-6 && (top - (80.0 - 15_000_000.0 / camera.nm_per_px())).abs() < 1e-6, "{left} {top}");
}

fn assert_close(a: [f64; 3], b: [f64; 3]) {
    assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-12), "{a:?} != {b:?}");
}

/// Orbiting turns like a turntable: a horizontal drag turns about board Z with the right axis
/// level, and a vertical drag stops at straight down and straight up instead of rolling over.
#[test]
fn orbit_turns_about_board_z_and_stops_at_the_poles() {
    let bounds = BoundingBox { min_nm: [0, -30_000_000, -1_600_000], max_nm: [50_000_000, 0, 0] };
    let mut camera = Camera::named(NamedView::Front, &bounds, SIZE);
    // 180 px at 0.5 degrees per pixel: a quarter turn from the front to the left side.
    camera.orbit([180.0, 0.0]);
    let left = Camera::named(NamedView::Left, &bounds, SIZE);
    assert_close(camera.right(), left.right());
    assert_close(camera.up(), left.up());
    camera.orbit([0.0, 10_000.0]);
    assert_close(camera.toward_viewer(), [0.0, 0.0, 1.0]);
    assert_eq!(camera.right()[2], 0.0);
    camera.orbit([0.0, -20_000.0]);
    assert_close(camera.toward_viewer(), [0.0, 0.0, -1.0]);
    assert_eq!(camera.target_nm(), left.target_nm(), "orbiting turns about the target");
}

/// Panning moves the board with the pointer, and zooming keeps the board point under the
/// pointer where it was.
#[test]
fn pan_and_zoom_keep_the_board_under_the_pointer() {
    let bounds = BoundingBox { min_nm: [0, -30_000_000, -1_600_000], max_nm: [50_000_000, 0, 0] };
    let mut camera = Camera::named(NamedView::Iso, &bounds, SIZE);
    let corner = [50_000_000.0, 0.0, 0.0];
    let before = camera.project(corner, SIZE);
    camera.pan([5.0, -3.0]);
    let after = camera.project(corner, SIZE);
    assert!((after[0] - before[0] - 5.0).abs() < 1e-9 && (after[1] - before[1] + 3.0).abs() < 1e-9, "{before:?} {after:?}");
    let scale = camera.nm_per_px();
    camera.zoom(2.0, [after[0], after[1]], SIZE);
    let zoomed = camera.project(corner, SIZE);
    assert_eq!(camera.nm_per_px(), scale / 2.0);
    assert!((zoomed[0] - after[0]).abs() < 1e-9 && (zoomed[1] - after[1]).abs() < 1e-9, "{after:?} {zoomed:?}");
}

/// Zoom stops at its limits, and a factor that is not positive and finite changes nothing.
#[test]
fn zoom_stays_within_its_limits() {
    let bounds = BoundingBox { min_nm: [0, -30_000_000, -1_600_000], max_nm: [50_000_000, 0, 0] };
    let mut camera = Camera::named(NamedView::Top, &bounds, SIZE);
    let fitted = camera;
    for factor in [0.0, -2.0, f64::NAN, f64::INFINITY] {
        camera.zoom(factor, [0.0, 0.0], SIZE);
        assert_eq!(camera, fitted, "factor {factor}");
    }
    camera.zoom(1e12, [120.0, 80.0], SIZE);
    assert_eq!(camera.nm_per_px(), MIN_NM_PER_PIXEL);
    camera.zoom(1e-12, [120.0, 80.0], SIZE);
    assert_eq!(camera.nm_per_px(), MAX_NM_PER_PIXEL);
}

/// The golden tolerance accepts a channel 8 away and refuses 9; it accepts 0.5% of pixels
/// differing and refuses one pixel more.
#[test]
fn golden_tolerance_accepts_the_last_good_difference_and_refuses_the_first_bad() {
    let base = Image::filled([100, 100], [100, 100, 100, 255]).unwrap();
    let with = |pixels: u32, offset: u8| {
        let mut image = base.clone();
        for index in 0..pixels {
            image.set_pixel(index % 100, index / 100, [100 + offset, 100, 100, 255]);
        }
        image.difference(&base).unwrap()
    };
    assert!(with(1, 8).within(MAX_CHANNEL, MAX_FRACTION));
    assert!(!with(1, 9).within(MAX_CHANNEL, MAX_FRACTION));
    assert!(with(50, 1).within(MAX_CHANNEL, MAX_FRACTION));
    assert!(!with(51, 1).within(MAX_CHANNEL, MAX_FRACTION));
    assert_eq!(base.difference(&Image::filled([100, 99], [0; 4]).unwrap()), None, "sizes differ");
}

/// Snapshot sides run from 1 to the maximum; zero and one past the maximum are refused.
#[test]
fn snapshot_sizes_are_bounded() {
    assert!(check_size([1, 1]).is_ok());
    assert!(check_size([MAX_SIDE, 1]).is_ok());
    assert!(matches!(check_size([MAX_SIDE + 1, 1]), Err(Error::InvalidSize { width, height: 1 }) if width == MAX_SIDE + 1));
    assert!(matches!(check_size([4, 0]), Err(Error::InvalidSize { .. })));
    let session = fixture(Some(1_600_000));
    let Some(scene) = scene(&session) else { return };
    assert!(matches!(snapshot(&scene, NamedView::Top, [0, 10]), Err(Error::InvalidSize { .. })));
}

/// A snapshot survives PNG encoding unchanged, and a PNG that is not one is refused.
#[test]
fn png_round_trip_keeps_every_pixel() {
    let mut image = Image::filled([3, 2], [1, 2, 3, 255]).unwrap();
    image.set_pixel(2, 1, [250, 0, 7, 128]);
    assert_eq!(Image::from_png(&image.to_png().unwrap()).unwrap(), image);
    assert!(matches!(Image::from_png(b"not a png"), Err(Error::Png(_))));
}

/// A 50 × 30 mm board built through shared commands with two 1 mm via drills whose centres are
/// 20 mm apart along X.
fn two_hole_fixture() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    draw(&mut session, &[[0, 0], [50_000_000, 0], [50_000_000, 30_000_000], [0, 30_000_000]]);
    for x_nm in [15_000_000, 35_000_000] {
        apply(&mut session, "pcb.add_via", json!({"at":{"x_nm":x_nm,"y_nm":10_000_000},"via_diameter_nm":1_600_000,"via_drill_nm":1_000_000}));
    }
    session
}

/// A closed axis-aligned box body from its least to its greatest corner, in board/1 nanometres.
fn box_body(name: &str, min: [i64; 3], max: [i64; 3]) -> SceneBody {
    let corner = |i: usize| [0, 1, 2].map(|axis| if (i >> axis) & 1 == 1 { max[axis] } else { min[axis] });
    let positions_nm = (0..8).map(corner).collect();
    let faces = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
    let triangles = faces.iter().flat_map(|[a, b, c, d]| [[*a, *b, *c], [*a, *c, *d]]).collect();
    SceneBody {
        name: name.to_owned(),
        kind: BodyKind::Part,
        color: [60, 60, 60],
        mesh: pcbcraft_geometry::substrate::BoardMesh { positions_nm, triangles },
    }
}

/// A 4 × 4 × 2 mm part body standing on the finished top surface between the two holes.
fn part_on_top() -> SceneBody {
    box_body("U1", [23_000_000, -12_000_000, 0], [27_000_000, -8_000_000, 2_000_000])
}

/// The done test: the two hole centres measure 20.000000 mm apart, exactly, and a Z section at
/// half the board thickness cuts the board and no part body. Neither changes the project.
#[test]
fn hole_centres_measure_exactly_and_a_half_thickness_z_section_cuts_only_the_board() {
    let session = two_hole_fixture();
    let revision = session.revision();
    let before = pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    let Some(scene) = scene(&session) else { return };
    let scene = scene.with_body(part_on_top());
    let mut holes = scene.holes().to_vec();
    holes.sort_by_key(|hole| hole.center_nm);
    assert_eq!(holes.len(), 2, "{holes:?}");
    // Board/1 negates Y; hole centres sit on the finished top surface.
    assert_eq!(holes[0].center_nm, [15_000_000, -10_000_000, 0]);
    assert_eq!(holes[1].center_nm, [35_000_000, -10_000_000, 0]);
    let distance = measure::Distance::between(holes[0].center_nm, holes[1].center_nm);
    assert_eq!(distance.nm(), 20_000_000.0);
    assert_eq!(distance.mm_label(), "20.000000 mm");

    let thickness = scene.thickness().nm();
    let plane = section::Plane::new(section::Axis::Z, -thickness / 2, 0.0, section::Keep::Negative).unwrap();
    let cuts = section::section(&scene, &plane);
    assert_eq!(cuts.iter().map(|cut| cut.kind).collect::<Vec<_>>(), [BodyKind::Substrate], "{cuts:?}");
    let segments = &cuts[0].segments;
    assert!(!segments.is_empty());
    assert!(segments.iter().flatten().all(|point| (point[2] + thickness as f64 / 2.0).abs() < 1e-6), "every cut edge lies in the plane");
    let reach = |axis: usize, pick: fn(f64, f64) -> f64, start: f64| segments.iter().flatten().map(|point| point[axis]).fold(start, pick);
    assert_eq!((reach(0, f64::min, f64::INFINITY), reach(0, f64::max, f64::NEG_INFINITY)), (0.0, 50_000_000.0), "the cut spans the board");

    assert_eq!(session.revision(), revision);
    assert_eq!(pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// A path through three points reports each leg and the total.
#[test]
fn measure_path_three_points() {
    let mm = |x: i64, y: i64| [x * 1_000_000, y * 1_000_000, 0];
    let path = measure::Path::through(&[mm(0, 0), mm(3, 4), mm(3, 10)]);
    assert_eq!(path.legs.iter().map(measure::Distance::mm_label).collect::<Vec<_>>(), ["5.000000 mm", "6.000000 mm"]);
    assert_eq!(path.total_mm_label(), "11.000000 mm");
    assert_eq!(measure::Path::through(&[mm(1, 1)]).total_nm(), 0.0);
}

/// An X plane through a part's centre cuts that part's body and the board under it; a Z plane at
/// half the board thickness cuts neither the part nor anything above the board.
#[test]
fn section_x_offset() {
    let session = two_hole_fixture();
    let Some(scene) = scene(&session) else { return };
    let scene = scene.with_body(part_on_top());
    let names = |plane: section::Plane| section::section(&scene, &plane).into_iter().map(|cut| (cut.kind, cut.name)).collect::<Vec<_>>();
    let x = names(section::Plane::new(section::Axis::X, 25_000_000, 0.0, section::Keep::Positive).unwrap());
    assert!(x.iter().any(|(kind, name)| *kind == BodyKind::Part && name == "U1"), "{x:?}");
    assert!(x.iter().any(|(kind, _)| *kind == BodyKind::Substrate), "{x:?}");
    let z = names(section::Plane::new(section::Axis::Z, -scene.thickness().nm() / 2, 0.0, section::Keep::Positive).unwrap());
    assert!(z.iter().all(|(kind, _)| *kind == BodyKind::Substrate), "{z:?}");
    // Beside the part, the X plane misses it.
    let beside = names(section::Plane::new(section::Axis::X, 40_000_000, 0.0, section::Keep::Positive).unwrap());
    assert!(beside.iter().all(|(kind, _)| *kind == BodyKind::Substrate), "{beside:?}");
}

/// A tilt beyond ±89° or not a number is refused; the limits themselves and the sides are kept.
#[test]
fn section_tilt_refused_out_of_range() {
    use section::{Axis, Keep, Plane};
    assert!(matches!(Plane::new(Axis::Z, 0, 95.0, Keep::Positive), Err(Error::InvalidTilt(tilt)) if tilt == 95.0));
    for tilt in [-89.5, 90.0, f64::NAN, f64::INFINITY] {
        assert!(matches!(Plane::new(Axis::X, 0, tilt, Keep::Positive), Err(Error::InvalidTilt(_))), "{tilt}");
    }
    for tilt in [-89.0, 0.0, 89.0] {
        assert!(Plane::new(Axis::Y, 0, tilt, Keep::Positive).is_ok(), "{tilt}");
    }
    let tilted = Plane::new(Axis::Z, 0, 45.0, Keep::Positive).unwrap();
    let normal = tilted.normal();
    assert!((normal[1] + 0.5f64.sqrt()).abs() < 1e-12 && (normal[2] - 0.5f64.sqrt()).abs() < 1e-12, "{normal:?}");
    assert!(tilted.keeps([0.0, 0.0, 1.0]) && !tilted.keeps([0.0, 0.0, -1.0]));
    let negative = Plane::new(Axis::Z, 0, 0.0, Keep::Negative).unwrap();
    assert!(negative.keeps([0.0, 0.0, -1.0]) && negative.keeps([0.0, 0.0, 0.0]) && !negative.keeps([0.0, 0.0, 1.0]));
}
