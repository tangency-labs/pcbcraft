//! #281 board Properties length fields: draft ownership across revisions, selections and views,
//! typed edits against the canonical `_nm` commands, and exact values through real files.
use super::board_tracks::{add_track, routable, tracks, vias};
use super::*;
use pcbcraft_chrome::units::Unit;
use pcbcraft_engine::{persistence::encode_documents, schematic::Point};

/// Click a labelled field and type into it, without confirming.
fn type_into(h: &mut Harness<'_, PcbApp>, label: &str, text: &str) {
    h.get_by_label(label).click();
    h.run();
    h.get_by_label(label).type_text(text);
    h.run();
}

/// Type into a labelled field and confirm with Enter.
fn enter(h: &mut Harness<'_, PcbApp>, label: &str, text: &str) {
    type_into(h, label, text);
    h.key_press(Key::Enter);
    h.run();
}

fn first_footprint(h: &Harness<'_, PcbApp>) -> String {
    h.state().session.project().unwrap().boards().next().unwrap().footprints().next().unwrap().id.clone()
}

fn position(h: &Harness<'_, PcbApp>, id: &str) -> Point {
    h.state().session.project().unwrap().boards().next().unwrap().footprints().find(|f| f.id == id).unwrap().position
}

/// The radius is an actual mixed-unit field. Drafts cannot submit after cancellation or a peer edit.
#[test]
fn polar_radius_in_mm_accepts_mils_and_discards_stale_input() {
    let mut h = routable();
    h.state_mut().preferences.units = Unit::Mm;
    let id = first_footprint(&h);
    h.state_mut().views.active.board.selection.insert(id.clone());
    h.run();
    let original = position(&h, &id);
    type_into(&mut h, "Polar radius", "-100mil");
    type_into(&mut h, "Polar angle (°)", "30");
    assert!(h.get_by_label("Apply polar").accesskit_node().is_disabled());
    click(&mut h, "Cancel polar");
    assert_eq!(position(&h, &id), original);
    assert_eq!(h.get_by_label("Polar radius").value().as_deref().unwrap_or_default(), "");
    type_into(&mut h, "Polar radius", "100mil");
    h.state_mut().session.apply("project.rename", &json!({"name":"Peer revision"})).unwrap();
    h.run();
    assert_eq!(h.get_by_label("Polar radius").value().as_deref().unwrap_or_default(), "");
    type_into(&mut h, "Polar radius", "100mil");
    type_into(&mut h, "Polar angle (°)", "0");
    click(&mut h, "Apply polar");
    assert_eq!(position(&h, &id), Point { x_nm: 2_540_000, y_nm: 0 });
}

/// A mixed selection never grants authority to move the unlocked subset or a single locked part.
#[test]
fn polar_move_refuses_mixed_selection_and_locked_part() {
    let mut h = routable();
    let id = first_footprint(&h);
    let track = add_track(&mut h, Point { x_nm: 2_540_000, y_nm: 2_540_000 }, Point { x_nm: 7_620_000, y_nm: 2_540_000 });
    h.state_mut().select_board_items(pcbcraft_engine::board::clipboard::BoardSelection {
        footprints: [id].into(),
        tracks: [track].into(),
        ..Default::default()
    });
    h.run();
    assert!(h.query_by_label("Polar radius").is_none());

    let mut h = routable();
    let path = h.state().session.project().unwrap().board_document_path().unwrap();
    let mut documents = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let mut board: Value = serde_json::from_slice(&documents[&path]).unwrap();
    board["format"] = json!("pcbcraft-board/34");
    board["footprints"][0]["locked"] = json!(true);
    documents.insert(path, serde_json::to_vec(&board).unwrap());
    h.state_mut().session.open_snapshot(pcbcraft_engine::persistence::decode_documents(&documents).unwrap());
    h.run();
    let ids = h.state().session.project().unwrap().boards().next().unwrap().footprint_ids().collect();
    h.state_mut().views.active.board.selection = ids;
    h.run();
    assert!(h.query_by_label("Polar radius").is_none());
    let id = first_footprint(&h);
    h.state_mut().views.active.board.selection = [id].into();
    h.run();
    type_into(&mut h, "Polar radius", "1 mm");
    type_into(&mut h, "Polar angle (°)", "45");
    assert!(h.get_by_label("Apply polar").accesskit_node().is_disabled());
}

/// A polar move translates a rotated back-side placement without changing its pose or other parts.
#[test]
fn polar_move_from_placement_origin_is_one_saved_edit() {
    let mut h = routable();
    let id = first_footprint(&h);
    let session = &mut h.state_mut().session;
    let board = session.project().unwrap().board_target().unwrap().board;
    session
        .apply(
            pcbcraft_engine::SET_FOOTPRINT_TRANSFORM,
            &json!({
                "board":board,"expected_revision":session.revision(),"footprint":id,"rotation":90,"side":"back","x_nm":0,"y_nm":0
            }),
        )
        .unwrap();
    session
        .apply(
            pcbcraft_engine::board::origin::SET_PLACEMENT_ORIGIN,
            &json!({
                "board":board,"expected_revision":session.revision(),"origin":{"kind":"point","x_nm":1_000_000,"y_nm":-2_000_000}
            }),
        )
        .unwrap();
    let before = encode_documents(session.snapshot().unwrap()).unwrap();
    let revision = session.revision();
    h.run();
    h.state_mut().views.active.board.selection.insert(id.clone());
    h.run();
    type_into(&mut h, "Polar radius", "10 mm");
    type_into(&mut h, "Polar angle (°)", "30");
    click(&mut h, "Apply polar");
    let session = &mut h.state_mut().session;
    assert_eq!(session.revision(), revision + 1);
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let reopened = pcbcraft_engine::persistence::decode_documents(&saved).unwrap();
    let part = reopened.boards().next().unwrap().footprint(&id).unwrap();
    assert_eq!(part.position, Point { x_nm: 9_660_254, y_nm: 3_000_000 });
    assert_eq!((part.rotation, part.bottom), (90, true));
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// Properties text entry and window commands share selection and framing, never document edits.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn go_to_part_or_pin_is_read_only() {
    use pcbcraft_engine::board::{
        Pad,
        correspondence::{PadTarget, Source},
    };
    let mut h = routable();
    let view = h.state().views.active.id();
    h.state_mut().browser.open = false;
    h.state_mut().set_selection_filters(view, &json!({"pads":true})).unwrap();
    h.run();
    let project = h.state().session.snapshot().unwrap();
    let before = encode_documents(project.clone()).unwrap();
    let revision = h.state().session.revision();
    let board = project.boards().next().unwrap();
    let part = board.footprints().find(|part| part.reference == "R2").unwrap();
    let pad = part.pads.iter().find(|pad| pad.number == "2").unwrap();
    enter(&mut h, "Go to part or pin", "R2-999");
    assert_eq!(h.state().message.as_deref(), Some("No matching part or pin on this board"));
    h.get_by_label("Go to part or pin").click();
    h.run();
    clear_name(&mut h);
    enter(&mut h, "Go to part or pin", "R2");
    assert!(h.state().message.is_none());
    assert_eq!(h.state().views.active.board.selection, [part.id.clone()].into());
    let centered = |center: Point, target: Point| {
        assert!(center.x_nm.abs_diff(target.x_nm) < 100 && center.y_nm.abs_diff(target.y_nm) < 100, "{center:?} vs {target:?}");
    };
    centered(h.state().views.active.camera.center(), part.position);
    let ctx = h.ctx.clone();
    for query in [String::new(), format!("{:>81}", "R2")] {
        let params = json!({"view":view.0,"query":query});
        let error = h.state_mut().run_window_command(&ctx, "view.go_to_part_or_pin", &params).unwrap_err();
        assert!(error.contains("must be 1 to 80 characters"), "{error}");
    }
    let params = json!({"view":view.0,"query":format!("{:>80}", "R2-2")});
    h.state_mut().run_window_command(&ctx, "view.go_to_part_or_pin", &params).unwrap();
    h.run();
    let address = Pad::parse(&part.id, "2").unwrap().on_board(board.target.board);
    assert_eq!(h.state().views.active.inspection, [Source::Pad(PadTarget { board: board.target, pad: address })]);
    assert!(h.state().views.active.board.selection.is_empty());
    centered(h.state().views.active.camera.center(), pad.center);
    assert!(h.state_mut().go_to_part_or_pin(view, "R2-999").is_err());
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Review probe: an unfinished draft typed before a peer's edit is dropped, so Enter cannot turn
/// it into a command against the new revision.
#[test]
fn a_peer_revision_discards_an_unfinished_length_draft() {
    let mut h = routable();
    h.state_mut().preferences.units = Unit::Mm;
    let id = first_footprint(&h);
    h.state_mut().views.active.board.selection.insert(id.clone());
    h.run();
    let original = position(&h, &id);
    type_into(&mut h, "Footprint X", "100 mil");
    h.state_mut().session.apply("project.rename", &json!({"name":"Peer revision"})).unwrap();
    h.run();
    let peer_revision = h.state().session.revision();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!((position(&h, &id), h.state().session.revision()), (original, peer_revision));
    assert_eq!(h.get_by_label("Footprint X").value().as_deref(), Some("0 mm"));
    // A fresh entry at the new revision applies once.
    enter(&mut h, "Footprint X", "100 mil");
    assert_eq!((position(&h, &id).x_nm, h.state().session.revision()), (2_540_000, peer_revision + 1));
}

/// A width typed for one track is not applied when the selection grows before confirmation,
/// even though the first selected track and its width are unchanged.
#[test]
fn a_changed_track_selection_discards_an_unfinished_width() {
    let mut h = routable();
    h.state_mut().preferences.units = Unit::Mm;
    let a = add_track(&mut h, Point { x_nm: 2_540_000, y_nm: 2_540_000 }, Point { x_nm: 7_620_000, y_nm: 2_540_000 });
    let b = add_track(&mut h, Point { x_nm: 2_540_000, y_nm: 5_080_000 }, Point { x_nm: 7_620_000, y_nm: 5_080_000 });
    let (first, second) = (a.min(b), a.max(b));
    h.state_mut().views.active.board.tracks.selected = std::collections::BTreeSet::from([first]);
    h.run();
    let revision = h.state().session.revision();
    type_into(&mut h, "Selected track width", "0.4");
    h.state_mut().views.active.board.tracks.selected.insert(second);
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(tracks(&h).iter().map(|t| t.width_nm).collect::<Vec<_>>(), [250_000, 250_000]);
    assert_eq!(h.state().session.revision(), revision);
}

/// Mixed track widths show the first width; entering that same value, in any spelling, still
/// sets every selected track, while focusing and confirming untouched text changes nothing.
#[test]
fn an_entered_width_normalizes_mixed_track_widths() {
    let mut h = routable();
    h.state_mut().preferences.units = Unit::Mm;
    let a = add_track(&mut h, Point { x_nm: 2_540_000, y_nm: 2_540_000 }, Point { x_nm: 7_620_000, y_nm: 2_540_000 });
    let b = add_track(&mut h, Point { x_nm: 2_540_000, y_nm: 5_080_000 }, Point { x_nm: 7_620_000, y_nm: 5_080_000 });
    // Selected widths in board order: the Properties field shows the first.
    let widths = |h: &Harness<'_, PcbApp>| tracks(h).iter().filter(|t| [a, b].contains(&t.id)).map(|t| t.width_nm).collect::<Vec<_>>();
    let second = tracks(&h).into_iter().filter(|t| [a, b].contains(&t.id)).nth(1).unwrap().id;
    let widen = |h: &mut Harness<'_, PcbApp>| {
        let revision = h.state().session.revision();
        h.state_mut().run(pcbcraft_engine::SET_TRACK_WIDTH, &json!({"tracks":[second],"width_nm":500_000,"expected_revision":revision}));
        h.run();
        assert_eq!(widths(h), [250_000, 500_000]);
    };
    widen(&mut h);
    h.state_mut().views.active.board.tracks.selected = std::collections::BTreeSet::from([a, b]);
    h.run();
    let shown = h.get_by_label("Selected track width").value().unwrap();
    let revision = h.state().session.revision();
    h.get_by_label("Selected track width").click();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!((widths(&h), h.state().session.revision()), (vec![250_000, 500_000], revision));
    enter(&mut h, "Selected track width", "0.250 mm");
    assert_eq!((widths(&h), h.state().session.revision()), (vec![250_000, 250_000], revision + 1));

    // Retyping exactly the shown text also counts as an entry while the widths differ.
    widen(&mut h);
    enter(&mut h, "Selected track width", &shown);
    assert_eq!(widths(&h), [250_000, 250_000]);
}

/// "Corner radius" rounds the corner between selected tracks in one undo step. It is there only
/// while the selection has a sharp corner, so it never reads 0 beside a rounded one.
#[test]
fn corner_radius_shows_only_while_a_selected_corner_is_sharp() {
    let mut h = routable();
    h.state_mut().preferences.units = Unit::Mm;
    let corner = Point { x_nm: 7_620_000, y_nm: 2_540_000 };
    let a = add_track(&mut h, Point { x_nm: 2_540_000, y_nm: 2_540_000 }, corner);
    let b = add_track(&mut h, corner, Point { x_nm: 7_620_000, y_nm: 7_620_000 });
    let arcs = |h: &Harness<'_, PcbApp>| h.state().session.project().unwrap().boards().next().unwrap().arc_tracks().len();
    h.state_mut().views.active.board.tracks.selected = std::collections::BTreeSet::from([a]);
    h.run();
    assert!(h.query_by_label("Round selected track corners").is_none());
    h.state_mut().views.active.board.tracks.selected.insert(b);
    h.run();
    assert_eq!(h.get_by_label("Round selected track corners").value().as_deref(), Some("0 mm"));
    let revision = h.state().session.revision();
    enter(&mut h, "Round selected track corners", "1 mm");
    assert_eq!((arcs(&h), h.state().session.revision()), (1, revision + 1));
    assert_eq!(h.state().views.active.board.tracks.selected, std::collections::BTreeSet::from([a, b]));
    assert!(h.query_by_label("Round selected track corners").is_none());
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert_eq!(arcs(&h), 0);
    assert_eq!(h.get_by_label("Round selected track corners").value().as_deref(), Some("0 mm"));
}

/// Split views of one board share a Properties panel host but not drafts: text typed while one
/// view is active is neither submitted from nor shown in the other, and is gone on return.
#[test]
fn split_views_keep_length_drafts_to_the_view_that_typed_them() {
    let mut h = routable();
    h.state_mut().preferences.units = Unit::Mm;
    let id = first_footprint(&h);
    click(&mut h, "Choose workspace");
    click(&mut h, "Open PCB Layout beside current view");
    let views = h.state().views.hosts[&h.state().views.main].layout.visible_views();
    assert_eq!(views.len(), 2);
    for view in &views {
        h.state_mut().views.view_mut(*view).unwrap().board.selection.insert(id.clone());
    }
    let ctx = h.ctx.clone();
    h.state_mut().activate_editor(&ctx, views[0]);
    h.run();
    let revision = h.state().session.revision();
    type_into(&mut h, "Footprint X", "100 mil");
    h.state_mut().activate_editor(&ctx, views[1]);
    h.run();
    assert_eq!(h.get_by_label("Footprint X").value().as_deref(), Some("0 mm"));
    h.key_press(Key::Enter);
    h.run();
    assert_eq!((position(&h, &id).x_nm, h.state().session.revision()), (0, revision));
    h.state_mut().activate_editor(&ctx, views[0]);
    h.run();
    assert_eq!(h.get_by_label("Footprint X").value().as_deref(), Some("0 mm"));
    enter(&mut h, "Footprint X", "100 mil");
    assert_eq!((position(&h, &id).x_nm, h.state().session.revision()), (2_540_000, revision + 1));
    h.state_mut().activate_editor(&ctx, views[1]);
    h.run();
    assert_eq!(h.get_by_label("Footprint X").value().as_deref(), Some("2.54 mm"));
}

/// In a compact Properties panel, typed track width and via pad/drill edits produce exactly the
/// documents of the equivalent canonical integer-nanometre commands.
#[test]
fn compact_copper_entry_matches_the_canonical_nanometre_commands() {
    let mut h = routable();
    h.state_mut().preferences.units = Unit::Mm;
    let track = add_track(&mut h, Point { x_nm: 2_540_000, y_nm: 2_540_000 }, Point { x_nm: 7_620_000, y_nm: 2_540_000 });
    let revision = h.state().session.revision();
    h.state_mut().run(
        pcbcraft_engine::ADD_VIA,
        &json!({"at":{"x_nm":0,"y_nm":-5_080_000},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":revision}),
    );
    let via = vias(&h)[0].id;
    let board = h.state().session.project().unwrap().boards().next().unwrap().target.board;
    h.set_size(egui::vec2(420., 900.));
    let encode = |h: &Harness<'_, PcbApp>| encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let cases = [
        (track, "Selected track width", "20 mil", pcbcraft_engine::SET_TRACK_WIDTH, json!({"tracks":[track],"width_nm":508_000})),
        (via, "Selected via pad", "32 mil", pcbcraft_engine::SET_VIA_SIZE, json!({"vias":[via],"via_diameter_nm":812_800,"via_drill_nm":300_000})),
        (via, "Selected via drill", "0.25 mm", pcbcraft_engine::SET_VIA_SIZE, json!({"vias":[via],"via_diameter_nm":600_000,"via_drill_nm":250_000})),
    ];
    for (item, label, text, command, mut params) in cases {
        h.state_mut().views.active.board.tracks.selected = std::collections::BTreeSet::from([item]);
        h.run();
        assert!(h.get_by_label(label).rect().max.x <= 420., "{label} fits the compact window");
        let revision = h.state().session.revision();
        enter(&mut h, label, text);
        assert_eq!((h.state().message.as_deref(), h.state().session.revision()), (None, revision + 1), "{label}");
        let typed = encode(&h);
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
        params["board"] = json!(board);
        params["expected_revision"] = json!(h.state().session.revision());
        h.state_mut().session.apply(command, &params).unwrap();
        h.run();
        assert_eq!(encode(&h), typed, "{label}");
        h.state_mut().run("edit.undo", &json!({}));
        h.run();
    }
}

/// Exact nanometre values typed in either unit survive display-unit switches and an actual
/// folder or archive save and reopen through the file path, without re-entering any value.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn exact_lengths_survive_unit_switches_and_a_file_save_and_reopen() {
    use crate::project_files::SaveFormat;
    for (format, name) in [(SaveFormat::Folder, "exact"), (SaveFormat::Archive, "exact.pc")] {
        let mut h = routable();
        h.state_mut().preferences.units = Unit::Mil;
        let id = first_footprint(&h);
        let track = add_track(&mut h, Point { x_nm: 2_540_000, y_nm: 2_540_000 }, Point { x_nm: 7_620_000, y_nm: 2_540_000 });
        h.state_mut().views.active.board.selection.insert(id.clone());
        h.run();
        enter(&mut h, "Footprint X", "1.234567 mm");
        enter(&mut h, "Footprint Y", "-0.000007 mm");
        h.state_mut().views.active.board.selection.clear();
        h.state_mut().views.active.board.tracks.selected = std::collections::BTreeSet::from([track]);
        h.run();
        enter(&mut h, "Selected track width", "0.123457 mm");
        let exact = (Point { x_nm: 1_234_567, y_nm: -7 }, 123_457);
        let read = |h: &Harness<'_, PcbApp>| (position(h, &id), tracks(h).into_iter().find(|t| t.id == track).unwrap().width_nm);
        assert_eq!(read(&h), exact);
        for unit in [Unit::Mm, Unit::Mil] {
            h.state_mut().preferences.units = unit;
            h.run();
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        h.state_mut().files.use_stand_in();
        let ctx = h.ctx.clone();
        h.state_mut().save_project_file(Some(format), &ctx);
        h.state_mut().files.finish_stand_in(path.clone());
        super::recent_projects::finish_file(&mut h);
        assert!(!h.state().files.dirty(&h.state().session), "{format:?}");
        // A first save names the project after its file; everything else is what was typed.
        let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        assert_eq!(read(&h), exact, "{format:?}");
        let revision = h.state().session.revision();
        h.state_mut().files.open_path_for_test(&path, revision);
        h.run();
        assert_eq!(h.state().message, None);
        assert_eq!(read(&h), exact, "{format:?}");
        assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "{format:?}");
    }
}

/// Backspace in a focused field edits its text and never deletes the selected footprint.
#[test]
fn backspace_in_a_focused_field_keeps_the_board_selection() {
    let mut h = routable();
    let id = first_footprint(&h);
    h.state_mut().views.active.board.selection.insert(id.clone());
    h.run();
    let revision = h.state().session.revision();
    type_into(&mut h, "Footprint X", "1");
    h.key_press(Key::Backspace);
    h.run();
    assert_eq!(h.state().session.revision(), revision);
    assert!(h.state().session.project().unwrap().boards().next().unwrap().footprints().any(|f| f.id == id));
    assert!(h.state().views.active.board.selection.contains(&id));
}
