//! Saved-revision fixtures, desktop dialog integration and overlay pixel regression.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::{Dialog, PcbApp};
use egui::Key;
use egui_kittest::{Harness, kittest::Queryable};
use pcbcraft_engine::{
    CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR, Session,
    board::{drawing, track, zones},
    persistence::encode_packed,
};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, sync::Arc, time::Instant};

/// Build an empty, two-layer revision through the same commands as the editor.
fn session() -> (Session, Uuid) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    edit(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let project = session.project().unwrap();
    let view = project.board_view(project.resolve_board(None).unwrap()).unwrap();
    let copper = view.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Copper).unwrap().id;
    (session, copper)
}

/// Use revision-checked catalog commands for every fixture edit.
fn edit(session: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params).unwrap();
}

/// Write the real saved format instead of hand-authoring project JSON.
fn save(session: &Session, path: &Path) -> Vec<u8> {
    let bytes = encode_packed(session.snapshot().unwrap()).unwrap();
    fs::write(path, &bytes).unwrap();
    bytes
}

struct Pair {
    _temp: tempfile::TempDir,
    before: PathBuf,
    after: PathBuf,
    bytes: [Vec<u8>; 2],
}

/// A removed horizontal track and one moved via make exactly two changed rows.
fn pair() -> Pair {
    let dir = tempfile::tempdir().unwrap();
    let before = dir.path().join("before revision.pc");
    let after = dir.path().join("after revision.pc");
    let (mut session, layer) = session();
    edit(&mut session, track::ADD_TRACKS, json!({"layer":layer,"width_nm":500_000,"points":[{"x_nm":0,"y_nm":0},{"x_nm":8_000_000,"y_nm":0}]}));
    edit(&mut session, track::ADD_VIA, json!({"at":{"x_nm":2_000_000,"y_nm":4_000_000},"via_diameter_nm":1_000_000,"via_drill_nm":500_000}));
    let old_bytes = save(&session, &before);
    let project = session.project().unwrap();
    let target = project.resolve_board(None).unwrap();
    let view = project.board_view(target).unwrap();
    let (track, via) = (view.tracks()[0].id, view.vias()[0].id);
    edit(&mut session, track::MOVE_TRACKS, json!({"board":target.board,"vias":[via],"dx_nm":4_000_000,"dy_nm":0}));
    edit(&mut session, track::DELETE_TRACKS, json!({"board":target.board,"tracks":[track]}));
    let new_bytes = save(&session, &after);
    Pair { _temp: dir, before, after, bytes: [old_bytes, new_bytes] }
}

/// Paint the expected poses directly in screen pixels. The reference does not use report rows,
/// projection, or the production overlay/board painters.
fn reference(painter: &Painter, rect: Rect) {
    let s = 148.0 / 4.75;
    let center = rect.center();
    painter.rect_filled(rect, 0.0, Color32::from_rgb(23, 28, 36));
    let ends = [center + vec2(-4.0 * s, -2.125 * s), center + vec2(4.0 * s, -2.125 * s)];
    let removed = Color32::from_rgb(255, 118, 150);
    painter.line_segment(ends, Stroke::new(0.5 * s, removed));
    for end in ends {
        painter.circle_filled(end, 0.25 * s, removed);
    }
    painter.circle_stroke(center + vec2(-2.0 * s, 1.875 * s), 0.375 * s, Stroke::new(0.25 * s, Color32::from_rgb(175, 126, 52)));
    painter.circle_stroke(center + vec2(2.0 * s, 1.875 * s), 0.375 * s, Stroke::new(0.25 * s, Color32::from_rgb(255, 208, 94)));
}

/// Rasterize egui's own tessellation on the CPU, one sample at each pixel center, so the
/// screenshot comparison needs no graphics adapter. The overlay draws untextured shapes only.
fn screenshot(size: Vec2, paint: impl Fn(&Painter, Rect)) -> Vec<[u8; 4]> {
    let ctx = egui::Context::default();
    let rect = Rect::from_min_size(Pos2::ZERO, size);
    let input = egui::RawInput { screen_rect: Some(rect), ..Default::default() };
    let mut output = ctx.run_ui(input, |ui| paint(&ui.painter().with_clip_rect(rect), rect));
    output.textures_delta.clear();
    let (width, height) = (size.x as usize, size.y as usize);
    let mut pixels = vec![[0, 0, 0, 255]; width * height];
    for clipped in ctx.tessellate(output.shapes, output.pixels_per_point) {
        let egui::epaint::Primitive::Mesh(mesh) = clipped.primitive else { continue };
        for triangle in mesh.indices.as_chunks::<3>().0 {
            let corners = triangle.map(|index| mesh.vertices[index as usize]);
            fill_triangle(&mut pixels, width, height, clipped.clip_rect, corners);
        }
    }
    pixels
}

/// Twice the signed area of `a b p`; its sign says which side of `a b` the point lies on.
fn edge(a: Pos2, b: Pos2, p: Pos2) -> f32 {
    (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x)
}

/// Blend one premultiplied, vertex-colored triangle over the pixels whose centers it covers.
fn fill_triangle(pixels: &mut [[u8; 4]], width: usize, height: usize, clip: Rect, [a, b, c]: [egui::epaint::Vertex; 3]) {
    let area = edge(a.pos, b.pos, c.pos);
    if area.abs() < f32::EPSILON {
        return;
    }
    let colors = [a.color.to_array(), b.color.to_array(), c.color.to_array()];
    let min = a.pos.min(b.pos).min(c.pos).max(clip.min);
    let max = a.pos.max(b.pos).max(c.pos).min(clip.max);
    let rows = (min.y.floor().max(0.0) as usize)..(max.y.ceil().clamp(0.0, height as f32) as usize);
    let columns = (min.x.floor().max(0.0) as usize)..(max.x.ceil().clamp(0.0, width as f32) as usize);
    for y in rows {
        for x in columns.clone() {
            let p = Pos2::new(x as f32 + 0.5, y as f32 + 0.5);
            let weights = [edge(b.pos, c.pos, p) / area, edge(c.pos, a.pos, p) / area, edge(a.pos, b.pos, p) / area];
            if !clip.contains(p) || weights.iter().any(|weight| *weight < 0.0) {
                continue;
            }
            let source: [f32; 4] =
                std::array::from_fn(|channel| weights.iter().zip(&colors).map(|(weight, color)| weight * f32::from(color[channel])).sum());
            let pixel = &mut pixels[y * width + x];
            let old = *pixel;
            let keep = 1.0 - source[3] / 255.0;
            *pixel = std::array::from_fn(|channel| (source[channel] + f32::from(old[channel]) * keep).round().clamp(0.0, 255.0) as u8);
        }
    }
}

/// Render the saved revision pair's actual overlay and an independently authored reference at
/// the same scale with the same rasterizer. The separate color checks rule out a blank oracle.
#[test]
fn two_changes_match_the_overlay_screenshot_reference() {
    let pair = pair();
    let preview = Preview::read(&pair.before, &pair.after).unwrap();
    assert_eq!(preview.diff.counts, diff::ChangeCounts { added: 0, removed: 1, changed: 1 });
    assert_eq!(preview.marks.len(), 3);
    let size = vec2(320.0, 180.0);
    let expected = screenshot(size, reference);
    let actual = screenshot(size, |painter, rect| preview.paint(painter, rect, &View::default()));
    assert_eq!(expected.len(), 320 * 180);
    assert_eq!(actual.len(), expected.len());
    for color in [REMOVED, PREVIOUS, CHANGED] {
        assert!(actual.contains(&color.to_array()), "missing highlight {color:?}");
    }
    let changed = actual.iter().zip(&expected).filter(|(left, right)| left != right).count();
    assert!(changed * 1000 <= 320 * 180, "{changed} pixels differ (limit 0.1%)");
}

/// Focus each input before typing; neither comparison may start with an empty or swapped path.
fn enter_paths(harness: &mut Harness<'_, PcbApp>, before: &Path, after: &Path) {
    for (label, path) in [("Before revision path", before), ("After revision path", after)] {
        harness.get_by_role_and_label(egui::Role::TextInput, label).click();
        harness.run();
        harness.get_by_role_and_label(egui::Role::TextInput, label).type_text(path.to_str().unwrap());
        harness.run();
    }
    assert_eq!(harness.state().board_compare.before, before.to_str().unwrap());
    assert_eq!(harness.state().board_compare.after, after.to_str().unwrap());
}

/// Exercise the File menu, both fields, background read, short dialog layout and keyboard close
/// while the editor has a distinct dirty project with a redo step.
#[test]
fn file_menu_comparison_keeps_open_project_history_and_saved_bytes() {
    let pair = pair();
    let (mut session, _) = session();
    session.apply("project.rename", &json!({"name":"Unsaved board"})).unwrap();
    session.apply("project.rename", &json!({"name":"Redo name"})).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    let app = PcbApp { session, ..PcbApp::default() };
    let original = app.session.snapshot().unwrap();
    let rev = app.session.revision();
    let dirty = app.files.dirty(&app.session);
    let mut harness = Harness::builder().with_size(vec2(620.0, 360.0)).with_max_steps(64).build_ui_state(|ui, app| app.frame(ui), app);
    harness.run();
    harness.get_by_label("File").click();
    harness.run();
    crate::tests::click(&mut harness, "Compare Boards…");
    enter_paths(&mut harness, &pair.before, &pair.after);
    crate::tests::click(&mut harness, "Compare saved boards");
    let deadline = Instant::now() + Duration::from_secs(5);
    while harness.state().board_compare.pending.is_some() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
        harness.run();
    }
    let app = harness.state();
    assert!(matches!(app.board_compare.result, Some(Ok(_))), "{:?}", app.board_compare.result);
    harness.get_by_label("Removed: 1");
    harness.get_by_label("Changed: 1");
    harness.get_by_role_and_label(egui::Role::Pane, "Board comparison overlay");
    harness.key_press(Key::Escape);
    harness.run();
    let app = harness.state();
    assert!(matches!(app.dialog, Dialog::None));
    assert!(Arc::ptr_eq(&app.session.snapshot().unwrap(), &original));
    assert_eq!(app.session.revision(), rev);
    assert_eq!(app.files.dirty(&app.session), dirty);
    assert!(app.session.available("edit.undo") && app.session.available("edit.redo"));
    assert_eq!(fs::read(&pair.before).unwrap(), pair.bytes[0]);
    assert_eq!(fs::read(&pair.after).unwrap(), pair.bytes[1]);
}

/// Reach design comparison from the real File menu in a short window and leave the open
/// editor and both inputs untouched. The bounded result presents the changed part directly.
#[test]
fn file_menu_design_comparison_shows_one_value_change_without_editing() {
    use pcbcraft_engine::{INITIALIZE_UPDATE_BASELINE, PLACE_FOOTPRINT, SET_SYMBOL_FIELDS};

    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.pc");
    let schematic = dir.path().join("schematic.pc");
    let (mut input, _) = session();
    edit(&mut input, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let inspected = input.project().unwrap().inspect_schematic();
    let symbol = inspected["symbols"][0]["id"].as_str().unwrap();
    edit(&mut input, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R1","value":"1k"}));
    edit(&mut input, PLACE_FOOTPRINT, json!({"symbol":symbol,"definition":"resistor-0402","pin_1_pad":1,"x_nm":0,"y_nm":0}));
    edit(&mut input, INITIALIZE_UPDATE_BASELINE, json!({}));
    let board_bytes = save(&input, &board);
    edit(&mut input, SET_SYMBOL_FIELDS, json!({"symbol":symbol,"reference":"R1","value":"22k"}));
    let schematic_bytes = save(&input, &schematic);
    let (mut editor, _) = session();
    editor.apply("project.rename", &json!({"name":"Keep this unsaved"})).unwrap();
    let original = editor.snapshot().unwrap();
    let revision = editor.revision();
    let app = PcbApp { session: editor, ..PcbApp::default() };
    let mut harness = Harness::builder().with_size(vec2(620.0, 360.0)).with_max_steps(64).build_ui_state(|ui, app| app.frame(ui), app);
    harness.run();
    harness.get_by_label("File").click();
    harness.run();
    crate::tests::click(&mut harness, "Compare Boards…");
    enter_paths(&mut harness, &board, &schematic);
    crate::tests::click(&mut harness, "Compare board with schematic and library");
    let deadline = Instant::now() + Duration::from_secs(5);
    while harness.state().board_compare.pending.is_some() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
        harness.run();
    }
    let result = &harness.state().board_compare.result;
    assert!(matches!(result, Some(Ok(Report::Design(_)))), "{result:?}");
    harness.get_by_label("Component differences: 1");
    harness.get_by_label("Changed: value");
    harness.get_by_label("Copy design comparison JSON");
    harness.key_press(Key::Escape);
    harness.run();
    let app = harness.state();
    assert!(matches!(app.dialog, Dialog::None));
    assert_eq!(app.session.revision(), revision);
    assert!(Arc::ptr_eq(&app.session.snapshot().unwrap(), &original));
    assert!(app.session.available("edit.undo"));
    assert_eq!(fs::read(board).unwrap(), board_bytes);
    assert_eq!(fs::read(schematic).unwrap(), schematic_bytes);
}

/// An identical pair is empty, reversing promotes the removed track to added, and bad paths or
/// separately created boards cannot produce a partial preview. Host-specific input checks
/// refuse linked files on Unix and special path namespaces on Windows.
#[test]
fn preview_rejects_invalid_or_unrelated_revisions_and_handles_empty_and_reverse_pairs() {
    let pair = pair();
    let identical = Preview::read(&pair.before, &pair.before).unwrap();
    assert!(identical.diff.changes.is_empty() && identical.marks.is_empty());
    let reversed = Preview::read(&pair.after, &pair.before).unwrap();
    assert_eq!(reversed.diff.counts, diff::ChangeCounts { added: 1, removed: 0, changed: 1 });
    assert!(reversed.marks.iter().any(|(color, geometry)| *color == ADDED && matches!(geometry, Geometry::Track { .. })));
    let missing = pair.before.with_file_name("missing.pc");
    assert!(Preview::read(&missing, &pair.after).unwrap_err().contains("before revision"));
    assert!(Preview::read(&pair.before, &missing).unwrap_err().contains("after revision"));
    save(&session().0, &missing);
    assert!(Preview::read(&pair.before, &missing).unwrap_err().contains("absent from the after revision"));
    let split = pair.before.parent().unwrap().join("split");
    fs::create_dir(&split).unwrap();
    for (name, bytes) in pcbcraft_engine::persistence::encode_documents(session().0.snapshot().unwrap()).unwrap() {
        let path = split.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    let err = Preview::read(&split, &pair.after).unwrap_err();
    assert!(err.contains("before revision") && err.contains("not a split project folder or entry point"));
    let err = Preview::read(&pair.before, &split.join("project.json")).unwrap_err();
    assert!(err.contains("after revision") && err.contains("not a split project folder or entry point"));
    #[cfg(unix)]
    {
        let link = pair.before.with_file_name("linked.pc");
        std::os::unix::fs::symlink(&pair.before, &link).unwrap();
        let error = open_archive(&link).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(rustix::io::Errno::LOOP.raw_os_error()));
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        for path in [r"\\.\NUL", r"\\?\GLOBALROOT", r"\\server\share\revision.pc"] {
            assert_eq!(windows_disk_path(Path::new(path)).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        }
        let path = windows_disk_path(Path::new(r"C:\boards\revision.pc")).unwrap();
        assert!(matches!(path.components().next(), Some(Component::Prefix(prefix)) if prefix.kind() == Prefix::VerbatimDisk(b'C')));
    }
}

/// Poll the real comparison worker for at most five seconds; never join a stalled worker.
#[cfg(unix)]
fn finish_comparison(state: &mut State, ctx: &egui::Context) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while state.pending.is_some() && Instant::now() < deadline {
        state.poll(ctx);
        if state.pending.is_some() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert!(state.pending.is_none(), "comparison worker did not return before the test deadline");
}

/// A directory is an openable but non-regular Unix handle. The comparison worker must
/// reject it with the type diagnostic, release the slot and accept a valid pair next.
#[cfg(unix)]
#[test]
fn refused_non_regular_archive_releases_the_comparison_slot() {
    let pair = pair();
    let directory = pair.before.parent().unwrap();
    assert!(open_archive(directory).unwrap().metadata().unwrap().is_dir());
    let mut state = State { before: directory.to_str().unwrap().to_owned(), after: pair.after.to_str().unwrap().to_owned(), ..State::default() };
    let ctx = egui::Context::default();
    state.start(&ctx);
    finish_comparison(&mut state, &ctx);
    let error = state.result.take().unwrap().unwrap_err();
    assert!(error.contains("before revision") && error.contains("not a split project folder or entry point"));

    state.before = pair.before.to_str().unwrap().to_owned();
    state.start(&ctx);
    finish_comparison(&mut state, &ctx);
    let report = state.result.take().unwrap().unwrap();
    let Report::Board(preview) = report else { panic!("board comparison returned a design report") };
    assert_eq!(preview.diff.counts, diff::ChangeCounts { added: 0, removed: 1, changed: 1 });
}

/// The next comparison reads a complete replacement. On Unix the reader already holding
/// the old archive still sees its original bytes after publication.
#[test]
fn packed_replacement_is_read_as_a_complete_revision() {
    use std::io::Write;

    let pair = pair();
    #[cfg(unix)]
    let opened = open_archive(&pair.before).unwrap();
    let mut replacement = tempfile::NamedTempFile::new_in(pair.before.parent().unwrap()).unwrap();
    replacement.write_all(&pair.bytes[1]).unwrap();
    replacement.persist(&pair.before).unwrap();
    #[cfg(unix)]
    assert_eq!(read_bytes(opened).unwrap(), pair.bytes[0]);
    assert!(Preview::read(&pair.before, &pair.after).unwrap().diff.changes.is_empty());
}

/// Check the last complete report and first truncated report. Many changes do not cause the
/// canvas to keep or traverse omitted track geometry.
#[test]
fn projection_geometry_is_capped_without_losing_total_counts() {
    let (mut session, layer) = session();
    let before = session.snapshot().unwrap();
    let target = before.resolve_board(None).unwrap();
    let old = before.board_view(target).unwrap();
    let cap = diff::MAX_REPORTED_CHANGES;
    for (start, count) in [(0, 255), (255, 1), (256, 1)] {
        let points: Vec<_> = (start..=start + count).map(|x| Point { x_nm: x * 200_000, y_nm: 0 }).collect();
        edit(&mut session, track::ADD_TRACKS, json!({"layer":layer,"width_nm":track::DEFAULT_WIDTH_NM,"points":points}));
        if start != 0 {
            let after = session.project().unwrap();
            let report = diff::compare(&before, after, target, cap).unwrap();
            let preview = Preview::project(old, after.board_view(target).unwrap(), report).unwrap();
            assert_eq!(preview.diff.counts.added, (start + count) as usize);
            assert_eq!(preview.marks.len(), cap);
            assert_eq!(preview.diff.truncated, start == 256);
        }
    }
}

/// Adding an enclosed hole to a zone changes its projected geometry so the overlay retains
/// both the previous contour and the updated hole ring.
#[test]
fn zone_hole_change_projects_previous_and_current_contours() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    for x in [0, 25_400_000] {
        edit(&mut session, PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0}));
    }
    edit(&mut session, CONNECT_PINS, json!({"from":{"symbol":"symbol-2","terminal":"1"},"to":{"symbol":"symbol-3","terminal":"1"}}));
    edit(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let project = session.project().unwrap();
    let target = project.resolve_board(None).unwrap();
    let layer = project.board_view(target).unwrap().layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Copper).unwrap().id;
    let nets = project.inspect_net_registry().unwrap();
    let outer = vec![
        Point { x_nm: 0, y_nm: 0 },
        Point { x_nm: 10_000_000, y_nm: 0 },
        Point { x_nm: 10_000_000, y_nm: 10_000_000 },
        Point { x_nm: 0, y_nm: 10_000_000 },
    ];
    edit(&mut session, zones::ADD_ZONE, json!({"layer":layer,"points":outer,"target":{"kind":"derived","anchor":nets["nets"][0]["anchor"]}}));
    let before = session.snapshot().unwrap();
    let zone = before.board_view(target).unwrap().zones()[0].id;
    let hole = vec![
        Point { x_nm: 3_000_000, y_nm: 3_000_000 },
        Point { x_nm: 6_000_000, y_nm: 3_000_000 },
        Point { x_nm: 6_000_000, y_nm: 6_000_000 },
        Point { x_nm: 3_000_000, y_nm: 6_000_000 },
    ];
    edit(&mut session, zones::SET_ZONE, json!({"zone":zone,"holes":[hole]}));
    let after = session.project().unwrap();
    let report = diff::compare(&before, after, target, diff::MAX_REPORTED_CHANGES).unwrap();
    let preview = Preview::project(before.board_view(target).unwrap(), after.board_view(target).unwrap(), report).unwrap();
    assert_eq!(preview.diff.counts, diff::ChangeCounts { added: 0, removed: 0, changed: 1 });
    assert!(preview.marks.contains(&(PREVIOUS, Geometry::Zone { points: outer.clone(), holes: Vec::new() })));
    assert!(preview.marks.contains(&(CHANGED, Geometry::Zone { points: outer, holes: vec![hole] })));
}

/// Added, removed, and property-edited board silkscreen text drawings expand to visible glyph
/// strokes, contribute stroke extents to camera bounds, and keep prior geometry on in-place edits.
#[test]
fn board_text_changes_paint_glyph_strokes_and_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let before_path = dir.path().join("text-before.pc");
    let after_path = dir.path().join("text-after.pc");
    let (mut session, _) = session();
    let silk = {
        let project = session.project().unwrap();
        let view = project.board_view(project.resolve_board(None).unwrap()).unwrap();
        view.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Silkscreen).unwrap().id
    };
    let spec = |content: &str| {
        json!({
            "content": content,
            "height_nm": 2_000_000,
            "width_nm": 2_000_000,
            "rotation_mdeg": 0,
            "horizontal": "start",
            "vertical": "top",
            "mirrored": false,
        })
    };
    edit(
        &mut session,
        drawing::ADD_DRAWING,
        json!({"layer":silk,"points":[{"x_nm":0,"y_nm":0}],"closed":false,"stroke_nm":250_000,"text":spec("OLD")}),
    );
    edit(
        &mut session,
        drawing::ADD_DRAWING,
        json!({"layer":silk,"points":[{"x_nm":0,"y_nm":4_000_000}],"closed":false,"stroke_nm":250_000,"text":spec("REV 1")}),
    );
    save(&session, &before_path);
    let project = session.project().unwrap();
    let drawings = project.board_view(project.resolve_board(None).unwrap()).unwrap().drawings();
    let removed = drawings.iter().find(|item| item.text.as_ref().is_some_and(|t| t.content == "OLD")).unwrap().id;
    let changed = drawings.iter().find(|item| item.text.as_ref().is_some_and(|t| t.content == "REV 1")).unwrap().id;
    edit(&mut session, drawing::DELETE_DRAWING, json!({"drawing":removed}));
    edit(
        &mut session,
        drawing::SET_DRAWING,
        json!({"drawing":changed,"points":[{"x_nm":0,"y_nm":4_000_000}],"closed":false,"stroke_nm":250_000,"text":spec("W2")}),
    );
    edit(
        &mut session,
        drawing::ADD_DRAWING,
        json!({"layer":silk,"points":[{"x_nm":0,"y_nm":8_000_000}],"closed":false,"stroke_nm":250_000,"text":spec("NEW")}),
    );
    save(&session, &after_path);

    let preview = Preview::read(&before_path, &after_path).unwrap();
    assert_eq!(preview.diff.counts, diff::ChangeCounts { added: 1, removed: 1, changed: 1 });
    assert_eq!(preview.marks.len(), 4);
    assert!(preview.marks.iter().all(|(_, geometry)| matches!(geometry, Geometry::Text { paths, .. } if !paths.is_empty())));
    assert!(preview.bounds.max[0] > 2_000_000.0, "text bounds did not include glyph strokes: {:?}", preview.bounds);
    let pixels = screenshot(vec2(320.0, 180.0), |painter, rect| preview.paint(painter, rect, &View::default()));
    for color in [ADDED, REMOVED, PREVIOUS, CHANGED] {
        assert!(pixels.contains(&color.to_array()), "missing highlight {color:?}");
    }

    // A single-point glyph stroke (such as a period dot) still extends bounds and renders a visible mark.
    let dot = Geometry::Text { paths: vec![vec![Point { x_nm: 0, y_nm: 0 }]], width_nm: 500_000 };
    let mut dot_bounds = Bounds { min: [f64::INFINITY; 2], max: [f64::NEG_INFINITY; 2] };
    dot.extend_bounds(&mut dot_bounds);
    assert_eq!(dot_bounds.min, [-250_000.0, -250_000.0]);
    assert_eq!(dot_bounds.max, [250_000.0, 250_000.0]);
    let dot_pixels = screenshot(vec2(32.0, 32.0), |painter, rect| {
        painter.rect_filled(rect, 0.0, BACKGROUND);
        let projection = Projection { center: [0.0, 0.0], origin: rect.center(), scale: 16.0 / 1_000_000.0 };
        dot.paint(painter, projection, ADDED);
    });
    assert!(dot_pixels.contains(&ADDED.to_array()), "single-point text stroke painted no pixels");
}
