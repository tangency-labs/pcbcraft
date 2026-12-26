//! Real app input and publication over command-built physical zone intent.
use super::*;
use pcbcraft_engine::{
    board::{
        setup::LayerPurpose,
        zones::{ADD_ZONE, Connection, Options},
    },
    persistence::encode_documents,
    schematic::Point,
};

/// Extend the accepted ratsnest fixture through shared setup/drawing/zone commands.
pub(crate) fn board() -> Harness<'static, PcbApp> {
    let mut h = super::board_ratsnest::board(true);
    let edit = |h: &mut Harness<'_, PcbApp>, id: &str, mut value: Value| {
        value["expected_revision"] = json!(h.state().session.revision());
        h.state_mut().run(id, &value);
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
    };
    edit(&mut h, pcbcraft_engine::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let (front, outline, target) = {
        let p = h.state().session.project().unwrap();
        let v = p.board_view(p.board_target().unwrap()).unwrap();
        let line = v.ratsnest().unwrap().lines[0].clone();
        (
            v.layers().iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(pcbcraft_engine::board::setup::Side::Front)).unwrap().id,
            v.layers().iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id,
            v.net_class_target_for_copper(&format!("{}:{}", line.from.footprint, line.from.pad.inspect()["pad"].as_str().unwrap())).unwrap().unwrap(),
        )
    };
    let points = [[-4_000_000, -4_000_000], [14_000_000, -4_000_000], [14_000_000, 6_000_000], [-4_000_000, 6_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    edit(&mut h, pcbcraft_engine::ADD_DRAWING, json!({"layer":outline,"points":points,"closed":true}));
    edit(
        &mut h,
        ADD_ZONE,
        json!({"target":target,"layer":front,"points":points,"options":Options{connection:Connection::Solid,..Options::default()}}),
    );
    h.run();
    h
}

#[test]
fn automatic_fill_updates_real_canvas_and_ratsnest_without_an_authored_edit() {
    let mut h = board();
    let revision = h.state().session.revision();
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    h.run();
    let p = h.state().session.project().unwrap();
    let v = p.board_view(p.board_target().unwrap()).unwrap();
    let fill = v.filled_zones().unwrap().unwrap();
    assert!(fill.zones.iter().any(|z| z.islands.iter().any(|i| !i.mesh.triangles.is_empty())));
    assert!(v.ratsnest().unwrap().lines.is_empty());
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
    let cached = h.state().views.active.board.ratsnest_cache.as_ref().unwrap();
    assert!(cached.2.is_some());
}

/// Refilling through Layout replaces the derived fill without changing the saved design.
#[test]
fn board_ribbon_refills_without_dirtying_or_adding_undo() {
    let mut h = board();
    h.set_size(egui::vec2(1400., 780.));
    h.run();
    let revision = h.state().session.revision();
    let dirty = h.state().files.dirty(&h.state().session);
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let p = h.state().session.project().unwrap();
    let target = p.board_target().unwrap();
    let before = p.board_view(target).unwrap().filled_zones().unwrap().unwrap();
    click(&mut h, "Layout");
    let pour = "Fill zone outlines with copper";
    assert!(!h.get_by_label(pour).accesskit_node().is_disabled());
    // The click helper scrolls the Layout commands into view if they exceed the ribbon viewport.
    click(&mut h, pour);
    h.run();
    let after = h.state().session.project().unwrap().board_view(target).unwrap().filled_zones().unwrap().unwrap();
    assert!(!std::sync::Arc::ptr_eq(&before, &after));
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(h.state().files.dirty(&h.state().session), dirty);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
}

#[test]
fn cancel_pour_dialog_retires_pending_material_and_allows_retry() {
    let mut h = board();
    h.run();
    let revision = h.state().session.revision();
    let bytes = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let target = h.state().session.project().unwrap().board_target().unwrap();
    for escape in [false, true] {
        h.state_mut().views.active.board.fills.pause_queue = true;
        h.key_press(Key::B);
        h.run_steps(2);
        assert!(matches!(h.state().dialog, crate::Dialog::CopperPour(_)));
        let _ = h.get_by_label("0 of 1 zones · 0:00 elapsed");
        h.input_mut().time = Some(h.ctx.input(|input| input.time) + 3.1);
        h.run();
        let _ = h.get_by_label("0 of 1 zones · 0:03 elapsed");
        if escape {
            h.key_press(Key::Escape);
            h.run();
        } else {
            click(&mut h, "Cancel");
        }
        assert!(matches!(h.state().dialog, crate::Dialog::None));
        h.state_mut().views.active.board.fills.pause_queue = false;
        h.run();
        let status = h.state().session.zone_fill_status(target).unwrap();
        assert_eq!(status["zone_fill"]["result"]["state"], "unfilled");
        assert_eq!(poured_triangles(&h), 0);
        assert_eq!(h.state().session.revision(), revision);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes);
        h.key_press(Key::B);
        h.run();
        assert!(poured_triangles(&h) > 0);
    }
}

/// The canvas is shared: drive it first from a native fill and then from the isolated worker's
/// actual encoded result, comparing its warning triangles, texture coordinates and legend.
#[test]
fn retained_connectivity_canvas_matches_on_native_and_worker_refill() {
    use pcbcraft_engine::board::fill::{IslandStatus, worker};
    let mut h = board();
    let project = h.state().session.project().unwrap();
    let target = project.board_target().unwrap();
    let zone = project.board_view(target).unwrap().zones()[0].clone();
    let front = zone.layers[0].to_string();
    let rect = |left, right, top, bottom| {
        [[left, top], [right, top], [right, bottom], [left, bottom]].map(|[x, y]: [i64; 2]| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 })
    };
    let revision = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            pcbcraft_engine::board::zones::SET_ZONE,
            &json!({"zone":zone.id,"points":rect(-6,16,-7,9),"holes":[rect(2,3,-6,8),rect(6,7,-6,8)],"expected_revision":revision}),
        )
        .unwrap();
    let session = &h.state().session;
    let v = session.project().unwrap().board_view(target).unwrap();
    let native = v.fill_for_check().unwrap();
    let statuses = (0..3).map(|i| native.island_connectivity(0, i).unwrap()).collect::<Vec<_>>();
    for status in [IslandStatus::Connected, IslandStatus::Floating, IslandStatus::Split] {
        assert!(statuses.iter().any(|info| info.status == status && info.direct_pad == (status != IslandStatus::Floating)), "{statuses:?}");
    }
    let shown = |h: &Harness<'_, PcbApp>| {
        let canvas = h.get_by_label("PCB canvas").rect();
        let mut labels = Vec::new();
        let mut meshes = Vec::new();
        for shape in h.output().shapes.iter().filter(|shape| shape.clip_rect == canvas) {
            match &shape.shape {
                egui::Shape::Text(text) if matches!(text.galley.text(), "Floating copper" | "Split / unanchored") => {
                    labels.push(text.galley.text().to_owned())
                }
                egui::Shape::Mesh(mesh)
                    if mesh.texture_id != egui::TextureId::default() && mesh.vertices.iter().any(|v| v.uv.x.abs() > 2. || v.uv.y.abs() > 2.) =>
                {
                    meshes.push(mesh.clone())
                }
                _ => {}
            }
        }
        (labels, meshes)
    };
    h.run();
    let native_canvas = shown(&h);
    assert_eq!(native_canvas.0, ["Floating copper", "Split / unanchored"]);
    assert_eq!(native_canvas.1.len(), 2);
    assert_ne!(native_canvas.1[0].texture_id, native_canvas.1[1].texture_id);
    // No rectangular warning masks: the warning mesh must use exactly the original
    // retained triangles, including the holes around foreign pads.
    let warned = native.zones[0].islands.iter().zip(&statuses).filter(|(_, info)| info.status != IslandStatus::Connected);
    for ((island, _), painted) in warned.zip(&native_canvas.1) {
        assert_eq!(painted.vertices.len(), island.mesh.vertices_nm.len());
        assert!(painted.indices.iter().eq(island.mesh.triangles.iter().flatten()));
    }
    h.run();
    assert_eq!(shown(&h), native_canvas);
    let mut job = h.state().session.prepare_zone_fill(target, true).unwrap();
    let response = worker::execute(&job.worker_request().unwrap());
    job.accept_worker_response(&response).unwrap().unwrap();
    h.run();
    assert_eq!(shown(&h), native_canvas);
    h.state_mut().views.active.camera.set_mirrored(true);
    h.run();
    let mirrored = shown(&h);
    assert_eq!(mirrored.0, native_canvas.0);
    assert_ne!(mirrored.1, native_canvas.1);
    h.state_mut().views.active.board.hidden_layers.insert(front.clone());
    h.run();
    assert_eq!(shown(&h), (vec![], vec![]));
    h.state_mut().views.active.board.hidden_layers.remove(&front);
    h.state_mut().session.execute(pcbcraft_engine::UNFILL_ZONES, &json!({})).unwrap();
    h.run();
    assert_eq!(shown(&h), (vec![], vec![]));
}

/// Count the actual canvas fill triangles, independently from pads, traces and chrome.
fn poured_triangles(h: &Harness<'_, PcbApp>) -> usize {
    let canvas = h.get_by_label("PCB canvas").rect();
    let project = h.state().session.project().unwrap();
    let view = project.board_view(project.board_target().unwrap()).unwrap();
    let layer = view.layers().into_iter().find(|layer| layer.id == view.zones()[0].layers[0]).unwrap();
    let ink = h.state().board_appearance.color(view, &layer).gamma_multiply(0.32);
    h.output()
        .shapes
        .iter()
        .filter(|shape| shape.clip_rect == canvas)
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Mesh(mesh) if mesh.vertices.iter().all(|vertex| vertex.color == ink) => Some(mesh.indices.len() / 3),
            _ => None,
        })
        .sum()
}

/// Real menu actions remove physical copper/airwire proofs and restore it, keeping outlines,
/// layer visibility, native bytes and authored history. Pending automatic work cannot repour.
#[test]
fn ribbon_pour_and_remove_change_physical_copper_without_deleting_zones() {
    for (width, theme) in [(1400., crate::preferences::ThemeChoice::Dark), (760., crate::preferences::ThemeChoice::Light)] {
        let mut h = board();
        h.set_size(egui::vec2(width, 750.));
        h.state_mut().preferences.theme = theme;
        h.run();
        let revision = h.state().session.revision();
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let hidden = h.state().views.active.board.hidden_layers.clone();
        assert!(poured_triangles(&h) > 0);
        click(&mut h, "Layout");
        click_ribbon(&mut h, "Remove poured copper and keep zone outlines", "Board", "Remove pours");
        assert_eq!(poured_triangles(&h), 0);
        let project = h.state().session.project().unwrap();
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        assert_eq!(view.zones().len(), 1);
        assert!(!view.ratsnest().unwrap().lines.is_empty());
        assert!(!view.zone_fill_enabled());
        assert_eq!(h.state().views.active.board.hidden_layers, hidden);
        assert!(!ribbon_enabled(&mut h, "Remove poured copper and keep zone outlines", "Board", "Remove pours"));
        assert!(ribbon_enabled(&mut h, "Fill zone outlines with copper", "Board", "Pour copper"));
        click_ribbon(&mut h, "Fill zone outlines with copper", "Board", "Pour copper");
        assert!(poured_triangles(&h) > 0);
        let project = h.state().session.project().unwrap();
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        assert!(view.ratsnest().unwrap().lines.is_empty());
        assert_eq!(h.state().session.revision(), revision);
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
    }
}

/// Keyboard and live MCP take the same board-wide derived command path as the ribbon.
#[test]
fn pour_shortcuts_and_live_commands_share_removal_and_resume() {
    let mut h = board();
    h.run();
    let revision = h.state().session.revision();
    h.key_press_modifiers(Modifiers::COMMAND, Key::B);
    h.run();
    assert_eq!(poured_triangles(&h), 0);
    h.key_press(Key::B);
    h.run();
    assert!(poured_triangles(&h) > 0);
    let ctx = h.ctx.clone();
    let remove = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::UNFILL_ZONES,"params":{},"inspect":false}});
    let answer = pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx }, &remove).unwrap();
    assert_eq!(answer["zone_fill"]["result"]["state"], "unfilled");
    h.run();
    assert_eq!(poured_triangles(&h), 0);
    let pour = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::REFILL_ZONES,"params":{},"inspect":false}});
    let answer = pcbcraft_mcp::live::call_editor(&mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx }, &pour).unwrap();
    assert_eq!(answer["zone_fill"]["result"]["state"], "pending");
    h.run();
    assert!(poured_triangles(&h) > 0);
    assert_eq!(h.state().session.revision(), revision);
}
