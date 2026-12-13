use super::*;
use crate::board::{
    clipboard::{BoardFragment, BoardSelection, COPY, CUT, DELETE, PASTE},
    movement::{MOVE_ITEMS, MovePlan},
    teardrop::{EDIT_TEARDROPS, Length, Parameters, Record, UNSUPPORTED as TEARDROP_UNSUPPORTED},
};

/// Squared integer distance in nm² for exact 0 nm circle verification.
fn dist2(a: Point, b: Point) -> i128 {
    let (dx, dy) = (i128::from(a.x_nm) - i128::from(b.x_nm), i128::from(a.y_nm) - i128::from(b.y_nm));
    dx * dx + dy * dy
}

/// Anchor validity is independent of whether the transformed geometry would fit on the board.
#[test]
fn direct_transform_rejects_an_out_of_bounds_anchor() {
    let (_, arc) = fixture();
    let edge = Point { x_nm: crate::schematic::MAX_CENTER_NM, y_nm: 0 };
    assert_eq!(arc.transformed(edge, edge, 0).unwrap(), arc);
    let outside = Point { x_nm: edge.x_nm + 1, ..edge };
    assert_invalid_params(arc.transformed(outside, edge, 0).unwrap_err(), "paste exceeds coordinate bounds");
}

/// Done test: rotate 90° four times returns the exact original; mirror twice returns the exact
/// original; single mirror flips sweep direction; every intermediate step keeps endpoints on the
/// exact integer circle (0 nm error), supports dry_run, undo/redo, and exact save/reopen.
#[test]
fn done_test_rotate_90_four_times_and_mirror_twice_exact_integers() {
    for direction in [Direction::Clockwise, Direction::Counterclockwise] {
        let (mut s, mut arc) = fixture();
        // Asymmetric 3-4-5 Pythagorean radius (5_000_000 nm) off-origin so every transform moves
        // center, start and end nontrivially while keeping exact integer coordinates.
        arc.center = Point { x_nm: 2_000_000, y_nm: -1_000_000 };
        arc.start = Point { x_nm: 5_000_000, y_nm: 3_000_000 }; // (+3, +4) -> r² = 25e12
        arc.end = Point { x_nm: -2_000_000, y_nm: 2_000_000 }; // (-4, +3) -> r² = 25e12
        arc.direction = direction;
        let expected_r2 = dist2(arc.center, arc.start);
        assert_eq!(expected_r2, dist2(arc.center, arc.end));

        s.apply(SET_ARCS, &params(&s, std::slice::from_ref(&arc))).unwrap();
        let board = view(&s).target.board;
        let original = view(&s).arc_tracks()[0].clone();
        let original_bytes = encode_documents(s.snapshot().unwrap()).unwrap();
        let anchor = Point { x_nm: 1_234_567, y_nm: -987_654 };

        // Dry run returns exact before/after diff without changing revision, undo, or bytes.
        let rev_before_dry = s.revision();
        let dry = s
            .execute(
                TRANSFORM_ARCS,
                &json!({
                    "board": board,
                    "expected_revision": rev_before_dry,
                    "arcs": [arc.id],
                    "anchor": anchor,
                    "rotation": 90,
                    "dry_run": true
                }),
            )
            .unwrap();
        assert_eq!(dry["arc_tracks"]["changed"], true);
        assert_eq!(dry["arc_tracks"]["dry_run"], true);
        assert_eq!(dry["arc_tracks"]["before"], json!([original]));
        assert_eq!(s.revision(), rev_before_dry);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), original_bytes);

        // Rotate 90° four times: 0 nm error and unchanged direction at every step; equal after 4.
        for step in 1..=4 {
            let applied = s
                .execute(
                    TRANSFORM_ARCS,
                    &json!({
                        "board": board,
                        "expected_revision": s.revision(),
                        "arcs": [arc.id],
                        "anchor": anchor,
                        "rotation": 90
                    }),
                )
                .unwrap();
            if step == 1 {
                assert_eq!(applied["arc_tracks"]["after"], dry["arc_tracks"]["after"]);
            }
            let current = &view(&s).arc_tracks()[0];
            if step == 1 {
                assert_eq!(current.start, Point { x_nm: 5_222_221, y_nm: -4_753_087 });
            }
            assert_eq!(dist2(current.center, current.start), expected_r2, "step {step} start radius");
            assert_eq!(dist2(current.center, current.end), expected_r2, "step {step} end radius");
            assert_eq!(current.direction, original.direction, "step {step} rotation keeps direction");
            if step < 4 {
                assert_ne!(current, &original);
            }
        }
        assert_eq!(view(&s).arc_tracks()[0], original);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), original_bytes);

        // Mirror twice across each axis: single mirror flips direction and keeps 0 nm exactness;
        // second mirror restores exact original arc and bytes.
        for axis in ["horizontal", "vertical"] {
            let rev = s.revision();
            s.execute(
                TRANSFORM_ARCS,
                &json!({
                    "board": board,
                    "expected_revision": rev,
                    "arcs": [arc.id],
                    "anchor": anchor,
                    "mirror": axis
                }),
            )
            .unwrap();
            let once = view(&s).arc_tracks()[0].clone();
            let expected_start =
                if axis == "horizontal" { Point { x_nm: -2_530_866, y_nm: 3_000_000 } } else { Point { x_nm: 5_000_000, y_nm: -4_975_308 } };
            assert_eq!(once.start, expected_start);
            assert_eq!(dist2(once.center, once.start), expected_r2, "{axis} mirror 1 start radius");
            assert_eq!(dist2(once.center, once.end), expected_r2, "{axis} mirror 1 end radius");
            assert_eq!(once.direction, original.direction.flipped(), "{axis} mirror 1 flips direction");
            assert_ne!(once, original);

            // Undo & redo one mirror step, plus document & archive reopen round-trip.
            let mirrored_bytes = encode_documents(s.snapshot().unwrap()).unwrap();
            let reopened = decode_documents(&mirrored_bytes).unwrap();
            assert_eq!(reopened.boards().next().unwrap().arc_tracks(), std::slice::from_ref(&once));
            let packed = encode_packed(reopened).unwrap();
            assert_eq!(decode_packed(&packed).unwrap().project.boards().next().unwrap().arc_tracks(), std::slice::from_ref(&once));
            s.apply("edit.undo", &json!({})).unwrap();
            assert_eq!(view(&s).arc_tracks()[0], original);
            s.apply("edit.redo", &json!({})).unwrap();
            assert_eq!(view(&s).arc_tracks()[0], once);

            // Second mirror returns exact original.
            s.execute(
                TRANSFORM_ARCS,
                &json!({
                    "board": board,
                    "expected_revision": s.revision(),
                    "arcs": [arc.id],
                    "anchor": anchor,
                    "mirror": axis
                }),
            )
            .unwrap();
            assert_eq!(view(&s).arc_tracks()[0], original, "{axis} double mirror restores original");
            assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), original_bytes);
        }
    }
}

/// An asymmetric command pins mirror → rotate → translate, not just the round-trip identity.
#[test]
fn combined_transform_applies_mirror_then_rotation_then_translation() {
    let (mut s, mut arc) = fixture();
    arc.center = Point { x_nm: 2_000_000, y_nm: -1_000_000 };
    arc.start = Point { x_nm: 5_000_000, y_nm: 3_000_000 };
    arc.end = Point { x_nm: -2_000_000, y_nm: 2_000_000 };
    s.apply(SET_ARCS, &params(&s, std::slice::from_ref(&arc))).unwrap();
    let board = view(&s).target.board;
    s.apply(
        TRANSFORM_ARCS,
        &json!({"board": board, "expected_revision": s.revision(), "arcs": [arc.id],
            "anchor": {"x_nm": 1_000_000, "y_nm": 2_000_000}, "mirror": "horizontal", "rotation": 90,
            "dx_nm": 300_000, "dy_nm": -200_000}),
    )
    .unwrap();
    let transformed = &view(&s).arc_tracks()[0];
    assert_eq!(transformed.center, Point { x_nm: -1_700_000, y_nm: 2_800_000 });
    assert_eq!(transformed.start, Point { x_nm: 2_300_000, y_nm: 5_800_000 });
    assert_eq!(transformed.end, Point { x_nm: 1_300_000, y_nm: -1_200_000 });
    assert_eq!(transformed.direction, arc.direction.flipped());
}

/// Different spellings of one arc UUID are not distinct selections, even in dry runs.
#[test]
fn transform_rejects_duplicate_parsed_uuid_without_editing() {
    let (mut s, arc) = fixture();
    let mut second = arc.clone();
    second.id = Uuid::from_u128(0xa11d);
    second.center = Point { x_nm: 30_000_000, y_nm: 30_000_000 };
    second.start = Point { x_nm: 31_000_000, y_nm: 30_000_000 };
    second.end = Point { x_nm: 30_000_000, y_nm: 31_000_000 };
    s.apply(SET_ARCS, &params(&s, &[arc.clone(), second.clone()])).unwrap();
    let board = view(&s).target.board;
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let lower = arc.id.to_string();
    let second_lower = second.id.to_string();
    let upper = lower.to_ascii_uppercase();
    assert_ne!(lower, upper);
    let snapshot = s.snapshot().unwrap();
    let history = (s.undo.len(), s.redo.len());
    let invalid_ids = [
        json!([lower, lower]),
        json!([lower, upper]),
        json!([upper]),
        json!([Uuid::nil()]),
        json!([lower.replace('-', "")]),
        json!([format!("{{{lower}}}")]),
        json!([format!("{lower}\n")]),
    ];
    for ids in invalid_ids.iter().chain(std::iter::once(&json!([]))) {
        for dry_run in [false, true] {
            let command = json!({"board": board, "expected_revision": revision, "arcs": ids,
                "dx_nm": 1_000_000, "dry_run": dry_run});
            assert_invalid_params(s.execute(TRANSFORM_ARCS, &command).unwrap_err(), "unique non-nil arc UUIDs");
            assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
            assert_eq!((s.undo.len(), s.redo.len()), history);
            assert_eq!(s.revision(), revision);
            assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
        }
    }
    for ids in &invalid_ids {
        for (command, body) in [
            (COPY, json!({"board": board, "expected_revision": revision, "items": {"arcs": ids}})),
            (CUT, json!({"board": board, "expected_revision": revision, "items": {"arcs": ids}})),
            (DELETE, json!({"board": board, "expected_revision": revision, "items": {"arcs": ids}})),
            (MOVE_ITEMS, json!({"board": board, "expected_revision": revision, "items": {"arcs": ids}, "dx_nm": 1_000_000, "dy_nm": 0})),
        ] {
            assert_invalid_params(s.execute(command, &body).unwrap_err(), "board object ID lists");
            assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
            assert_eq!((s.undo.len(), s.redo.len()), history);
            assert_eq!(s.revision(), revision);
            assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
        }
    }
    // Valid distinct canonical lowercase hyphenated UUIDs are accepted across both paths.
    let valid = json!([lower, second_lower]);
    let copied = s.execute(COPY, &json!({"board": board, "expected_revision": revision, "items": {"arcs": valid}})).unwrap();
    assert_eq!(BoardFragment::from_text(copied["clipboard"].as_str().unwrap()).unwrap().arc_count(), 2);
    let preview = s
        .execute(TRANSFORM_ARCS, &json!({"board": board, "expected_revision": revision, "arcs": valid, "dx_nm": 1_000_000, "dry_run": true}))
        .unwrap();
    assert_eq!(preview["arc_tracks"]["changed"], true);
    assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
    s.execute(MOVE_ITEMS, &json!({"board": board, "expected_revision": revision, "items": {"arcs": valid}, "dx_nm": 1_000_000, "dy_nm": 0})).unwrap();
    assert_eq!(s.revision(), revision + 1);
}

/// Board clipboard copy, cut, delete and rotated paste preserve exact arc geometry under
/// pcbcraft-clipboard/14 and reject mismatched clipboard format versions.
#[test]
fn clipboard_copy_cut_paste_rotate_arcs_exact_format_14() {
    let (mut s, mut arc) = fixture();
    arc.center = Point { x_nm: 2_000_000, y_nm: -1_000_000 };
    arc.start = Point { x_nm: 5_000_000, y_nm: 3_000_000 };
    arc.end = Point { x_nm: -2_000_000, y_nm: 2_000_000 };
    let expected_r2 = dist2(arc.center, arc.start);
    s.apply(SET_ARCS, &params(&s, std::slice::from_ref(&arc))).unwrap();
    let board = view(&s).target.board;

    let selection = BoardSelection { arcs: [arc.id].into(), ..Default::default() };
    let copied = s.execute(COPY, &json!({"board": board, "items": selection, "expected_revision": s.revision()})).unwrap();
    let text = copied["clipboard"].as_str().unwrap();
    let envelope: Value = serde_json::from_str(text).unwrap();
    assert_eq!(envelope["format"], "pcbcraft-clipboard/14");
    let fragment = BoardFragment::from_text(text).unwrap();
    assert_eq!(fragment.arc_count(), 1);
    assert_eq!(fragment.arcs(), std::slice::from_ref(&arc));
    assert_eq!(fragment.to_text().unwrap(), text);

    // Format strictness: /14 requires arcs; no other board envelope may carry arcs.
    let mut empty_v14 = envelope.clone();
    empty_v14["arcs"] = json!([]);
    assert_invalid_params(BoardFragment::from_text(&empty_v14.to_string()).unwrap_err(), "circular copper arcs");
    for (wrong, expected_reason) in [
        ("pcbcraft-clipboard/1", "circular copper arcs"),
        ("pcbcraft-clipboard/2", "unsupported board clipboard format"),
        ("pcbcraft-clipboard/3", "unsupported board clipboard format"),
        ("pcbcraft-clipboard/4", "unsupported board clipboard format"),
        ("pcbcraft-clipboard/7", "pinned footprint holes or device supply ranges"),
        ("pcbcraft-clipboard/8", "pinned footprint holes or device supply ranges"),
        ("pcbcraft-clipboard/9", "pinned footprint holes or device supply ranges"),
        ("pcbcraft-clipboard/11", "pinned footprint holes or device supply ranges"),
        ("pcbcraft-clipboard/12", "unsupported board clipboard format"),
    ] {
        let mut bad = envelope.clone();
        bad["format"] = json!(wrong);
        assert_invalid_params(BoardFragment::from_text(&bad.to_string()).unwrap_err(), expected_reason);
    }

    // Preview and rotated paste across all four quarter turns keep exact 0 nm circle and direction.
    let preview = fragment.preview(s.project().unwrap(), 10_000, &Default::default()).unwrap();
    for turns in 0u8..4 {
        let at = Point { x_nm: 20_000_000 + i64::from(turns) * 15_000_000, y_nm: 10_000_000 };
        let ghost = preview.at(at, turns).unwrap();
        let ghost_arc = ghost.board.arcs.iter().find(|a| preview.selection().arcs.contains(&a.id)).unwrap().clone();
        assert_eq!(dist2(ghost_arc.center, ghost_arc.start), expected_r2);
        assert_eq!(dist2(ghost_arc.center, ghost_arc.end), expected_r2);
        assert_eq!(ghost_arc.direction, arc.direction);

        let before_ids: BTreeSet<_> = view(&s).arc_tracks().iter().map(|a| a.id).collect();
        s.apply(
            PASTE,
            &json!({"board": board, "text": text, "x_nm": at.x_nm, "y_nm": at.y_nm, "rotation": u64::from(turns) * 90, "expected_revision": s.revision()}),
        )
        .unwrap();
        let pasted = view(&s).arc_tracks().iter().find(|a| !before_ids.contains(&a.id)).unwrap();
        assert_eq!(
            (pasted.center, pasted.start, pasted.end, pasted.direction),
            (ghost_arc.center, ghost_arc.start, ghost_arc.end, ghost_arc.direction)
        );
    }
    assert_eq!(view(&s).arc_tracks().len(), 5);

    // Cut removes the original arc atomically in one undo step while keeping the pasted arcs.
    let cut = s.execute(CUT, &json!({"board": board, "items": selection, "expected_revision": s.revision()})).unwrap();
    assert_eq!(view(&s).arc_tracks().len(), 4);
    assert!(!view(&s).arc_tracks().iter().any(|a| a.id == arc.id));
    assert_eq!(BoardFragment::from_text(cut["clipboard"].as_str().unwrap()).unwrap().arc_count(), 1);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(view(&s).arc_tracks().len(), 5);

    // Delete removes a subset of arcs cleanly in one undo step.
    let delete_ids: BTreeSet<_> = view(&s).arc_tracks().iter().take(2).map(|a| a.id).collect();
    s.apply(DELETE, &json!({"board": board, "items": {"arcs": delete_ids}, "expected_revision": s.revision()})).unwrap();
    assert_eq!(view(&s).arc_tracks().len(), 3);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(view(&s).arc_tracks().len(), 5);
}

/// The shared move command must not drag a footprint away from an attached arc.
#[test]
fn move_items_refuses_footprint_with_attached_arc_without_editing() {
    let (mut s, mut arc) = fixture();
    let board = view(&s).target.board;
    let pad = crate::board::track::lands(view(&s)).into_iter().find(|pad| pad.layers.contains(&arc.layer)).unwrap();
    arc.start = pad.center;
    arc.center = Point { x_nm: pad.center.x_nm, y_nm: pad.center.y_nm + 2_000_000 };
    arc.end = Point { x_nm: pad.center.x_nm, y_nm: pad.center.y_nm + 4_000_000 };
    s.apply(SET_ARCS, &params(&s, std::slice::from_ref(&arc))).unwrap();
    let copper = view(&s).copper().unwrap();
    assert_eq!(copper.arcs[&arc.id], copper.pads[&pad.key]);

    let revision = s.revision();
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let footprint = pad.key.0;
    for items in [json!({"footprints":[footprint]}), json!({"footprints":[footprint],"arcs":[arc.id]})] {
        let error = s.apply(MOVE_ITEMS, &json!({"board":board,"items":items,"dx_nm":10_000_000,"dy_nm":0,"expected_revision":revision})).unwrap_err();
        assert_unavailable(error, UNSUPPORTED);
        assert_eq!(s.revision(), revision);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    }
}

/// Legacy non-arc board fragments and edits publish atomically while leaving unselected arcs intact.
#[test]
fn drawing_move_cut_delete_and_legacy_paste_preserve_unselected_arcs() {
    let (mut s, arc) = fixture();
    let target = view(&s).target;
    let outline = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let points = [Point { x_nm: 20_000_000, y_nm: 20_000_000 }, Point { x_nm: 22_000_000, y_nm: 20_000_000 }];
    s.apply(crate::ADD_DRAWING, &json!({"board":target.board,"layer":outline,"points":points,"closed":false,"expected_revision":s.revision()}))
        .unwrap();
    let drawing = view(&s).drawings().into_iter().find(|d| d.points.as_slice() == points.as_slice()).unwrap();
    s.apply(SET_ARCS, &params(&s, std::slice::from_ref(&arc))).unwrap();
    let arc_bytes = |session: &Session| serde_json::to_vec(view(session).arc_tracks()).unwrap();
    let originals = arc_bytes(&s);
    let revision = s.revision();
    let items = BoardSelection { drawings: [drawing.id].into(), ..Default::default() };
    let delta = Point { x_nm: 1_000_000, y_nm: -2_000_000 };

    // The same candidate still fails through the shared default preparation path.
    let source = s.snapshot().unwrap();
    let plan = MovePlan::new(source, target, items.clone()).unwrap();
    assert_unavailable(s.change(plan.at(delta).unwrap().as_ref().clone()).unwrap_err(), UNSUPPORTED);
    assert_eq!(s.revision(), revision);

    s.apply(MOVE_ITEMS, &json!({"board":target.board,"items":items,"dx_nm":delta.x_nm,"dy_nm":delta.y_nm,"expected_revision":revision})).unwrap();
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(arc_bytes(&s), originals);
    let moved = view(&s).drawings().into_iter().find(|d| d.id == drawing.id).unwrap();
    assert_eq!(moved.points[0], Point { x_nm: 21_000_000, y_nm: 18_000_000 });

    s.apply(DELETE, &json!({"board":target.board,"items":items,"expected_revision":s.revision()})).unwrap();
    assert!(!view(&s).drawings().iter().any(|d| d.id == drawing.id));
    assert_eq!(arc_bytes(&s), originals);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(view(&s).drawings().contains(&moved));

    let cut = s.execute(CUT, &json!({"board":target.board,"items":items,"expected_revision":s.revision()})).unwrap();
    assert!(!view(&s).drawings().iter().any(|d| d.id == drawing.id));
    assert_eq!(arc_bytes(&s), originals);
    let text = cut["clipboard"].as_str().unwrap();
    let envelope: Value = serde_json::from_str(text).unwrap();
    assert_eq!(envelope["format"], "pcbcraft-clipboard/1");
    assert!(envelope.get("arcs").is_none());

    let at = Point { x_nm: 30_000_000, y_nm: 30_000_000 };
    s.apply(PASTE, &json!({"board":target.board,"text":text,"x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":s.revision()})).unwrap();
    let pasted = view(&s).drawings().into_iter().find(|d| d.points.first() == Some(&at)).unwrap();
    assert_ne!(pasted.id, drawing.id);
    assert_eq!(arc_bytes(&s), originals);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(!view(&s).drawings().contains(&pasted));
    assert_eq!(arc_bytes(&s), originals);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert!(view(&s).drawings().contains(&pasted));
    assert_eq!(arc_bytes(&s), originals);
}

/// `pcb.move_items` and `pcb.transform_arc_tracks` translate arcs with exact integers, enforce
/// copper short checks, refuse out-of-range coordinates, and remain blocked on teardrop boards.
#[test]
fn move_items_and_transform_arcs_enforce_shorts_bounds_and_teardrops() {
    let (mut s, mut arc) = fixture();
    let v = view(&s);
    let board = v.target.board;
    let layer = arc.layer;
    // Place an arc safely off-pad first, then move it by delta.
    let board_lands = crate::board::track::lands(v);
    let pad_a = board_lands.iter().find(|l| l.net.as_deref() == Some("ACCEPTED")).unwrap().clone();
    let pad_b =
        board_lands.iter().find(|l| l.net.is_some() && l.net.as_deref() != Some("ACCEPTED") && l.center.y_nm == pad_a.center.y_nm).unwrap().clone();
    arc.center = Point { x_nm: pad_a.center.x_nm, y_nm: pad_a.center.y_nm + 10_000_000 };
    arc.start = Point { x_nm: pad_a.center.x_nm + 5_000_000, y_nm: pad_a.center.y_nm + 10_000_000 };
    arc.end = Point { x_nm: pad_a.center.x_nm, y_nm: pad_a.center.y_nm + 15_000_000 };
    let r2 = dist2(arc.center, arc.start);
    s.apply(SET_ARCS, &params(&s, std::slice::from_ref(&arc))).unwrap();

    // MovePlan preview + pcb.move_items commit agree exactly and undo cleanly.
    let delta = Point { x_nm: 3_000_000, y_nm: -2_000_000 };
    let selection = BoardSelection { arcs: [arc.id].into(), ..Default::default() };
    let plan = MovePlan::new(s.snapshot().unwrap(), view(&s).target, selection.clone()).unwrap();
    let previewed = plan.at(delta).unwrap();
    let before_bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let rev = s.revision();
    assert_unavailable(
        s.apply(
            MOVE_ITEMS,
            &json!({"board": board, "items": &selection, "dx_nm": delta.x_nm, "dy_nm": delta.y_nm, "expected_revision": rev, "preserve_contacts": true}),
        )
        .unwrap_err(),
        super::super::UNSUPPORTED,
    );
    assert_eq!(s.revision(), rev);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_bytes);
    s.apply(MOVE_ITEMS, &json!({"board": board, "items": selection, "dx_nm": delta.x_nm, "dy_nm": delta.y_nm, "expected_revision": s.revision()}))
        .unwrap();
    let moved = view(&s).arc_tracks()[0].clone();
    assert_eq!(moved, previewed.board.arcs[0]);
    assert_eq!(dist2(moved.center, moved.start), r2);
    assert_eq!(dist2(moved.center, moved.end), r2);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_bytes);

    // Out-of-bounds transform leaves state untouched.
    let rev = s.revision();
    assert_invalid_params(
        s.execute(TRANSFORM_ARCS, &json!({"board": board, "expected_revision": rev, "arcs": [arc.id], "dx_nm": crate::MAX_CENTER_NM})).unwrap_err(),
        "coordinate bounds",
    );
    assert_eq!(s.revision(), rev);

    // Moving an arc so it bridges two distinct nets is refused by short_for_copper_edit.
    let mut bridge = arc.clone();
    let dx = pad_b.center.x_nm - pad_a.center.x_nm;
    let dy = pad_b.center.y_nm - pad_a.center.y_nm;
    assert!(dx != 0 && dx % 2 == 0 && dy == 0, "fixture needs two horizontally spaced pads and an integer midpoint");
    {
        let half = dx / 2;
        bridge.center = Point { x_nm: pad_a.center.x_nm + half, y_nm: pad_a.center.y_nm + 10_000_000 };
        bridge.start = Point { x_nm: pad_a.center.x_nm, y_nm: pad_a.center.y_nm + 10_000_000 };
        bridge.end = Point { x_nm: pad_b.center.x_nm, y_nm: pad_b.center.y_nm + 10_000_000 };
        s.apply(SET_ARCS, &params(&s, std::slice::from_ref(&bridge))).unwrap();
        let rev = s.revision();
        // Both refusals keep the invalid_params code and locate the moved arc as the edited copper.
        for error in [
            s.execute(TRANSFORM_ARCS, &json!({"board": board, "expected_revision": rev, "arcs": [bridge.id], "dy_nm": -10_000_000})).unwrap_err(),
            s.apply(MOVE_ITEMS, &json!({"board": board, "items": {"arcs": [bridge.id]}, "dx_nm": 0, "dy_nm": -10_000_000, "expected_revision": rev}))
                .unwrap_err(),
        ] {
            assert_eq!(error.code(), crate::error_codes::ErrorCode::InvalidParams, "{error:?}");
            assert!(error.to_string().contains("would connect nets"), "{error}");
            assert_eq!(error.details()["edited"], json!({"id": bridge.id, "kind": "arc_track"}), "{error:?}");
        }
        assert_eq!(s.revision(), rev);
    }

    // Teardrop boards still refuse TRANSFORM_ARCS, COPY, MOVE_ITEMS, and DELETE.
    s.apply(SET_ARCS, &params(&s, &[])).unwrap();
    let outline = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let corners = [(-5_000_000, -5_000_000), (25_000_000, -5_000_000), (25_000_000, 45_000_000), (-5_000_000, 45_000_000)]
        .map(|(x_nm, y_nm)| Point { x_nm, y_nm });
    s.apply(crate::ADD_DRAWING, &json!({"board": board, "layer": outline, "points": corners, "closed": true, "expected_revision": s.revision()}))
        .unwrap();
    let via_id = Uuid::from_u128(0x7ea1);
    let track_id = Uuid::from_u128(0x7ea2);
    let via_at = Point { x_nm: 0, y_nm: 20_000_000 };
    let track_end = Point { x_nm: 600_000, y_nm: 20_000_000 };
    s.apply(
        crate::ADD_VIA,
        &json!({"board": board, "at": via_at, "via_diameter_nm": 500_000, "via_drill_nm": 300_000, "expected_revision": s.revision()}),
    )
    .unwrap();
    let real_via = view(&s).vias().iter().find(|v| v.at == via_at).unwrap().id;
    s.apply(
        crate::ADD_TRACKS,
        &json!({"board": board, "layer": layer, "width_nm": 100_000, "points": [via_at, track_end], "expected_revision": s.revision()}),
    )
    .unwrap();
    let real_track = view(&s).tracks().iter().find(|t| t.start == via_at || t.end == via_at).unwrap().id;
    let record = Record {
        id: via_id,
        via: real_via,
        track: real_track,
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
    };
    s.apply(EDIT_TEARDROPS, &json!({"board": board, "expected_revision": s.revision(), "edits": {"add": [record], "remove": []}})).unwrap();
    assert_eq!(view(&s).teardrops().len(), 1);
    assert_unavailable(
        s.execute(TRANSFORM_ARCS, &json!({"board": board, "expected_revision": s.revision(), "arcs": [track_id], "dx_nm": 1})).unwrap_err(),
        TEARDROP_UNSUPPORTED,
    );
    assert_unavailable(
        s.execute(COPY, &json!({"board": board, "items": {"vias": [real_via]}, "expected_revision": s.revision()})).unwrap_err(),
        TEARDROP_UNSUPPORTED,
    );
    assert_unavailable(
        s.apply(MOVE_ITEMS, &json!({"board": board, "items": {"vias": [real_via]}, "dx_nm": 1, "dy_nm": 0, "expected_revision": s.revision()}))
            .unwrap_err(),
        TEARDROP_UNSUPPORTED,
    );
    assert_unavailable(
        s.apply(DELETE, &json!({"board": board, "items": {"vias": [real_via]}, "expected_revision": s.revision()})).unwrap_err(),
        TEARDROP_UNSUPPORTED,
    );
}

/// Filled silkscreen polygons combine with circular copper arcs under pcbcraft-clipboard/14,
/// while copying only filled silkscreen on an arc board keeps pcbcraft-clipboard/12.
#[test]
fn clipboard_combines_arcs_and_filled_silkscreen_in_format_14() {
    let (mut s, arc) = fixture();
    let target = view(&s).target;
    let silk = view(&s)
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(crate::board::setup::Side::Front))
        .unwrap()
        .id;
    let polygon = [[20_000_000, 20_000_000], [23_000_000, 20_000_000], [23_000_000, 22_000_000], [20_000_000, 22_000_000]]
        .map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    s.apply(
        crate::ADD_DRAWING,
        &json!({"board": target.board, "layer": silk, "points": polygon, "closed": true, "filled": true, "expected_revision": s.revision()}),
    )
    .unwrap();
    let drawing = view(&s).drawings().into_iter().find(|d| d.filled).unwrap();
    s.apply(
        crate::ADD_DRAWING,
        &json!({"board":target.board,"layer":silk,"points":[polygon[0]],"closed":false,"stroke_nm":150_000,
            "text":{"content":"R1","height_nm":1_000_000,"width_nm":1_000_000,"rotation_mdeg":0,
                "horizontal":"start","vertical":"top","mirrored":false},"expected_revision":s.revision()}),
    )
    .unwrap();
    let label = view(&s).drawings().into_iter().find(|d| d.text.is_some()).unwrap();
    s.apply(SET_ARCS, &params(&s, std::slice::from_ref(&arc))).unwrap();

    // Copying only the filled silkscreen polygon keeps /12 and omits arcs.
    let silk_only = BoardSelection { drawings: [drawing.id].into(), ..Default::default() };
    let copied_silk = s.execute(COPY, &json!({"board": target.board, "items": silk_only, "expected_revision": s.revision()})).unwrap();
    let silk_text = copied_silk["clipboard"].as_str().unwrap();
    let silk_env: Value = serde_json::from_str(silk_text).unwrap();
    assert_eq!(silk_env["format"], "pcbcraft-clipboard/12");
    assert!(silk_env.get("arcs").is_none());
    assert_eq!(BoardFragment::from_text(silk_text).unwrap().to_text().unwrap(), silk_text);

    // Copying both the filled silkscreen polygon and the arc uses /14 and preserves both on paste.
    let combined = BoardSelection { drawings: [drawing.id].into(), arcs: [arc.id].into(), ..Default::default() };
    let copied = s.execute(COPY, &json!({"board": target.board, "items": combined, "expected_revision": s.revision()})).unwrap();
    let text = copied["clipboard"].as_str().unwrap();
    let envelope: Value = serde_json::from_str(text).unwrap();
    assert_eq!(envelope["format"], "pcbcraft-clipboard/14");
    assert_eq!(BoardFragment::from_text(text).unwrap().to_text().unwrap(), text);

    for (wrong, expected_reason) in
        [("pcbcraft-clipboard/1", "circular copper arcs"), ("pcbcraft-clipboard/12", "unsupported board clipboard format")]
    {
        let mut bad = envelope.clone();
        bad["format"] = json!(wrong);
        assert_invalid_params(BoardFragment::from_text(&bad.to_string()).unwrap_err(), expected_reason);
    }
    let mut no_arcs_v14 = envelope.clone();
    no_arcs_v14["arcs"] = json!([]);
    assert_invalid_params(BoardFragment::from_text(&no_arcs_v14.to_string()).unwrap_err(), "circular copper arcs");

    // Text and fill select /13 without arcs; a mixed selection must preserve all three in /14.
    let mut selection = BoardSelection { drawings: [label.id, drawing.id].into(), ..Default::default() };
    let mut three_kind_text = String::new();
    for format in ["pcbcraft-clipboard/13", "pcbcraft-clipboard/14"] {
        if format == "pcbcraft-clipboard/14" {
            selection.arcs.insert(arc.id);
        }
        let clip = s.execute(COPY, &json!({"board": target.board, "items": selection, "expected_revision":s.revision()})).unwrap();
        let text = clip["clipboard"].as_str().unwrap();
        let mut envelope: Value = serde_json::from_str(text).unwrap();
        assert_eq!(envelope["format"], format);
        assert!(envelope["drawings"].as_array().unwrap().iter().any(|d| d["text"]["content"] == "R1"));
        assert_eq!(BoardFragment::from_text(text).unwrap().to_text().unwrap(), text);
        if format == "pcbcraft-clipboard/14" {
            three_kind_text = text.to_owned();
        }
        envelope["format"] = json!(if selection.arcs.is_empty() { "pcbcraft-clipboard/14" } else { "pcbcraft-clipboard/13" });
        assert!(BoardFragment::from_text(&envelope.to_string()).is_err());
    }

    let three_kind_env: Value = serde_json::from_str(&three_kind_text).unwrap();
    let anchor: Point = serde_json::from_value(three_kind_env["anchor"].clone()).unwrap();
    let at = Point { x_nm: 35_000_000, y_nm: 35_000_000 };
    let expected_label_pos = Point { x_nm: label.points[0].x_nm - anchor.x_nm + at.x_nm, y_nm: label.points[0].y_nm - anchor.y_nm + at.y_nm };
    s.apply(PASTE, &json!({"board": target.board, "text": three_kind_text, "x_nm": at.x_nm, "y_nm": at.y_nm, "expected_revision": s.revision()}))
        .unwrap();
    assert_eq!(view(&s).drawings().iter().filter(|d| d.filled).count(), 2);
    assert_eq!(view(&s).arc_tracks().len(), 2);
    let pasted_labels: Vec<_> = view(&s).drawings().into_iter().filter(|d| d.text.as_ref().is_some_and(|t| t.content == "R1")).collect();
    assert_eq!(pasted_labels.len(), 2);
    assert!(
        pasted_labels.iter().any(|d| d.id != label.id && d.points == vec![expected_label_pos]),
        "expected pasted R1 label at {expected_label_pos:?}, got {pasted_labels:?}"
    );
}

/// Mixed arc + non-arc cut and delete remove all selected items in one Undo step, keep
/// unselected arcs intact, and preserve/prune board-local net rows on surviving/deleted arcs.
#[test]
fn mixed_arc_cut_delete_and_local_nets_preserve_unselected_arcs() {
    use crate::board::local_nets::{LocalNets, Row};

    let (mut s, mut arc1) = fixture();
    let target = view(&s).target;
    let layer = arc1.layer;
    let outline = view(&s).layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    let pt = |x_nm, y_nm| Point { x_nm, y_nm };
    let drawing_pts = [pt(20_000_000, 20_000_000), pt(22_000_000, 20_000_000)];
    s.apply(crate::ADD_DRAWING, &json!({"board":target.board,"layer":outline,"points":drawing_pts,"closed":false,"expected_revision":s.revision()}))
        .unwrap();
    let drawing = view(&s).drawings().into_iter().find(|d| d.points.as_slice() == drawing_pts.as_slice()).unwrap().id;
    let t1_pts = [pt(20_000_000, 25_000_000), pt(25_000_000, 25_000_000)];
    s.apply(crate::ADD_TRACKS, &json!({"board":target.board,"layer":layer,"width_nm":200_000,"points":t1_pts,"expected_revision":s.revision()}))
        .unwrap();
    let track1 = view(&s).tracks().iter().find(|t| t.start == t1_pts[0] || t.end == t1_pts[0]).unwrap().id;
    let t2_pts = [pt(20_000_000, 28_000_000), pt(25_000_000, 28_000_000)];
    s.apply(crate::ADD_TRACKS, &json!({"board":target.board,"layer":layer,"width_nm":200_000,"points":t2_pts,"expected_revision":s.revision()}))
        .unwrap();
    let track2 = view(&s).tracks().iter().find(|t| t.start == t2_pts[0] || t.end == t2_pts[0]).unwrap().id;

    arc1.id = Uuid::from_u128(0xa101);
    arc1.center = pt(20_000_000, 35_000_000);
    arc1.start = pt(25_000_000, 35_000_000);
    arc1.end = pt(20_000_000, 40_000_000);
    let mut arc2 = arc1.clone();
    arc2.id = Uuid::from_u128(0xa102);
    arc2.center = pt(35_000_000, 35_000_000);
    arc2.start = pt(40_000_000, 35_000_000);
    arc2.end = pt(35_000_000, 40_000_000);
    s.apply(SET_ARCS, &params(&s, &[arc1.clone(), arc2.clone()])).unwrap();

    // Attach board-local nets to both arcs and one track, then reopen via native codec.
    let mut with_local = s.snapshot().unwrap().as_ref().clone();
    let local_rows = vec![
        Row::Net { id: 1, name: "LOCAL_ARC".into() },
        Row::Copper { object: arc1.id, net: 1 },
        Row::Copper { object: arc2.id, net: 1 },
        Row::Copper { object: track1, net: 1 },
    ];
    let local_nets = LocalNets::from_rows(local_rows, &with_local.board).unwrap();
    Arc::make_mut(&mut with_local.board).local_nets = Arc::new(local_nets);
    let seeded_bytes = encode_documents(Arc::new(with_local)).unwrap();
    s.open_snapshot(decode_documents(&seeded_bytes).unwrap());

    // Mixed pcb.cut removes arc1 and track1 in one Undo step while preserving arc2 and its local net.
    let cut = s.execute(CUT, &json!({"board":target.board,"items":{"arcs":[arc1.id],"tracks":[track1]},"expected_revision":s.revision()})).unwrap();
    let envelope: Value = serde_json::from_str(cut["clipboard"].as_str().unwrap()).unwrap();
    assert_eq!(envelope["format"], "pcbcraft-clipboard/14");
    assert_eq!(envelope["arcs"].as_array().unwrap().len(), 1);
    assert_eq!(envelope["tracks"].as_array().unwrap().len(), 1);
    assert_eq!(view(&s).arc_tracks(), std::slice::from_ref(&arc2));
    assert!(!view(&s).tracks().iter().any(|t| t.id == track1));
    assert_eq!(
        s.project().unwrap().board.local_nets.rows(),
        &[Row::Net { id: 1, name: "LOCAL_ARC".into() }, Row::Copper { object: arc2.id, net: 1 }]
    );
    let after_cut_bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&after_cut_bytes).unwrap()).unwrap(), after_cut_bytes);

    // Undo restores both deleted items and all local_nets rows; Redo re-applies cleanly.
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), seeded_bytes);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after_cut_bytes);

    // Deleting a non-arc track preserves surviving arc2 and its local net row.
    s.apply(DELETE, &json!({"board":target.board,"items":{"tracks":[track2]},"expected_revision":s.revision()})).unwrap();
    assert!(!view(&s).tracks().iter().any(|t| t.id == track2));
    assert_eq!(view(&s).arc_tracks(), std::slice::from_ref(&arc2));
    assert_eq!(
        s.project().unwrap().board.local_nets.rows(),
        &[Row::Net { id: 1, name: "LOCAL_ARC".into() }, Row::Copper { object: arc2.id, net: 1 }]
    );

    // Deleting only arc2 (which carries a local net) prunes its local net row cleanly before validation.
    s.apply(DELETE, &json!({"board":target.board,"items":{"arcs":[arc2.id]},"expected_revision":s.revision()})).unwrap();
    assert!(view(&s).arc_tracks().is_empty());
    assert_eq!(s.project().unwrap().board.local_nets.rows(), &[Row::Net { id: 1, name: "LOCAL_ARC".into() }]);
    let after_arc_delete = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&after_arc_delete).unwrap()).unwrap(), after_arc_delete);

    // Undo back to arc2 present, then mixed pcb.delete_items removes arc2 and drawing in one Undo step.
    s.apply("edit.undo", &Value::Null).unwrap();
    s.apply(DELETE, &json!({"board":target.board,"items":{"arcs":[arc2.id],"drawings":[drawing]},"expected_revision":s.revision()})).unwrap();
    assert!(view(&s).arc_tracks().is_empty());
    assert!(!view(&s).drawings().iter().any(|d| d.id == drawing));
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(view(&s).arc_tracks(), std::slice::from_ref(&arc2));
    assert!(view(&s).drawings().iter().any(|d| d.id == drawing));
}

/// `pcb.transform_arc_tracks` preview (`dry_run: true`) and apply (`dry_run: false`) succeed
/// through `prepare_change` + `publish` on a relation-bearing arc board and keep relations intact.
#[test]
fn transform_arc_tracks_preview_and_apply_on_relation_bearing_board() {
    use crate::board::relations::commands::LIST;
    use crate::board::relations::tests::{add, origin, pick, run};

    let mut s = crate::board::track::tests::routed_fixture();
    let layer = crate::board::track::tests::copper_layers(&s)[0];
    let target = s.project().unwrap().board_target().unwrap();
    let fp0 = pick(&mut s, 0, "fp.origin", None);
    add(&mut s, "horizontal", origin(), fp0);

    let arc = ArcTrack {
        id: Uuid::from_u128(0xa201),
        layer,
        width_nm: 250_000,
        center: Point { x_nm: 0, y_nm: 35_000_000 },
        start: Point { x_nm: 5_000_000, y_nm: 35_000_000 },
        end: Point { x_nm: 0, y_nm: 40_000_000 },
        direction: Direction::Clockwise,
    };
    run(&mut s, SET_ARCS, json!({"board":target.board,"arcs":[arc]})).unwrap();
    let before_bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    let before_rev = s.revision();

    // Preview (`dry_run: true`) returns the exact diff without changing revision, history, or bytes.
    let preview = run(
        &mut s,
        TRANSFORM_ARCS,
        json!({
            "board": target.board,
            "arcs": [arc.id],
            "anchor": {"x_nm": 0, "y_nm": 35_000_000},
            "rotation": 90,
            "dx_nm": 2_000_000,
            "dy_nm": 0,
            "dry_run": true
        }),
    )
    .unwrap();
    assert_eq!(preview["arc_tracks"]["changed"], true);
    assert_eq!(preview["arc_tracks"]["dry_run"], true);
    assert_eq!(s.revision(), before_rev);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_bytes);

    // Apply (`dry_run: false`) publishes the exact previewed arc, retains the relation, and undoes cleanly.
    let applied = run(
        &mut s,
        TRANSFORM_ARCS,
        json!({
            "board": target.board,
            "arcs": [arc.id],
            "anchor": {"x_nm": 0, "y_nm": 35_000_000},
            "rotation": 90,
            "dx_nm": 2_000_000,
            "dy_nm": 0
        }),
    )
    .unwrap();
    assert_eq!(s.revision(), before_rev + 1);
    assert_eq!(applied["arc_tracks"]["after"], preview["arc_tracks"]["after"]);
    assert_eq!(run(&mut s, LIST, json!({})).unwrap()["relations"][0]["status"], "reference");
    let applied_bytes = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&applied_bytes).unwrap()).unwrap(), applied_bytes);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_bytes);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), applied_bytes);
}

/// Composed `pcb.transform_arc_tracks` checks only the final points against the native coordinate
/// limit, accepting valid placements whose intermediate mirror/rotation point exceeds the limit
/// while rejecting final points outside the limit and keeping standalone helper checks intact.
#[test]
fn transform_arc_tracks_allows_out_of_bounds_intermediate_points_when_final_is_in_bounds() {
    let (mut s, mut arc) = fixture();
    let limit = crate::MAX_CENTER_NM;
    arc.center = Point { x_nm: limit - 1_000_000, y_nm: 0 };
    arc.start = Point { x_nm: limit, y_nm: 0 };
    arc.end = Point { x_nm: limit - 1_000_000, y_nm: 1_000_000 };
    arc.direction = Direction::Clockwise;

    let anchor = Point { x_nm: -limit, y_nm: 0 };
    // Standalone helpers keep their bound checks for direct callers.
    assert_invalid_params(arc.rotated_quarter_turns(anchor, 2).unwrap_err(), "coordinate bounds");
    assert_invalid_params(arc.mirrored(anchor, crate::schematic::MirrorAxis::Horizontal).unwrap_err(), "coordinate bounds");

    s.apply(SET_ARCS, &params(&s, std::slice::from_ref(&arc))).unwrap();
    let board = view(&s).target.board;

    // 180° about (-L, 0) temporarily places start at (-3L, 0), then dx = +2L lands at (-L, 0).
    let req = |rev, dx_nm, dry_run| {
        json!({
            "board": board,
            "expected_revision": rev,
            "arcs": [arc.id],
            "anchor": anchor,
            "rotation": 180,
            "dx_nm": dx_nm,
            "dy_nm": 0,
            "dry_run": dry_run
        })
    };
    let preview = s.execute(TRANSFORM_ARCS, &req(s.revision(), 2 * limit, true)).unwrap();
    assert_eq!(preview["arc_tracks"]["changed"], true);
    let expected_rot = ArcTrack {
        center: Point { x_nm: -limit + 1_000_000, y_nm: 0 },
        start: Point { x_nm: -limit, y_nm: 0 },
        end: Point { x_nm: -limit + 1_000_000, y_nm: -1_000_000 },
        ..arc.clone()
    };
    assert_eq!(preview["arc_tracks"]["after"], json!([expected_rot]));

    // A final point 1 nm outside the bound still fails in both preview and apply.
    for dry_run in [true, false] {
        assert_invalid_params(s.execute(TRANSFORM_ARCS, &req(s.revision(), 2 * limit - 1, dry_run)).unwrap_err(), "coordinate bounds");
    }

    // Apply publishes the exact rotated+translated placement, then undo restores the original.
    s.execute(TRANSFORM_ARCS, &req(s.revision(), 2 * limit, false)).unwrap();
    assert_eq!(view(&s).arc_tracks(), std::slice::from_ref(&expected_rot));
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(view(&s).arc_tracks(), std::slice::from_ref(&arc));

    // Mirror across (-L, 0) + translate +2L also succeeds when the final placement is in bounds.
    let mirror_req = |rev, dry_run| {
        json!({
            "board": board,
            "expected_revision": rev,
            "arcs": [arc.id],
            "anchor": anchor,
            "mirror": "horizontal",
            "dx_nm": 2 * limit,
            "dy_nm": 0,
            "dry_run": dry_run
        })
    };
    let expected_mirror = ArcTrack {
        center: Point { x_nm: -limit + 1_000_000, y_nm: 0 },
        start: Point { x_nm: -limit, y_nm: 0 },
        end: Point { x_nm: -limit + 1_000_000, y_nm: 1_000_000 },
        direction: Direction::Counterclockwise,
        ..arc.clone()
    };
    let mirror_preview = s.execute(TRANSFORM_ARCS, &mirror_req(s.revision(), true)).unwrap();
    assert_eq!(mirror_preview["arc_tracks"]["after"], json!([expected_mirror]));
    s.execute(TRANSFORM_ARCS, &mirror_req(s.revision(), false)).unwrap();
    assert_eq!(view(&s).arc_tracks(), std::slice::from_ref(&expected_mirror));
}

/// `pcb.transform_arc_tracks` runs net-tie bridge-contact validation in both preview (`dry_run`)
/// and apply, rejecting a transform that moves an arc onto an unauthorized net-tie bridge.
#[test]
fn transform_arc_tracks_rejects_unauthorized_net_tie_bridge_contact_in_preview_and_apply() {
    use crate::board::{
        definition::USER_ARTWORK_FORMAT,
        pad_groups::Group,
        rules::SET_RULES,
        user_artwork::{Artwork, CopperOwner, LayerRef, LocalSide},
    };
    use crate::library_graphics::{Fill, Geometry, Graphic};

    let mut s = crate::board::track::tests::routed_fixture();
    let mut project = s.snapshot().unwrap();
    let pt = |x_nm, y_nm| Point { x_nm, y_nm };
    {
        let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
        let key = board.footprints()[0].key().unwrap();
        let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
        definition.format = USER_ARTWORK_FORMAT.to_owned();
        definition.pads[0].center = pt(-1_000_000, 0);
        definition.pads[1].center = pt(1_000_000, 0);
        definition.net_ties = vec![Group { id: "bridge".into(), pads: vec!["1".into(), "2".into()] }];
        definition.layer_artwork.push(Artwork::Shape {
            layer: LayerRef::Copper { side: LocalSide::Mounting, owner: CopperOwner::NetTie { id: "bridge".into() } },
            shape: Graphic {
                geometry: Geometry::Rectangle { min: pt(-900_000, -100_000), max: pt(900_000, 100_000) },
                stroke_nm: 0,
                fill: Fill::Solid,
            },
        });
    }
    s.open_snapshot(project);
    let target = view(&s).target;
    let mut rules = view(&s).effective_rules().values;
    rules.clearance_nm = 0;
    s.apply(SET_RULES, &json!({"board": target.board, "rules": rules, "expected_revision": s.revision()})).unwrap();

    let at = view(&s).footprints().next().unwrap().position;
    let layer = crate::board::track::tests::copper_layers(&s)[0];
    // Unassigned arc well clear of both pads and the bridge; translating dy = -5_000_000
    // lands its start on the bridge while staying clear of both member pads at at.x ± 1 mm.
    let arc = ArcTrack {
        id: Uuid::from_u128(0xa301),
        layer,
        width_nm: 250_000,
        center: pt(at.x_nm, at.y_nm + 5_350_000),
        start: pt(at.x_nm, at.y_nm + 5_150_000),
        end: pt(at.x_nm + 200_000, at.y_nm + 5_350_000),
        direction: Direction::Clockwise,
    };
    s.apply(SET_ARCS, &params(&s, std::slice::from_ref(&arc))).unwrap();
    let before = s.snapshot().unwrap();
    let rev = s.revision();

    for dry_run in [true, false] {
        let err = s
            .execute(
                TRANSFORM_ARCS,
                &json!({
                    "board": target.board,
                    "expected_revision": rev,
                    "arcs": [arc.id],
                    "dy_nm": -5_000_000,
                    "dry_run": dry_run
                }),
            )
            .unwrap_err();
        assert_invalid_params(err, "unauthorized contact with net tie");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }

    // Moving the same arc to a clear position still succeeds.
    s.execute(TRANSFORM_ARCS, &json!({"board": target.board, "expected_revision": rev, "arcs": [arc.id], "dy_nm": 1_000_000})).unwrap();
    assert_eq!(view(&s).arc_tracks()[0].start, pt(at.x_nm, at.y_nm + 6_150_000));
}

/// On a relation-bearing arc board, deleting a straight spur attached to a relation-named island
/// shorted via a surviving arc must refuse with `affected_short`, while an unrelated deletion
/// leaving that shorted island untouched still succeeds.
#[test]
fn relation_island_short_check_includes_surviving_arcs() {
    use crate::board::relations::tests::{add, origin, pick, run};

    let mut s = crate::board::track::tests::routed_fixture();
    let layer = crate::board::track::tests::copper_layers(&s)[0];
    let target = view(&s).target;
    let pt = |x_nm, y_nm| Point { x_nm, y_nm };
    // Pick two pads on distinct nets where footprint 0 is named by a relation.
    let fps: Vec<_> = view(&s).footprints().collect();
    let pad_a = fps[0].pads.iter().find(|p| p.net_membership.is_some()).unwrap();
    let pad_b = fps
        .iter()
        .flat_map(|f| f.pads.iter())
        .find(|p| p.net_membership.is_some() && p.net_membership != pad_a.net_membership && p.center.y_nm == pad_a.center.y_nm)
        .or_else(|| fps.iter().flat_map(|f| f.pads.iter()).find(|p| p.net_membership.is_some() && p.net_membership != pad_a.net_membership))
        .unwrap();
    let (pa, pb) = (pad_a.center, pad_b.center);

    // Add a relation referencing footprint 0, a straight spur on pad_a, and an unrelated distant track.
    let fp0 = pick(&mut s, 0, "fp.origin", None);
    add(&mut s, "horizontal", origin(), fp0);
    let spur_end = pt(pa.x_nm, pa.y_nm - 3_000_000);
    crate::board::track::tests::route(&mut s, layer, &[pa, spur_end]).unwrap();
    let spur_id = view(&s).tracks().iter().find(|t| t.start == spur_end || t.end == spur_end).unwrap().id;
    let distant_a = pt(0, 45_000_000);
    let distant_b = pt(5_000_000, 45_000_000);
    crate::board::track::tests::route(&mut s, layer, &[distant_a, distant_b]).unwrap();
    let distant_id = view(&s).tracks().iter().find(|t| t.start == distant_a || t.end == distant_a).unwrap().id;

    // Install a pre-existing surviving semicircle arc bridging pad_a and pad_b directly
    // (simulating an opened board with a pre-existing arc short on the relation island).
    let mid = pt((pa.x_nm + pb.x_nm) / 2, (pa.y_nm + pb.y_nm) / 2);
    let bridge_arc =
        ArcTrack { id: Uuid::from_u128(0xa401), layer, width_nm: 250_000, center: mid, start: pa, end: pb, direction: Direction::Clockwise };
    let mut project = s.snapshot().unwrap();
    Arc::make_mut(&mut Arc::make_mut(&mut project).board).arcs.push(bridge_arc);
    s.open_snapshot(project);

    // Deleting the spur attached to pad_a marks the relation-named island; the surviving arc
    // joins pad_a and pad_b, so the relation finalizer must refuse with `affected_short` on
    // both direct delete and relation preview.
    let before = s.snapshot().unwrap();
    let err = run(&mut s, DELETE, json!({"board": target.board, "items": {"tracks": [spur_id]}})).unwrap_err();
    assert_eq!(err.details()["reason"], "affected_short", "{err:?}");
    let preview_err = run(
        &mut s,
        crate::board::relations::commands::PREVIEW,
        json!({"intent": {"command": DELETE, "params": {"board": target.board, "items": {"tracks": [spur_id]}}}}),
    )
    .unwrap_err();
    assert_eq!(preview_err.details()["reason"], "affected_short", "{preview_err:?}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    // An unrelated deletion that leaves the shorted island untouched still succeeds.
    run(&mut s, DELETE, json!({"board": target.board, "items": {"tracks": [distant_id]}})).unwrap();
    assert!(!view(&s).tracks().iter().any(|t| t.id == distant_id));
    assert!(view(&s).tracks().iter().any(|t| t.id == spur_id));
}

/// On a relation-bearing board, reversing `start`/`end` with flipped direction on a 1 nm
/// off-circle arc changes the circle radius derived from `(center, start)` and must not bypass
/// `affected_short` via `same_arc_geometry`, whereas reversing an exact-circle arc keeps identical
/// copper geometry.
#[test]
fn set_arc_tracks_reversing_off_circle_arc_checks_relation_island_short() {
    use crate::board::relations::tests::{add, origin, pick, run};

    let mut s = crate::board::track::tests::routed_fixture();
    let layer = crate::board::track::tests::copper_layers(&s)[0];
    let target = view(&s).target;
    let pt = |x_nm, y_nm| Point { x_nm, y_nm };
    let fps: Vec<_> = view(&s).footprints().collect();
    let pad_a = fps[0].pads.iter().find(|p| p.net_membership.is_some()).unwrap();
    let pad_b = fps
        .iter()
        .flat_map(|f| f.pads.iter())
        .find(|p| p.net_membership.is_some() && p.net_membership != pad_a.net_membership && p.center.y_nm == pad_a.center.y_nm)
        .or_else(|| fps.iter().flat_map(|f| f.pads.iter()).find(|p| p.net_membership.is_some() && p.net_membership != pad_a.net_membership))
        .unwrap();
    let (pa, pb) = (pad_a.center, pad_b.center);

    let fp0 = pick(&mut s, 0, "fp.origin", None);
    add(&mut s, "horizontal", origin(), fp0);

    let mid = pt((pa.x_nm + pb.x_nm) / 2, (pa.y_nm + pb.y_nm) / 2);
    let end_exact = pt(2 * mid.x_nm - pa.x_nm, 2 * mid.y_nm - pa.y_nm);
    let (dx, dy) = (end_exact.x_nm - mid.x_nm, end_exact.y_nm - mid.y_nm);
    let end_off =
        if dx.abs() >= dy.abs() { pt(end_exact.x_nm + dx.signum(), end_exact.y_nm) } else { pt(end_exact.x_nm, end_exact.y_nm + dy.signum()) };

    // 1 nm off-circle arc bridging pad_a and pad_b: reversing start/end changes the derived radius
    // and must trigger `affected_short` rather than hitting the unchanged-geometry fast path.
    let off_arc =
        ArcTrack { id: Uuid::from_u128(0xa402), layer, width_nm: 250_000, center: mid, start: pa, end: end_off, direction: Direction::Clockwise };
    let off_reversed = ArcTrack { start: off_arc.end, end: off_arc.start, direction: off_arc.direction.flipped(), ..off_arc.clone() };
    assert!(off_arc.validate().is_ok());
    assert!(off_reversed.validate().is_ok());
    assert_ne!(off_arc.radius_squared_nm2().unwrap(), off_reversed.radius_squared_nm2().unwrap());

    let base_project = s.snapshot().unwrap();
    let mut off_project = base_project.clone();
    Arc::make_mut(&mut Arc::make_mut(&mut off_project).board).arcs.push(off_arc);
    s.open_snapshot(off_project);
    let before = s.snapshot().unwrap();
    let err = run(&mut s, SET_ARCS, json!({"board": target.board, "arcs": [off_reversed]})).unwrap_err();
    assert_eq!(err.details()["reason"], "affected_short", "{err:?}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    // Exact-circle counterpart: both endpoints have identical squared radius from `mid`, so
    // reversing endpoints with flipped direction leaves copper geometry unchanged.
    let exact_arc =
        ArcTrack { id: Uuid::from_u128(0xa403), layer, width_nm: 250_000, center: mid, start: pa, end: end_exact, direction: Direction::Clockwise };
    let exact_reversed = ArcTrack { start: exact_arc.end, end: exact_arc.start, direction: exact_arc.direction.flipped(), ..exact_arc.clone() };
    assert_eq!(exact_arc.radius_squared_nm2().unwrap(), exact_reversed.radius_squared_nm2().unwrap());
    let mut exact_project = base_project;
    Arc::make_mut(&mut Arc::make_mut(&mut exact_project).board).arcs.push(exact_arc);
    s.open_snapshot(exact_project);
    run(&mut s, SET_ARCS, json!({"board": target.board, "arcs": [exact_reversed.clone()]})).unwrap();
    assert_eq!(view(&s).arc_tracks(), std::slice::from_ref(&exact_reversed));
}

/// `pcb.preview_relation` and `pcb.apply_relation_preview` admit arc-aware intents (`pcb.move_items`,
/// `pcb.delete_items`, `pcb.cut`) on arc boards while still refusing non-arc-aware intents with
/// `arc_board`, keeping the published preview schema and runtime guard consistent.
#[test]
fn preview_relation_admits_arc_aware_intents_and_refuses_non_arc_intents() {
    use crate::board::relations::commands::{APPLY, PREVIEW};
    use crate::board::relations::tests::{add, origin, pick, run};

    let mut s = crate::board::track::tests::routed_fixture();
    let layer = crate::board::track::tests::copper_layers(&s)[0];
    let target = view(&s).target;
    let fp0_id = format!("footprint-{}", s.project().unwrap().board.footprints()[0].id);
    let fp1_id = format!("footprint-{}", s.project().unwrap().board.footprints()[1].id);
    let fp0 = pick(&mut s, 0, "fp.origin", None);
    let row = add(&mut s, "horizontal", origin(), fp0);

    let arc = ArcTrack {
        id: Uuid::from_u128(0xa501),
        layer,
        width_nm: 250_000,
        center: Point { x_nm: 0, y_nm: 35_000_000 },
        start: Point { x_nm: 5_000_000, y_nm: 35_000_000 },
        end: Point { x_nm: 0, y_nm: 40_000_000 },
        direction: Direction::Clockwise,
    };
    run(&mut s, SET_ARCS, json!({"board": target.board, "arcs": [arc]})).unwrap();
    assert!(s.available(PREVIEW));
    assert!(!s.available(APPLY));

    // Non-arc-aware intents still fail with `arc_board` and create no review token.
    let bad_intent =
        json!({"command": crate::SET_FOOTPRINT_TRANSFORM, "params": {"footprint": fp1_id, "x_nm": 9_000_000, "y_nm": 2_000_000, "rotation": 0}});
    let err = run(&mut s, PREVIEW, json!({"intent": bad_intent})).unwrap_err();
    assert_eq!(err.details()["reason"], "arc_board");
    assert!(!s.available(APPLY));

    // Arc-aware `pcb.move_items` with `items.arcs` previews and applies cleanly on an arc board.
    let move_intent = json!({"command": MOVE_ITEMS, "params": {"board": target.board, "items": {"arcs": [arc.id]}, "dx_nm": 1_000_000, "dy_nm": 0}});
    let move_preview = run(&mut s, PREVIEW, json!({"intent": move_intent})).unwrap()["relation_preview"].clone();
    assert!(s.available(APPLY));
    run(&mut s, APPLY, json!({"token": move_preview["token"], "accept_loss": [], "confirm_remaps": []})).unwrap();
    assert_eq!(view(&s).arc_tracks()[0].center, Point { x_nm: 1_000_000, y_nm: 35_000_000 });
    assert!(!s.available(APPLY));

    // Arc-aware `pcb.cut` of a relation-referenced footprint + arc discloses `would_lose`,
    // and applying with `accept_loss` publishes the deletion and returns a `/14` clipboard.
    let cut_intent = json!({"command": CUT, "params": {"board": target.board, "items": {"footprints": [fp0_id], "arcs": [arc.id]}}});
    let cut_preview = run(&mut s, PREVIEW, json!({"intent": cut_intent})).unwrap()["relation_preview"].clone();
    assert_eq!(cut_preview["disclosure"]["losses"][0]["id"], row);
    let applied = run(&mut s, APPLY, json!({"token": cut_preview["token"], "accept_loss": [row], "confirm_remaps": []})).unwrap();
    let clip: Value = serde_json::from_str(applied["clipboard"].as_str().unwrap()).unwrap();
    assert_eq!(clip["format"], "pcbcraft-clipboard/14");
    assert!(view(&s).arc_tracks().is_empty());
    assert_eq!(s.project().unwrap().board.footprints().len(), 2);
}
