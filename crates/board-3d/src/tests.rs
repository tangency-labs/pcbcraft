#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pcbcraft_engine::{
    INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP, Session,
    board::{drawing::ADD_DRAWING, setup::LayerPurpose, view::BoardView},
};
use pcbcraft_geometry::{BoundingBox, ErrorCode};
use serde_json::{Value, json};

use super::*;
use crate::{
    camera::{MAX_NM_PER_PIXEL, MIN_NM_PER_PIXEL, dot},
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
    if points.len() <= 256 {
        let points: Vec<_> = points.iter().map(|[x, y]| json!({"x_nm": x, "y_nm": y})).collect();
        apply(session, ADD_DRAWING, json!({"layer":layer,"points":points,"closed":true,"stroke_nm":250_000}));
        return;
    }
    // Board drawings accept at most 256 vertices per polyline; chain open polylines around the loop.
    let mut start = 0;
    while start < points.len() {
        let end = (start + 255).min(points.len());
        let mut chunk: Vec<_> = points[start..end].iter().map(|[x, y]| json!({"x_nm": x, "y_nm": y})).collect();
        let next = points[end % points.len()];
        chunk.push(json!({"x_nm": next[0], "y_nm": next[1]}));
        apply(session, ADD_DRAWING, json!({"layer":layer,"points":chunk,"closed":false,"stroke_nm":250_000}));
        start = end;
    }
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

fn update_snapshots(value: Option<&std::ffi::OsStr>) -> bool {
    value == Some(std::ffi::OsStr::new("1"))
}

#[test]
fn golden_rewrites_require_an_explicit_one() {
    for (value, rewrite) in [(None, false), (Some(""), false), (Some("0"), false), (Some("1"), true)] {
        assert_eq!(update_snapshots(value.map(std::ffi::OsStr::new)), rewrite);
    }
}

/// The done test: each named view of the command-built fixture renders headlessly to an image
/// that matches its committed golden PNG within the tolerance. `UPDATE_SNAPSHOTS=1` rewrites
/// the goldens instead, as for the app's other snapshot tests.
#[test]
fn named_view_snapshots_match_the_committed_goldens() {
    let session = fixture(Some(1_600_000));
    let Some(scene) = scene(&session) else { return };
    let update = update_snapshots(std::env::var_os("UPDATE_SNAPSHOTS").as_deref());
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

#[test]
fn stationary_orbit_preserves_the_camera() {
    let bounds = BoundingBox { min_nm: [0, -30_000_000, -1_600_000], max_nm: [50_000_000, 0, 0] };
    for view in NamedView::ALL {
        let fitted = Camera::named(view, &bounds, SIZE);
        let mut camera = fitted;
        camera.orbit([0.0, -0.0]);
        assert_eq!(camera.named_view(), Some(view));
        assert_eq!(camera, fitted);

        camera.orbit([3.0, -7.0]);
        let rotated = camera;
        camera.orbit([0.0, 0.0]);
        assert_eq!(camera, rotated);
    }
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

/// Non-finite pointer deltas and zoom anchors are ignored without mutating camera state or
/// breaking the camera's orthonormal basis.
#[test]
fn non_finite_camera_inputs_are_noops_and_preserve_orthonormality() {
    let bounds = BoundingBox { min_nm: [0, -30_000_000, -1_600_000], max_nm: [50_000_000, 0, 0] };
    let assert_orthonormal = |camera: &Camera| {
        let right = camera.right();
        let up = camera.up();
        let toward = camera.toward_viewer();
        for axis in [right, up, toward] {
            assert!(axis.iter().all(|v| v.is_finite()), "non-finite axis: {axis:?}");
            assert!((dot(axis, axis) - 1.0).abs() < 1e-12, "non-unit axis: {axis:?}");
        }
        assert!(dot(right, up).abs() < 1e-12, "right and up not orthogonal: {right:?} {up:?}");
        assert!(dot(right, toward).abs() < 1e-12, "right and toward not orthogonal");
        assert!(dot(up, toward).abs() < 1e-12, "up and toward not orthogonal");
        assert!(camera.target_nm().iter().all(|v| v.is_finite()), "non-finite target: {:?}", camera.target_nm());
        assert!(camera.nm_per_px().is_finite() && camera.nm_per_px() > 0.0);
    };

    let bad_pairs = [
        [180.0, f64::NAN],
        [f64::NAN, 10.0],
        [f64::NAN, f64::NAN],
        [f64::INFINITY, 0.0],
        [0.0, f64::NEG_INFINITY],
        [f64::NEG_INFINITY, f64::INFINITY],
    ];
    for view in [NamedView::Top, NamedView::Iso] {
        let fitted = Camera::named(view, &bounds, SIZE);
        assert_orthonormal(&fitted);
        for bad in bad_pairs {
            let mut camera = fitted;
            camera.orbit(bad);
            assert_eq!(camera, fitted, "orbit({bad:?}) from {view:?} mutated camera");
            assert_orthonormal(&camera);

            camera.pan(bad);
            assert_eq!(camera, fitted, "pan({bad:?}) from {view:?} mutated camera");
            assert_orthonormal(&camera);

            camera.zoom(2.0, bad, SIZE);
            assert_eq!(camera, fitted, "zoom(2.0, {bad:?}) from {view:?} mutated camera");
            assert_orthonormal(&camera);
        }
    }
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

/// RGB transparency affects exactly the keyed colour, including when comparing golden images.
#[test]
fn rgb_png_transparency_key_is_preserved_in_golden_comparisons() {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_trns([0, 1, 0, 2, 0, 3].as_slice());
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[1, 2, 3, 1, 2, 4]).unwrap();
    writer.finish().unwrap();

    let golden = Image::from_png(&bytes).unwrap();
    let mut rendered = Image::filled([2, 1], [1, 2, 3, 255]).unwrap();
    rendered.set_pixel(1, 0, [1, 2, 4, 255]);
    assert!(!rendered.difference(&golden).unwrap().within(MAX_CHANNEL, MAX_FRACTION));
    rendered.set_pixel(0, 0, [1, 2, 3, 0]);
    assert_eq!(rendered, golden);
}

/// Expanding a transparency key must not implicitly enable paletted source images.
#[test]
fn indexed_png_is_still_refused_before_expansion() {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
    encoder.set_color(png::ColorType::Indexed);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_palette([1, 2, 3].as_slice());
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[0]).unwrap();
    writer.finish().unwrap();
    assert!(matches!(Image::from_png(&bytes), Err(Error::Png(message)) if message.contains("unsupported PNG colour type Indexed")));
}

/// Tiny accepted viewports (such as 1×1 on a 20×10 mm board) still frame the entire bounding box
/// at 90% of the tighter axis without clipping, and sub-pixel solids clamp to 1 nm/px without
/// overflowing the frame.
#[test]
fn tiny_viewport_still_fits_without_clipping() {
    let bounds = BoundingBox { min_nm: [0, -10_000_000, -1_600_000], max_nm: [20_000_000, 0, 0] };
    let mut camera = Camera::named(NamedView::Top, &bounds, [1, 1]);
    assert!((camera.nm_per_px() - 20_000_000.0 / 0.9).abs() < 1e-6, "{}", camera.nm_per_px());
    for corner in 0..8 {
        let point = [0, 1, 2].map(|i| if corner & (1 << i) == 0 { bounds.min_nm[i] } else { bounds.max_nm[i] } as f64);
        let [x, y, _] = camera.project(point, [1, 1]);
        assert!((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y), "corner {corner} clipped at ({x}, {y})");
    }
    let [left, top, _] = camera.project([0.0, 0.0, 0.0], [1, 1]);
    let [right, bottom, _] = camera.project([20_000_000.0, -10_000_000.0, 0.0], [1, 1]);
    assert!((left - 0.05).abs() < 1e-9 && (right - 0.95).abs() < 1e-9, "{left}..{right}");
    assert!((top - 0.275).abs() < 1e-9 && (bottom - 0.725).abs() < 1e-9, "{top}..{bottom}");
    // Zooming out from a wider-than-10mm/px fit must not jump inward.
    let before = camera.nm_per_px();
    camera.zoom(0.5, [0.5, 0.5], [1, 1]);
    assert_eq!(camera.nm_per_px(), before);

    // Sub-pixel solids stay inside the frame at the 1 nm/px closest zoom limit.
    let tiny = BoundingBox { min_nm: [0, -100, -100], max_nm: [100, 0, 0] };
    let tiny_cam = Camera::named(NamedView::Top, &tiny, [4096, 4096]);
    assert_eq!(tiny_cam.nm_per_px(), MIN_NM_PER_PIXEL);
    let [tx, ty, _] = tiny_cam.project([100.0, 0.0, 0.0], [4096, 4096]);
    assert!((0.0..=4096.0).contains(&tx) && (0.0..=4096.0).contains(&ty));
}

/// Cancellable rendering matches `render` pixel-for-pixel when uncancelled and stops early when
/// cancelled before or mid-render.
#[test]
fn render_cancellable_stops_when_cancelled_and_matches_render_otherwise() {
    use std::cell::Cell;

    let session = fixture(Some(1_600_000));
    let Some(scene) = scene(&session) else { return };
    let camera = Camera::named(NamedView::Iso, &scene.bounds(), SIZE);
    let expected = render(&scene, &camera, SIZE).unwrap();
    let actual = render_cancellable(&scene, &camera, SIZE, || false).unwrap().unwrap();
    assert_eq!(actual, expected);

    // Immediate cancellation skips work and returns None.
    assert_eq!(render_cancellable(&scene, &camera, SIZE, || true).unwrap(), None);

    // Mid-render cancellation aborts well before visiting all triangles.
    let polls = Cell::new(0usize);
    let cancelled = render_cancellable(&scene, &camera, SIZE, || {
        let count = polls.get() + 1;
        polls.set(count);
        count > 3
    })
    .unwrap();
    assert_eq!(cancelled, None);
    assert!(polls.get() <= 5, "expected prompt cancellation, got {} polls", polls.get());
}

/// A 4-layer 1.6 mm board built through shared commands: `outline` as its Board Outline, the
/// `cutouts` as inner contours and a `grid` × `grid` array of 0.6 mm through vias at a 12 mm
/// (or tighter, to fit) pitch inside the 150 × 120 mm middle of the board.
fn measured_board(outline: &[[i64; 2]], cutouts: &[[[i64; 2]; 4]], grid: i64) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers": 4}));
    let mut setup = session.inspect()["project"]["board"]["setup"].clone();
    setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    setup["stackup"]["declared_minimum_thickness_nm"] = json!(1_500_000);
    apply(&mut session, SET_BOARD_SETUP, json!({"setup": setup}));
    draw(&mut session, outline);
    for cutout in cutouts {
        draw(&mut session, cutout);
    }
    let pitch = (12_000_000).min(120_000_000 / grid.max(1));
    for row in 0..grid {
        for col in 0..grid {
            let at = json!({"x_nm": 45_000_000 + col * pitch, "y_nm": 20_000_000 + row * pitch});
            apply(&mut session, "pcb.add_via", json!({"at": at, "via_diameter_nm": 1_200_000, "via_drill_nm": 600_000}));
        }
    }
    session
}

/// Build the scene and time one first frame and ten orbit repeat frames at three representative
/// snapshot sizes (`720 × 504`, `1024 × 717` and the `800 × 600` CLI default).
fn measure(label: &str, session: &Session) {
    use std::time::Instant;
    let start = Instant::now();
    let scene = Scene::board(view(session)).unwrap();
    let build_ms = start.elapsed().as_secs_f64() * 1000.0;
    let board = view(session);
    let vertices: usize = scene.bodies().iter().map(|body| body.mesh.positions_nm.len()).sum();
    println!(
        "BOARD_3D_BENCH board={label} outline_points={} vias={} bodies={} vertices={vertices} triangles={} scene_build_ms={build_ms:.1}",
        board.drawings().iter().map(|drawing| drawing.points.len()).sum::<usize>(),
        board.vias().len(),
        scene.bodies().len(),
        scene.triangle_count(),
    );
    for (tag, size) in [("720x504", [720, 504]), ("1024x717", [1024, 717]), ("cli_800x600", [800, 600])] {
        let mut camera = Camera::named(NamedView::Iso, &scene.bounds(), size);
        let start = Instant::now();
        let first = render_cancellable(&scene, &camera, size, || false).unwrap().unwrap();
        let first_ms = start.elapsed().as_secs_f64() * 1000.0;
        assert_eq!([first.width(), first.height()], size);
        let mut repeat: Vec<f64> = (0..10)
            .map(|_| {
                camera.orbit([18.0, -6.0]);
                let start = Instant::now();
                let frame = render_cancellable(&scene, &camera, size, || false).unwrap().unwrap();
                assert_eq!([frame.width(), frame.height()], size);
                start.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        repeat.sort_by(f64::total_cmp);
        println!(
            "BOARD_3D_BENCH board={label} viewport={tag} size={}x{} first_frame_ms={:.1} (build {build_ms:.1} + render {first_ms:.1}) repeat_orbit_upper_median_ms={:.1} repeat_orbit_max_ms={:.1}",
            size[0],
            size[1],
            build_ms + first_ms,
            repeat[repeat.len() / 2],
            repeat[repeat.len() - 1],
        );
    }
}

/// Release measurement on a representative large board: 200 × 150 mm, four cut-outs and 100
/// vias (104 openings). Prints object and mesh counts, the first frame (solid build plus render)
/// and repeat orbit frames; the numbers are recorded in the 3D view docs.
#[test]
#[ignore = "release performance measurement; run with --release --ignored --nocapture"]
fn bench_large_board_3d() {
    let cutouts = [[15, 15, 35, 30], [165, 15, 185, 30], [15, 120, 35, 135], [165, 120, 185, 135]]
        .map(|[x0, y0, x1, y1]| [[x0, y0], [x1, y0], [x1, y1], [x0, y1]].map(|p| p.map(|mm: i64| mm * 1_000_000)));
    let session = measured_board(&[[0, 0], [200_000_000, 0], [200_000_000, 150_000_000], [0, 150_000_000]], &cutouts, 10);
    measure("200x150mm-4cutouts-100vias", &session);
}
