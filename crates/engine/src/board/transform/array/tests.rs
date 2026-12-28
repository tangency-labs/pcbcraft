use super::*;
use crate::{
    ADD_DRAWING, INITIALIZE_BOARD_SETUP, INITIALIZE_UPDATE_BASELINE, PLACE_FOOTPRINT, PLACE_RESISTOR, PLACE_SYMBOL, PREVIEW_UPDATE,
    SET_FOOTPRINT_TRANSFORM, SET_PLACEMENT_ORIGIN,
    persistence::{decode_documents, encode_documents},
    schematic::overlaps::CHECK as CHECK_SYMBOL_OVERLAPS,
};
use std::sync::Arc;

const MM: i64 = 1_000_000;

fn run(s: &mut Session, command: &str, mut params: Value) -> Result<Value, CommandError> {
    params["expected_revision"] = json!(s.revision());
    s.execute(command, &params)
}

/// Place one distinct schematic resistor and linked footprint per board position.
fn board_with_resistors(positions: &[(i64, i64)]) -> (Session, Vec<String>) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    run(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers": 2})).unwrap();
    for (index, &(x_nm, y_nm)) in positions.iter().enumerate() {
        run(&mut s, PLACE_RESISTOR, json!({"x_nm": index as i64 * 25_400_000, "y_nm": 0})).unwrap();
        let symbol = s.project().unwrap().symbols().last().unwrap().id();
        run(
            &mut s,
            PLACE_FOOTPRINT,
            json!({"symbol": symbol, "definition": "resistor-0402", "mapping": {"1": "1", "2": "2"}, "x_nm": x_nm, "y_nm": y_nm}),
        )
        .unwrap();
    }
    let ids = s.project().unwrap().board.footprints.iter().map(|f| format!("footprint-{}", f.id)).collect();
    (s, ids)
}

/// Override the base request with the fields in a test case.
fn with(mut base: Value, extra: Value) -> Value {
    for (k, v) in extra.as_object().unwrap() {
        base[k] = v.clone();
    }
    base
}

/// Core proof test: one unlocked footprint, a 2 x 3 array at 5.08 mm x 2.54 mm from a chosen
/// anchor, adds 5 footprints at exact 1 nm positions, each with a new stable identity and its own
/// schematic counterpart; dry_run matches apply without editing; one undo removes all five;
/// save and reopen keep all six identically with no new stored fields.
#[test]
fn proof_grid_2x3_exact_positions_identities_counterparts_undo_and_save_reopen() {
    let (mut s, ids) = board_with_resistors(&[(10 * MM, 20 * MM)]);
    let source_id = ids[0].clone();
    let source_component = s.project().unwrap().board.footprints[0].component;
    let before_docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let before_rev = s.revision();

    let params = json!({
        "footprints": [source_id],
        "kind": "grid",
        "rows": 2,
        "columns": 3,
        "column_pitch_nm": 5_080_000,
        "row_pitch_nm": 2_540_000,
        "anchor": "top_left",
    });

    // Dry run returns the full change without editing the project.
    let preview = run(&mut s, PLACE_FOOTPRINT_ARRAY, with(params.clone(), json!({"dry_run": true}))).unwrap();
    assert_eq!(preview["dry_run"], json!(true));
    assert_eq!(preview["revision"], json!(before_rev));
    assert_eq!(s.revision(), before_rev);
    assert_eq!(s.project().unwrap().board.footprints.len(), 1);
    assert_eq!(s.project().unwrap().components.len(), 1);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_docs);

    // Apply matches preview identically and adds 5 footprints in one undo step.
    let applied = run(&mut s, PLACE_FOOTPRINT_ARRAY, params).unwrap();
    assert_eq!(applied["placement"], preview["placement"]);
    assert_eq!(applied["courtyard_overlaps"], preview["courtyard_overlaps"]);
    assert!(s.revision() > before_rev);
    assert_eq!(applied["placement"]["added_count"], json!(5));

    let expected_positions =
        [(15_080_000, 20_000_000), (20_160_000, 20_000_000), (10_000_000, 22_540_000), (15_080_000, 22_540_000), (20_160_000, 22_540_000)];

    let project = s.project().unwrap();
    assert_eq!(project.board.footprints.len(), 6);
    assert_eq!(project.components.len(), 6);
    assert_eq!(project.symbols().len(), 6);

    let mut seen_fp_ids = BTreeSet::new();
    let mut seen_comp_ids = BTreeSet::new();
    let mut seen_refs = BTreeSet::new();
    seen_fp_ids.insert(project.board.footprints[0].id);
    seen_comp_ids.insert(source_component);
    seen_refs.insert(project.components[&source_component].reference().to_owned());

    let copies = applied["placement"]["footprints"].as_array().unwrap();
    assert_eq!(copies.len(), 5);
    for (index, (copy_json, &(ex, ey))) in copies.iter().zip(&expected_positions).enumerate() {
        assert_eq!(copy_json["x_nm"], json!(ex), "copy {index} x");
        assert_eq!(copy_json["y_nm"], json!(ey), "copy {index} y");
        assert_eq!(copy_json["rotation"], json!(0));
        assert_eq!(copy_json["side"], json!("front"));

        let fp_num = parse_id(copy_json["footprint"].as_str().unwrap(), "footprint-").unwrap();
        let fp = project.board.placement(fp_num).unwrap();
        assert_eq!((fp.x_nm, fp.y_nm), (ex, ey));
        assert!(seen_fp_ids.insert(fp.id), "duplicate footprint id");
        assert_ne!(fp.component, source_component, "copy must not claim source schematic component");
        assert!(seen_comp_ids.insert(fp.component), "duplicate component id");
        assert_eq!(format!("component-{}", fp.component), copy_json["component"].as_str().unwrap());

        let part = project.components.get(&fp.component).expect("schematic component exists");
        assert_eq!(part.reference(), copy_json["reference"].as_str().unwrap());
        assert!(seen_refs.insert(part.reference().to_owned()), "duplicate reference");
        assert!(project.symbols().iter().any(|sym| sym.component == fp.component), "schematic symbol counterpart exists");
        assert_eq!(project.board.by_component.get(&fp.component).map(|&idx| project.board.footprints[idx].id), Some(fp.id));
    }
    assert_eq!(seen_refs, ["R1", "R2", "R3", "R4", "R5", "R6"].into_iter().map(String::from).collect());

    // Save and reopen keep all 6 footprints and counterparts identically.
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.board.footprints.len(), 6);
    assert_eq!(reopened.components.len(), 6);
    assert_eq!(reopened.symbols().len(), 6);
    for (orig, loaded) in project.board.footprints.iter().zip(&reopened.board.footprints) {
        assert_eq!(
            (orig.id, orig.component, orig.x_nm, orig.y_nm, orig.rotation, orig.bottom),
            (loaded.id, loaded.component, loaded.x_nm, loaded.y_nm, loaded.rotation, loaded.bottom)
        );
    }

    // One undo removes all 5 copies and their schematic counterparts (retaining the monotonic ID watermark).
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.project().unwrap().board.footprints.len(), 1);
    assert_eq!(s.project().unwrap().components.len(), 1);
    assert_eq!(s.project().unwrap().symbols().len(), 1);
    let undone_docs = encode_documents(s.snapshot().unwrap()).unwrap();
    for (path, bytes) in &before_docs {
        if path == "project.json" {
            let mut before_proj: Value = serde_json::from_slice(bytes).unwrap();
            let mut undone_proj: Value = serde_json::from_slice(&undone_docs[path]).unwrap();
            assert!(undone_proj["numeric_id_high_water"].as_u64() >= before_proj["numeric_id_high_water"].as_u64());
            before_proj["numeric_id_high_water"] = json!(0);
            undone_proj["numeric_id_high_water"] = json!(0);
            assert_eq!(undone_proj, before_proj);
        } else {
            assert_eq!(&undone_docs[path], bytes, "undone document {path} must match pre-array bytes");
        }
    }

    // One redo restores all 5 copies identically.
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(s.project().unwrap().board.footprints.len(), 6);
    assert_eq!(s.project().unwrap().components.len(), 6);
}

/// The first copy must clear all drawn lines, including the blank line's pitch and rotated lettering.
#[test]
fn schematic_copies_clear_multiline_notes() {
    for (rotation, align) in [(0, "start"), (90, "end"), (180, "middle"), (270, "start")] {
        let (mut s, ids) = board_with_resistors(&[(10 * MM, 10 * MM)]);
        run(
            &mut s,
            "schematic.place_text",
            json!({"text":"Long note\n\nLast line", "x_nm":0, "y_nm":50_800_000, "height_nm":10 * MM, "rotation":rotation, "align":align}),
        )
        .unwrap();
        let mut bottom = 0;
        for line in s.project().unwrap().texts()[0].graphics() {
            for point in line.paths().into_iter().flatten() {
                bottom = bottom.max(point.y_nm + (line.stroke_nm + 1) / 2);
            }
        }
        run(&mut s, PLACE_FOOTPRINT_ARRAY, json!({"footprints":ids,"kind":"grid","rows":1,"columns":2,"column_pitch_nm":5 * MM})).unwrap();
        let copy = &s.project().unwrap().symbols()[1];
        assert!(copy.position.y_nm >= bottom + 12_700_000, "{rotation} {align}");
    }
}

/// Check all four anchor directions and preserve a wired selection as a unit.
#[test]
fn grid_anchors_and_multi_footprint_wired_selection() {
    for (anchor, expected) in [
        ("top_left", (15_080_000, 22_540_000)),
        ("top_right", (4_920_000, 22_540_000)),
        ("bottom_left", (15_080_000, 17_460_000)),
        ("bottom_right", (4_920_000, 17_460_000)),
    ] {
        let (mut s, ids) = board_with_resistors(&[(10 * MM, 20 * MM)]);
        let reply = run(
            &mut s,
            PLACE_FOOTPRINT_ARRAY,
            json!({
                "footprints": [ids[0]],
                "kind": "grid",
                "rows": 2,
                "columns": 2,
                "column_pitch_nm": 5_080_000,
                "row_pitch_nm": 2_540_000,
                "anchor": anchor,
            }),
        )
        .unwrap();
        let last = reply["placement"]["footprints"].as_array().unwrap().last().unwrap();
        assert_eq!((last["x_nm"].as_i64().unwrap(), last["y_nm"].as_i64().unwrap()), expected, "anchor {anchor}");
    }

    // Multi-footprint wired selection keeps relative board spacing and copies internal wire.
    let (mut s, ids) = board_with_resistors(&[(0, 0), (5 * MM, 0)]);
    let syms: Vec<String> = s.project().unwrap().symbols().iter().map(|sym| sym.id()).collect();
    run(&mut s, "schematic.connect_pins", json!({"from": {"symbol": syms[0], "terminal": "1"}, "to": {"symbol": syms[1], "terminal": "1"}})).unwrap();
    assert_eq!(s.project().unwrap().wires().len(), 1);
    let params = json!({
        "footprints": ids,
        "kind": "grid",
        "rows": 1,
        "columns": 2,
        "column_pitch_nm": 20 * MM,
    });
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let preview = run(&mut s, PLACE_FOOTPRINT_ARRAY, with(params.clone(), json!({"dry_run": true}))).unwrap();
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    let reply = run(&mut s, PLACE_FOOTPRINT_ARRAY, params).unwrap();
    assert_eq!(preview["placement"], reply["placement"]);
    let project = s.project().unwrap();
    let schematic = project.inspect_schematic();
    assert_eq!(project.symbols().len(), 4);
    assert_eq!(
        preview["placement"]["schematic_additions"],
        json!([{
            "sheet": project.sheet_id,
            "symbols": &schematic["symbols"].as_array().unwrap()[2..],
            "wires": &schematic["wires"].as_array().unwrap()[1..],
            "junctions": [],
            "net_labels": [],
        }])
    );
    assert_eq!(reply["placement"]["added_count"], json!(2));
    assert_eq!(s.project().unwrap().board.footprints.len(), 4);
    assert_eq!(s.project().unwrap().wires().len(), 2);
    let copies = reply["placement"]["footprints"].as_array().unwrap();
    assert_eq!((&copies[0]["x_nm"], &copies[0]["y_nm"]), (&json!(20 * MM), &json!(0)));
    assert_eq!((&copies[1]["x_nm"], &copies[1]["y_nm"]), (&json!(25 * MM), &json!(0)));
}

/// Check the six-slot spread, fixed orientation and a specified clockwise step.
#[test]
fn circular_array_of_six_with_and_without_rotation_and_explicit_step() {
    // Even 6-copy circular array around (10 mm, 10 mm) with source at (20 mm, 10 mm), rotate_copies: true.
    let (mut s, ids) = board_with_resistors(&[(20 * MM, 10 * MM)]);
    let reply = run(
        &mut s,
        PLACE_FOOTPRINT_ARRAY,
        json!({
            "footprints": [ids[0]],
            "kind": "circular",
            "count": 6,
            "center": {"x_nm": 10 * MM, "y_nm": 10 * MM},
            "rotate_copies": true,
        }),
    )
    .unwrap();
    assert_eq!(reply["placement"]["added_count"], json!(5));
    let copies = reply["placement"]["footprints"].as_array().unwrap();
    let expected =
        [(15_000_000, 1_339_746, 60), (5_000_000, 1_339_746, 120), (0, 10_000_000, 180), (5_000_000, 18_660_254, 240), (15_000_000, 18_660_254, 300)];
    for (copy, &(ex, ey, rot)) in copies.iter().zip(&expected) {
        assert_eq!((copy["x_nm"].as_i64().unwrap(), copy["y_nm"].as_i64().unwrap()), (ex, ey));
        assert_eq!(copy["rotation"], json!(rot));
    }
    assert_eq!(s.project().unwrap().board.footprints.len(), 6);
    assert_eq!(s.project().unwrap().components.len(), 6);

    // Without rotating copies, every copy keeps rotation 0 while sitting at exact circle coordinates.
    let (mut s2, ids2) = board_with_resistors(&[(20 * MM, 10 * MM)]);
    let reply2 = run(
        &mut s2,
        PLACE_FOOTPRINT_ARRAY,
        json!({
            "footprints": [ids2[0]],
            "kind": "circular",
            "count": 6,
            "center": {"x_nm": 10 * MM, "y_nm": 10 * MM},
            "rotate_copies": false,
        }),
    )
    .unwrap();
    for (copy, &(ex, ey, _)) in reply2["placement"]["footprints"].as_array().unwrap().iter().zip(&expected) {
        assert_eq!((copy["x_nm"].as_i64().unwrap(), copy["y_nm"].as_i64().unwrap()), (ex, ey));
        assert_eq!(copy["rotation"], json!(0));
    }

    // Explicit step_mdeg (90 deg) clockwise places copy 1 at (10 mm, 20 mm) with rotation 270.
    let (mut s3, ids3) = board_with_resistors(&[(20 * MM, 10 * MM)]);
    let reply3 = run(
        &mut s3,
        PLACE_FOOTPRINT_ARRAY,
        json!({
            "footprints": [ids3[0]],
            "kind": "circular",
            "count": 3,
            "center": {"x_nm": 10 * MM, "y_nm": 10 * MM},
            "step_mdeg": 90_000,
            "clockwise": true,
            "rotate_copies": true,
        }),
    )
    .unwrap();
    let copies3 = reply3["placement"]["footprints"].as_array().unwrap();
    assert_eq!((&copies3[0]["x_nm"], &copies3[0]["y_nm"], &copies3[0]["rotation"]), (&json!(10 * MM), &json!(20 * MM), &json!(270)));
    assert_eq!((&copies3[1]["x_nm"], &copies3[1]["y_nm"], &copies3[1]["rotation"]), (&json!(0), &json!(10 * MM), &json!(180)));
}

/// A bottom-side source retains its pose when copy rotation is disabled.
#[test]
fn rotated_bottom_side_source_preserves_side_and_rotation() {
    // Grid array preserves back side and 35 deg rotation.
    let (mut s, ids) = board_with_resistors(&[(10 * MM, 10 * MM)]);
    run(&mut s, SET_FOOTPRINT_TRANSFORM, json!({"footprint": ids[0], "x_nm": 10 * MM, "y_nm": 10 * MM, "side": "back", "rotation": 35})).unwrap();
    let reply = run(
        &mut s,
        PLACE_FOOTPRINT_ARRAY,
        json!({
            "footprints": [ids[0]],
            "kind": "grid",
            "rows": 2,
            "columns": 2,
            "column_pitch_nm": 5 * MM,
            "row_pitch_nm": 5 * MM,
        }),
    )
    .unwrap();
    for copy in reply["placement"]["footprints"].as_array().unwrap() {
        assert_eq!(copy["side"], json!("back"));
        assert_eq!(copy["rotation"], json!(35));
    }
    for fp in &s.project().unwrap().board.footprints {
        assert!(fp.bottom);
        assert_eq!(fp.rotation, 35);
    }

    // Circular array of 6 with rotate_copies: true keeps back side and increments rotation mod 360.
    let (mut s2, ids2) = board_with_resistors(&[(20 * MM, 10 * MM)]);
    run(&mut s2, SET_FOOTPRINT_TRANSFORM, json!({"footprint": ids2[0], "x_nm": 20 * MM, "y_nm": 10 * MM, "side": "back", "rotation": 35})).unwrap();
    let reply2 = run(
        &mut s2,
        PLACE_FOOTPRINT_ARRAY,
        json!({
            "footprints": [ids2[0]],
            "kind": "circular",
            "count": 6,
            "center": {"x_nm": 10 * MM, "y_nm": 10 * MM},
            "rotate_copies": true,
        }),
    )
    .unwrap();
    let rotations: Vec<u64> = reply2["placement"]["footprints"].as_array().unwrap().iter().map(|c| c["rotation"].as_u64().unwrap()).collect();
    assert_eq!(rotations, vec![95, 155, 215, 275, 335]);
    assert!(s2.project().unwrap().board.footprints.iter().all(|f| f.bottom));

    // Save/reopen retains back side and rotations.
    let reopened = decode_documents(&encode_documents(s2.snapshot().unwrap()).unwrap()).unwrap();
    assert_eq!(reopened.board.footprints.len(), 6);
    assert!(reopened.board.footprints.iter().all(|f| f.bottom));
}

#[test]
fn nonzero_placement_origin_frame_and_unresolved_origin_refusal() {
    let (mut s, ids) = board_with_resistors(&[(20 * MM, 20 * MM)]);
    let board_id = s.project().unwrap().board_target().unwrap().board.to_string();
    run(&mut s, SET_PLACEMENT_ORIGIN, json!({"board": board_id, "origin": {"kind": "point", "x_nm": 10 * MM, "y_nm": 20 * MM}})).unwrap();

    // center (0, 0) in placement_origin frame resolves to (10 mm, 20 mm) on board.
    let reply = run(
        &mut s,
        PLACE_FOOTPRINT_ARRAY,
        json!({
            "footprints": [ids[0]],
            "kind": "circular",
            "coordinate_frame": "placement_origin",
            "count": 4,
            "center": {"x_nm": 0, "y_nm": 0},
        }),
    )
    .unwrap();
    assert_eq!(reply["placement"]["origin"], json!({"x_nm": 10 * MM, "y_nm": 20 * MM}));
    assert_eq!(reply["placement"]["center"], json!({"x_nm": 10 * MM, "y_nm": 20 * MM}));
    let copies = reply["placement"]["footprints"].as_array().unwrap();
    assert_eq!((&copies[0]["x_nm"], &copies[0]["y_nm"]), (&json!(10 * MM), &json!(10 * MM)));
    assert_eq!((&copies[1]["x_nm"], &copies[1]["y_nm"]), (&json!(0), &json!(20 * MM)));
    assert_eq!((&copies[2]["x_nm"], &copies[2]["y_nm"]), (&json!(10 * MM), &json!(30 * MM)));

    // Outline-lower-left origin with no board outline refuses cleanly without mutating.
    run(&mut s, SET_PLACEMENT_ORIGIN, json!({"board": board_id, "origin": {"kind": "outline_lower_left"}})).unwrap();
    let before = s.revision();
    let err = run(
        &mut s,
        PLACE_FOOTPRINT_ARRAY,
        json!({
            "footprints": [ids[0]],
            "kind": "grid",
            "coordinate_frame": "placement_origin",
            "rows": 1,
            "columns": 2,
            "column_pitch_nm": 5 * MM,
        }),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("Board Outline"), "{err}");
    assert_eq!(s.revision(), before);
}

#[test]
fn refusals_name_object_and_leave_board_unchanged() {
    // 1. Single locked footprint and mixed locked/unlocked selection.
    let (mut s, ids) = board_with_resistors(&[(0, 0), (10 * MM, 0)]);
    let mut locked_project = (*s.snapshot().unwrap()).clone();
    Arc::make_mut(&mut locked_project.board).footprints[1].locked = true;
    s.open_snapshot(Arc::new(locked_project));
    let before_docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let before_rev = s.revision();

    let err_single =
        run(&mut s, PLACE_FOOTPRINT_ARRAY, json!({"footprints": [ids[1]], "kind": "grid", "rows": 1, "columns": 2, "column_pitch_nm": 5 * MM}))
            .unwrap_err()
            .to_string();
    assert!(err_single.contains(&ids[1]) && err_single.contains("R2"), "{err_single}");
    assert_eq!(s.revision(), before_rev);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_docs);

    let err_mixed = run(
        &mut s,
        PLACE_FOOTPRINT_ARRAY,
        json!({"footprints": [&ids[0], &ids[1]], "kind": "grid", "rows": 1, "columns": 2, "column_pitch_nm": 5 * MM}),
    )
    .unwrap_err()
    .to_string();
    assert!(err_mixed.contains(&ids[1]) && err_mixed.contains("R2"), "{err_mixed}");
    assert_eq!(s.revision(), before_rev);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_docs);

    // 2. Stale revision leaves board unchanged.
    let stale = s.execute(
        PLACE_FOOTPRINT_ARRAY,
        &json!({
            "footprints": [ids[0]],
            "kind": "grid",
            "rows": 1,
            "columns": 2,
            "column_pitch_nm": 5 * MM,
            "expected_revision": before_rev + 1,
        }),
    );
    assert!(matches!(stale, Err(CommandError::StaleRevision { .. })), "{stale:?}");
    assert_eq!(s.revision(), before_rev);

    // 3. Copy outside board coordinate range names the source footprint and slot.
    run(&mut s, SET_FOOTPRINT_TRANSFORM, json!({"footprint": ids[0], "x_nm": MAX_CENTER_NM - 2 * MM, "y_nm": 0, "rotation": 0})).unwrap();
    let rev_bounds = s.revision();
    let err_bounds =
        run(&mut s, PLACE_FOOTPRINT_ARRAY, json!({"footprints": [ids[0]], "kind": "grid", "rows": 1, "columns": 2, "column_pitch_nm": 5 * MM}))
            .unwrap_err()
            .to_string();
    assert!(err_bounds.contains(&ids[0]) && err_bounds.contains("R1"), "{err_bounds}");
    assert_eq!(s.revision(), rev_bounds);

    // 4. Copy outside closed Board Outline names the source footprint and leaves board unchanged.
    let (mut s_out, ids_out) = board_with_resistors(&[(25 * MM, 15 * MM)]);
    let outline_layer = s_out
        .project()
        .unwrap()
        .boards()
        .next()
        .unwrap()
        .layers()
        .into_iter()
        .find(|l| l.purpose == crate::board::setup::LayerPurpose::Outline)
        .unwrap()
        .id
        .to_string();
    run(
        &mut s_out,
        ADD_DRAWING,
        json!({
            "layer": outline_layer,
            "closed": true,
            "points": [
                {"x_nm": 0, "y_nm": 0},
                {"x_nm": 30 * MM, "y_nm": 0},
                {"x_nm": 30 * MM, "y_nm": 30 * MM},
                {"x_nm": 0, "y_nm": 30 * MM},
            ]
        }),
    )
    .unwrap();
    let before_outline_rev = s_out.revision();
    let before_outline_docs = encode_documents(s_out.snapshot().unwrap()).unwrap();
    let err_outline = run(
        &mut s_out,
        PLACE_FOOTPRINT_ARRAY,
        json!({"footprints": [ids_out[0]], "kind": "grid", "rows": 1, "columns": 2, "column_pitch_nm": 10 * MM}),
    )
    .unwrap_err()
    .to_string();
    assert!(err_outline.contains(&ids_out[0]) && err_outline.contains("R1"), "{err_outline}");
    assert_eq!(s_out.revision(), before_outline_rev);
    assert_eq!(encode_documents(s_out.snapshot().unwrap()).unwrap(), before_outline_docs);

    // Going inward (-10 mm) stays inside the closed outline and succeeds.
    run(&mut s_out, PLACE_FOOTPRINT_ARRAY, json!({"footprints": [ids_out[0]], "kind": "grid", "rows": 1, "columns": 2, "column_pitch_nm": -10 * MM}))
        .unwrap();
    assert_eq!(s_out.project().unwrap().board.footprints.len(), 2);

    // Multi-copy array where earlier copies fit inside the outline and a later copy leaves it
    // refuses naming the source footprint and exact slot, leaving the board unchanged.
    let before_multi_rev = s_out.revision();
    let before_multi_docs = encode_documents(s_out.snapshot().unwrap()).unwrap();
    let err_multi = run(
        &mut s_out,
        PLACE_FOOTPRINT_ARRAY,
        json!({
            "footprints": [ids_out[0]],
            "kind": "grid",
            "rows": 2,
            "columns": 2,
            "column_pitch_nm": -5 * MM,
            "row_pitch_nm": 20 * MM,
        }),
    )
    .unwrap_err()
    .to_string();
    assert!(err_multi.contains(&ids_out[0]) && err_multi.contains("R1") && err_multi.contains("row 1, column 0"), "{err_multi}");
    assert_eq!(s_out.revision(), before_multi_rev);
    assert_eq!(encode_documents(s_out.snapshot().unwrap()).unwrap(), before_multi_docs);

    // 5. Circular center coinciding with source footprint names the footprint.
    let err_center = run(
        &mut s_out,
        PLACE_FOOTPRINT_ARRAY,
        json!({"footprints": [ids_out[0]], "kind": "circular", "count": 4, "center": {"x_nm": 25 * MM, "y_nm": 15 * MM}}),
    )
    .unwrap_err()
    .to_string();
    assert!(err_center.contains(&ids_out[0]) && err_center.contains("R1"), "{err_center}");

    // 6. Invalid / cross-mode parameters are refused cleanly.
    let mut bad = |params: Value| assert!(run(&mut s_out, PLACE_FOOTPRINT_ARRAY, params).is_err());
    bad(json!({"footprints": [ids_out[0]], "kind": "grid", "rows": 1, "columns": 1}));
    bad(json!({"footprints": [ids_out[0]], "kind": "grid", "rows": 2, "columns": 1, "row_pitch_nm": 0}));
    bad(json!({"footprints": [ids_out[0]], "kind": "grid", "rows": 2, "columns": 1, "row_pitch_nm": 5 * MM, "count": 4}));
    bad(json!({"footprints": [ids_out[0]], "kind": "circular", "count": 4, "center": {"x_nm": 10 * MM, "y_nm": 10 * MM}, "step_mdeg": 150_000}));
}

#[test]
fn accepted_board_baseline_and_execute_without_inspection() {
    let (mut s, ids) = board_with_resistors(&[(10 * MM, 10 * MM)]);
    run(&mut s, INITIALIZE_UPDATE_BASELINE, json!({})).unwrap();

    let params = json!({
        "footprints": [ids[0]],
        "kind": "grid",
        "rows": 2,
        "columns": 2,
        "column_pitch_nm": 5 * MM,
        "row_pitch_nm": 5 * MM,
        "expected_revision": s.revision(),
    });
    let dry = s.execute_without_inspection(PLACE_FOOTPRINT_ARRAY, &with(params.clone(), json!({"dry_run": true}))).unwrap();
    assert_eq!(dry["dry_run"], json!(true));
    assert_eq!(dry["placement"]["added_count"], json!(3));

    let applied = s.execute_without_inspection(PLACE_FOOTPRINT_ARRAY, &params).unwrap();
    assert_eq!(applied["placement"], dry["placement"]);
    assert_eq!(s.project().unwrap().board.footprints.len(), 4);

    // Accepted baseline stays cleanly in sync (no pending PCB update).
    run(&mut s, PREVIEW_UPDATE, json!({})).unwrap();
    assert!(s.cached_board_update().unwrap().changes.is_noop());

    // Undo restores baseline and removes all 3 copies cleanly.
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.project().unwrap().board.footprints.len(), 1);
}

/// Arraying a tall multi-pin symbol (`header-8`) must account for full symbol body drawings and
/// pin positions so copied schematic counterparts neither overlap the source nor short any pins
/// onto the source part or adjacent copies.
#[test]
fn multi_pin_header_array_has_no_schematic_overlaps_or_pin_shorts() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    run(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers": 2})).unwrap();

    let definition = s.libraries().latest_symbol("basic-components", "header-8").unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    run(
        &mut s,
        PLACE_SYMBOL,
        json!({
            "library": "basic-components",
            "definition": "header-8",
            "definition_revision": definition.revision(),
            "definition_digest": digest,
            "x_nm": 0,
            "y_nm": 0,
        }),
    )
    .unwrap();
    let symbol_id = s.project().unwrap().symbols().last().unwrap().id();
    run(
        &mut s,
        PLACE_FOOTPRINT,
        json!({
            "symbol": symbol_id,
            "definition": "header-1x08-254",
            "mapping": {"1":"1","2":"2","3":"3","4":"4","5":"5","6":"6","7":"7","8":"8"},
            "x_nm": 10 * MM,
            "y_nm": 10 * MM,
        }),
    )
    .unwrap();
    let fp_id = format!("footprint-{}", s.project().unwrap().board.footprints[0].id);

    run(
        &mut s,
        PLACE_FOOTPRINT_ARRAY,
        json!({
            "footprints": [fp_id],
            "kind": "grid",
            "rows": 2,
            "columns": 3,
            "column_pitch_nm": 10 * MM,
            "row_pitch_nm": 25 * MM,
            "anchor": "top_left",
        }),
    )
    .unwrap();

    let overlaps = s.execute(CHECK_SYMBOL_OVERLAPS, &json!({})).unwrap();
    assert_eq!(overlaps["overlap_check"]["total_groups"], json!(0), "unexpected schematic overlap: {overlaps}");
    assert_eq!(overlaps["overlap_check"]["total_symbols"], json!(0), "unexpected schematic overlap: {overlaps}");

    let project = s.project().unwrap();
    assert_eq!(project.symbols().len(), 6);
    let mut pin_coords = BTreeSet::new();
    for symbol in project.symbols() {
        for terminal in symbol.terminals() {
            let point = project.terminal_position(terminal).expect("terminal position");
            assert!(
                pin_coords.insert((point.x_nm, point.y_nm)),
                "pin {terminal:?} at ({}, {}) collided with another symbol pin",
                point.x_nm,
                point.y_nm
            );
        }
    }
    assert_eq!(pin_coords.len(), 48);
    assert!(project.connectivity().nets.is_empty(), "unwired arrayed headers must not short onto any shared net: {:?}", project.connectivity().nets);
}

/// When existing schematic sheet content spans near all four sheet limits so no disjoint region
/// fits within `[-MAX_CENTER_NM, MAX_CENTER_NM]`, array placement must refuse cleanly without
/// dropping copies onto existing center content or mutating the board.
#[test]
fn schematic_sheet_without_non_overlapping_room_refuses_cleanly() {
    let (mut s, ids) = board_with_resistors(&[(10 * MM, 10 * MM)]);
    let edge = 385 * 2_540_000; // 977.9 mm (on grid, leaving 9.4 mm < 12.7 mm margin on every side)
    run(&mut s, PLACE_RESISTOR, json!({"x_nm": -edge, "y_nm": -edge})).unwrap();
    run(&mut s, PLACE_RESISTOR, json!({"x_nm": edge, "y_nm": edge})).unwrap();

    let before_rev = s.revision();
    let before_docs = encode_documents(s.snapshot().unwrap()).unwrap();
    let err = run(
        &mut s,
        PLACE_FOOTPRINT_ARRAY,
        json!({
            "footprints": [ids[0]],
            "kind": "grid",
            "rows": 1,
            "columns": 2,
            "column_pitch_nm": 5 * MM,
        }),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("Not enough room on the schematic sheet"), "{err}");
    assert_eq!(s.revision(), before_rev);
    assert_eq!(s.project().unwrap().board.footprints.len(), 1);
    assert_eq!(s.project().unwrap().symbols().len(), 3);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before_docs);
}
