use super::*;
use crate::{
    EXPORT_FABRICATION, SET_RULES,
    board::{
        drc::tests::outline,
        fabrication::Output,
        track::tests::{copper_layers, route_with_vias, routed_fixture, view},
    },
    persistence::{decode_documents, encode_documents, test_board_path},
};

const MM: i64 = 1_000_000;

/// Set the origin through the same addressed, revision-checked command that GUI and MCP use.
fn set(session: &mut Session, origin: Value) -> Result<u64, CommandError> {
    let board = session.project().unwrap().board_target().unwrap().board;
    session.apply(SET_PLACEMENT_ORIGIN, &json!({"board":board,"expected_revision":session.revision(),"origin":origin}))
}

/// A routed two-layer board with an outline, tracks on both sides and a plated via.
fn board() -> Session {
    let mut s = routed_fixture();
    outline(&mut s);
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let y = 20 * MM;
    route_with_vias(
        &mut s,
        front,
        &[Point { x_nm: 5 * MM, y_nm: y }, Point { x_nm: 7 * MM, y_nm: y }, Point { x_nm: 9 * MM, y_nm: y }],
        &[(1, back)],
    )
    .unwrap();
    s
}

/// Every coordinate pair of a Gerber (integer nm) or Excellon (mm, six decimals, read as
/// integer nanometres) file, in file order, with the rest of each line.
fn coordinates(output: &Output) -> Vec<(i64, i64, String)> {
    let drill = output.name.ends_with(".drl");
    let number = |text: &str| -> i64 { if drill { text.replace('.', "").parse().unwrap() } else { text.parse().unwrap() } };
    output
        .contents
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix('X')?;
            let (x, rest) = rest.split_once('Y')?;
            let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '-' || c == '.')).unwrap_or(rest.len());
            Some((number(x), number(&rest[..end]), rest[end..].to_owned()))
        })
        .collect()
}

/// Moving the origin 10 mm right and 10 mm up (Y up, seen from the top) moves every Gerber and
/// Excellon coordinate by exactly -10.0000 mm on both axes and updates `.SameCoordinates`,
/// changing nothing else. The result names the origin it used.
#[test]
fn moving_the_origin_shifts_every_output_coordinate_exactly() {
    let mut s = board();
    let before = view(&s).fabrication().unwrap();
    assert_eq!(before.origin.source, Source::Builtin);
    assert_eq!(before.origin.anchor, Anchor::BoardZero);
    // Board Y grows down, so a point 10 mm above board zero is at y = -10 mm.
    set(&mut s, json!({"kind":"point","x_nm":10 * MM,"y_nm":-10 * MM})).unwrap();
    let after = view(&s).fabrication().unwrap();
    assert_eq!(before.files.len(), after.files.len());
    let same_coordinates = |output: &Output| -> String {
        if output.name.ends_with(".drl") {
            output
                .contents
                .lines()
                .find_map(|line| line.strip_prefix("; #@! TF.SameCoordinates,"))
                .unwrap_or_else(|| panic!("{}: missing XNC TF.SameCoordinates", output.name))
                .to_owned()
        } else {
            output
                .contents
                .lines()
                .find_map(|line| line.strip_prefix("%TF.SameCoordinates,")?.strip_suffix("*%"))
                .unwrap_or_else(|| panic!("{}: missing TF.SameCoordinates", output.name))
                .to_owned()
        }
    };
    let before_id = same_coordinates(&before.files[0]);
    let after_id = same_coordinates(&after.files[0]);
    assert_ne!(before_id, after_id, "moving the origin must change TF.SameCoordinates");
    let mut checked = 0;
    for (old, new) in before.files.iter().zip(&after.files) {
        assert_eq!(old.name, new.name);
        assert_eq!(same_coordinates(old), before_id, "{}: same export shares one TF.SameCoordinates", old.name);
        assert_eq!(same_coordinates(new), after_id, "{}: same export shares one TF.SameCoordinates", new.name);
        let (old_xy, new_xy) = (coordinates(old), coordinates(new));
        assert_eq!(old_xy.len(), new_xy.len(), "{}", old.name);
        let step = 10 * MM;
        for (a, b) in old_xy.iter().zip(&new_xy) {
            assert_eq!((b.0, b.1, &b.2), (a.0 - step, a.1 - step, &a.2), "{}", old.name);
            checked += 1;
        }
        let strip = |text: &str| {
            text.lines()
                .filter(|line| !line.starts_with('X') && !line.starts_with("%TF.SameCoordinates,") && !line.starts_with("; #@! TF.SameCoordinates,"))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        assert_eq!(strip(&old.contents), strip(&new.contents), "{}: only coordinates and SameCoordinates change", old.name);
    }
    assert!(checked > 20, "the fixture exercises pads, tracks, vias, silk, outline and holes");
    assert!(coordinates(after.files.iter().find(|f| f.name.ends_with("-PTH.drl")).unwrap()).iter().any(|(x, _, _)| *x == -3 * MM));

    let id = s.project().unwrap().board.placement_origin.as_ref().unwrap().id;
    let result = s.execute(EXPORT_FABRICATION, &json!({})).unwrap();
    let origin = &result["fabrication"]["origin"];
    assert_eq!(origin["anchor"], json!({"kind":"point","x_nm":10 * MM,"y_nm":-10 * MM}));
    assert_eq!(origin["source"], json!({"kind":"board","origin":id}));
    assert_eq!(origin["at"], json!({"x_nm":10 * MM,"y_nm":-10 * MM}));
    assert_eq!(origin["axes"], "x_right_y_up");
}

/// Without a saved origin, and with board zero chosen explicitly, the outputs are the same bytes.
#[test]
fn board_zero_keeps_the_existing_output_bytes() {
    let mut s = board();
    let before = view(&s).fabrication_outputs().unwrap();
    set(&mut s, json!({"kind":"board_zero"})).unwrap();
    let explicit = view(&s).fabrication().unwrap();
    assert_eq!(explicit.files, before);
    assert!(matches!(explicit.origin.source, Source::Board { .. }));
    assert_eq!(Frame::BOARD_ZERO.to_output(Point { x_nm: 3, y_nm: 4 }), Point { x_nm: 3, y_nm: -4 });
}

/// The outline corner follows the outline: its lower-left becomes (0, 0) and the board lies in
/// the positive quadrant. Without an outline the origin cannot resolve and export says why.
#[test]
fn outline_lower_left_puts_the_board_in_the_positive_quadrant() {
    let mut s = routed_fixture();
    set(&mut s, json!({"kind":"outline_lower_left"})).unwrap();
    let error = view(&s).placement_origin().unwrap_err();
    assert!(error.contains("Board Outline"), "{error}");
    assert!(s.inspect()["project"]["boards"][0]["placement_origin"]["effective"].is_null());
    outline(&mut s);
    let resolved = view(&s).placement_origin().unwrap();
    assert_eq!(resolved.at, Point { x_nm: -5 * MM, y_nm: 35 * MM });
    let outputs = view(&s).fabrication_outputs().unwrap();
    let profile = &outputs.iter().find(|f| f.name.ends_with("-Outline.gbr")).unwrap().contents;
    let corners: Vec<_> =
        coordinates(outputs.iter().find(|f| f.name.ends_with("-Outline.gbr")).unwrap()).into_iter().map(|(x, y, _)| (x, y)).collect();
    assert!(corners.contains(&(0, 0)) && corners.contains(&(30 * MM, 40 * MM)), "{profile}");
    assert!(corners.iter().all(|(x, y)| *x >= 0 && *y >= 0));
    assert_eq!(s.inspect()["project"]["boards"][0]["placement_origin"]["effective"]["at"], json!({"x_nm":-5 * MM,"y_nm":35 * MM}));
}

/// The command is one undo step that keeps the origin's identity, ignores repeats and resets,
/// and refuses bad anchors, stale revisions and unknown boards without changing anything.
#[test]
fn setting_the_origin_is_addressed_atomic_and_undoable() {
    let mut s = board();
    let original = s.snapshot().unwrap();
    set(&mut s, Value::Null).unwrap();
    assert!(Arc::ptr_eq(&original, &s.snapshot().unwrap()));
    set(&mut s, json!({"kind":"outline_lower_left"})).unwrap();
    let first = s.snapshot().unwrap();
    let id = first.board.placement_origin.as_ref().unwrap().id;
    let revision = s.revision();
    set(&mut s, json!({"kind":"outline_lower_left"})).unwrap();
    assert_eq!(s.revision(), revision);
    for bad in [
        json!({"kind":"point","x_nm":crate::schematic::MAX_CENTER_NM + 1,"y_nm":0}),
        json!({"kind":"point","x_nm":0}),
        json!({"kind":"board_zero","x_nm":0}),
        json!({"kind":"drill"}),
        json!("board_zero"),
    ] {
        assert!(set(&mut s, bad.clone()).is_err(), "{bad}");
        assert!(Arc::ptr_eq(&first, &s.snapshot().unwrap()));
    }
    let mut params = json!({"origin":{"kind":"board_zero"},"expected_revision":revision});
    assert!(s.apply(SET_PLACEMENT_ORIGIN, &params).is_err(), "the board is required");
    params["board"] = json!(Uuid::nil());
    assert!(s.apply(SET_PLACEMENT_ORIGIN, &params).is_err());
    params["board"] = json!(first.board_target().unwrap().board);
    params["expected_revision"] = json!(revision - 1);
    assert!(s.apply(SET_PLACEMENT_ORIGIN, &params).is_err());
    assert!(Arc::ptr_eq(&first, &s.snapshot().unwrap()));
    set(&mut s, json!({"kind":"point","x_nm":MM,"y_nm":MM})).unwrap();
    assert_eq!(s.project().unwrap().board.placement_origin.as_ref().unwrap().id, id);
    s.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&first, &s.snapshot().unwrap());
    set(&mut s, Value::Null).unwrap();
    crate::assert_same_content(&original, &s.snapshot().unwrap());
}

/// Origins and rules round-trip together, and clearing both restores the original bytes.
#[test]
fn origin_format_round_trips_and_reset_restores_previous_bytes() {
    let mut s = board();
    let original = encode_documents(s.snapshot().unwrap()).unwrap();
    set(&mut s, json!({"kind":"point","x_nm":2 * MM,"y_nm":3 * MM})).unwrap();
    let board = s.project().unwrap().board_target().unwrap().board;
    s.apply(SET_RULES, &json!({"board":board,"expected_revision":s.revision(),"rules":crate::board::rules::Values::default()})).unwrap();
    let documents = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = test_board_path(&documents);
    let saved: Value = serde_json::from_slice(&documents[&path]).unwrap();
    assert_eq!(saved["format"], crate::persistence::CURRENT_BOARD_FORMAT);
    assert_eq!(saved["placement_origin"]["anchor"], json!({"kind":"point","x_nm":2 * MM,"y_nm":3 * MM}));
    assert!(saved["rules"].is_object() && saved["vias"].is_array() && saved["tracks"].is_array());
    let reopened = decode_documents(&documents).unwrap();
    assert_eq!(encode_documents(reopened).unwrap(), documents);

    let text = String::from_utf8(documents[&path].clone()).unwrap();
    for (from, to) in [(crate::persistence::CURRENT_BOARD_FORMAT, "pcbcraft-board/19"), ("\"pcbcraft-origin/1\"", "\"pcbcraft-origin/2\"")] {
        let mut altered = documents.clone();
        altered.insert(path.clone(), text.replacen(from, to, 1).into_bytes());
        assert!(decode_documents(&altered).is_err(), "{to}");
    }

    set(&mut s, Value::Null).unwrap();
    s.apply(SET_RULES, &json!({"board":board,"expected_revision":s.revision(),"rules":null})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), original);
    let mut missing = original.clone();
    let text = String::from_utf8(original[&path].clone()).unwrap();
    let format = serde_json::from_str::<Value>(&text).unwrap()["format"].as_str().unwrap().to_owned();
    missing.insert(path, text.replacen(&format, "pcbcraft-board/21", 1).into_bytes());
    assert!(decode_documents(&missing).is_err(), "format 21 requires an origin");
}

/// A placement origin, copper role and finished thickness reopen with every value and
/// re-encode to the same bytes. Historical format 21 accepts the origin and rejects the stack
/// fields. Removing either optional record keeps the current write format.
#[test]
fn stack_format_carries_the_placement_origin() {
    let mut s = board();
    let plain = s.inspect()["project"]["board"]["setup"].clone();
    let mut candidate = plain.clone();
    candidate["stackup"]["strata"][0]["role"] = json!("signal");
    candidate["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    s.apply(crate::SET_BOARD_SETUP, &json!({"setup":candidate,"expected_revision":s.revision()})).unwrap();
    set(&mut s, json!({"kind":"point","x_nm":2 * MM,"y_nm":3 * MM})).unwrap();

    let documents = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = test_board_path(&documents);
    let saved: Value = serde_json::from_slice(&documents[&path]).unwrap();
    assert_eq!(saved["format"], crate::persistence::CURRENT_BOARD_FORMAT);
    assert_eq!(saved["placement_origin"]["anchor"], json!({"kind":"point","x_nm":2 * MM,"y_nm":3 * MM}));
    let reopened = decode_documents(&documents).unwrap();
    assert_eq!(reopened.board_setup(), s.project().unwrap().board_setup());
    assert_eq!(reopened.board_setup().unwrap().stackup().finished_thickness_nm, Some(1_600_000));
    let target = reopened.board_target().unwrap();
    assert_eq!(reopened.board_view(target).unwrap().authored_placement_origin(), view(&s).authored_placement_origin());
    assert_eq!(encode_documents(reopened).unwrap(), documents);

    let text = String::from_utf8(documents[&path].clone()).unwrap();
    let mut altered = documents.clone();
    altered.insert(path.clone(), text.replacen(crate::persistence::CURRENT_BOARD_FORMAT, "pcbcraft-board/21", 1).into_bytes());
    match decode_documents(&altered) {
        Ok(_) => panic!("format 21 opened the stack fields"),
        Err(error) => assert!(error.contains("require board format 23"), "{error}"),
    }

    let format = |s: &Session| {
        let documents = encode_documents(s.snapshot().unwrap()).unwrap();
        serde_json::from_slice::<Value>(&documents[&test_board_path(&documents)]).unwrap()["format"].clone()
    };
    set(&mut s, Value::Null).unwrap();
    assert_eq!(format(&s), crate::persistence::CURRENT_BOARD_FORMAT);
    set(&mut s, json!({"kind":"board_zero"})).unwrap();
    s.apply(crate::SET_BOARD_SETUP, &json!({"setup":plain,"expected_revision":s.revision()})).unwrap();
    assert_eq!(format(&s), crate::persistence::CURRENT_BOARD_FORMAT);
}

/// The last in-range coordinates are accepted on both sides and one step beyond is refused.
#[test]
fn point_origins_accept_the_whole_coordinate_range_and_nothing_beyond() {
    let max = crate::schematic::MAX_CENTER_NM;
    let mut s = board();
    for (x, y) in [(max, max), (-max, -max), (max, -max)] {
        set(&mut s, json!({"kind":"point","x_nm":x,"y_nm":y})).unwrap();
        assert_eq!(view(&s).placement_origin().unwrap().at, Point { x_nm: x, y_nm: y });
    }
    let before = s.snapshot().unwrap();
    for (x, y) in [(-max - 1, 0), (0, -max - 1), (max + 1, 0), (0, max + 1)] {
        assert!(set(&mut s, json!({"kind":"point","x_nm":x,"y_nm":y})).is_err(), "{x} {y}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }
}

/// A saved origin is read as strictly as a request: a nil identity, an out-of-range point and a
/// field its kind does not use are each refused, and the unaltered file still opens.
#[test]
fn saved_origins_refuse_nil_ids_out_of_range_points_and_extra_fields() {
    let max = crate::schematic::MAX_CENTER_NM;
    let mut s = board();
    set(&mut s, json!({"kind":"point","x_nm":2 * MM,"y_nm":3 * MM})).unwrap();
    let id = s.project().unwrap().board.placement_origin.as_ref().unwrap().id;
    let documents = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = test_board_path(&documents);
    let text = String::from_utf8(documents[&path].clone()).unwrap();
    let anchor = format!(r#"{{"kind":"point","x_nm":{},"y_nm":{}}}"#, 2 * MM, 3 * MM);
    assert!(text.contains(&anchor) && text.contains(&id.to_string()));
    assert!(decode_documents(&documents).is_ok());
    for (from, to) in [
        (id.to_string(), Uuid::nil().to_string()),
        (anchor.clone(), format!(r#"{{"kind":"point","x_nm":{},"y_nm":0}}"#, max + 1)),
        (anchor.clone(), r#"{"kind":"board_zero","x_nm":0}"#.to_owned()),
        (anchor.clone(), r#"{"kind":"outline_lower_left","y_nm":0}"#.to_owned()),
    ] {
        let mut altered = documents.clone();
        altered.insert(path.clone(), text.replacen(&from, &to, 1).into_bytes());
        assert!(decode_documents(&altered).is_err(), "{to}");
    }
}

/// Excellon coordinates are exact nanometres, so a hole half a micrometre off the origin writes
/// that offset on both sides of zero and after any whole-millimetre shift, and a hole at the
/// origin writes 0.000000 rather than -0.000000.
#[test]
fn drill_coordinates_are_exact_wherever_the_origin_is() {
    let mut s = routed_fixture();
    outline(&mut s);
    let [front, back] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let (via_x, via_y) = (7 * MM + 2_500, 20 * MM);
    route_with_vias(
        &mut s,
        front,
        &[Point { x_nm: 5 * MM, y_nm: via_y }, Point { x_nm: via_x, y_nm: via_y }, Point { x_nm: 9 * MM, y_nm: via_y }],
        &[(1, back)],
    )
    .unwrap();
    let drill = |s: &Session| view(s).fabrication_outputs().unwrap().into_iter().find(|f| f.name.ends_with("-PTH.drl")).unwrap();
    for (offset, written) in [
        (-2_500, "0.002500"),
        (2_500, "-0.002500"),
        (400, "-0.000400"),
        (-400, "0.000400"),
        (0, "0.000000"),
        (-10 * MM - 2_500, "10.002500"),
        (10 * MM + 2_500, "-10.002500"),
    ] {
        set(&mut s, json!({"kind":"point","x_nm":via_x + offset,"y_nm":via_y})).unwrap();
        let near = drill(&s);
        assert!(near.contents.contains(&format!("\nX{written}Y0.000000\n")), "{offset}: {}", near.contents);
        assert!(!near.contents.contains("-0.000000"));
        set(&mut s, json!({"kind":"point","x_nm":via_x + offset - 10 * MM,"y_nm":via_y + 10 * MM})).unwrap();
        let shifted = drill(&s);
        let (before, after) = (coordinates(&near), coordinates(&shifted));
        assert_eq!(before.len(), after.len());
        for (a, b) in before.iter().zip(&after) {
            assert_eq!((b.0, b.1), (a.0 + 10 * MM, a.1 + 10 * MM), "{offset}");
        }
    }
}

/// Move a footprint through the shared transform command.
fn place(session: &mut Session, footprint: &str, at: Point, rotation: u16, side: &str) {
    let params = json!({"footprint":footprint,"x_nm":at.x_nm,"y_nm":at.y_nm,"rotation":rotation,"side":side,"expected_revision":session.revision()});
    session.apply(crate::SET_FOOTPRINT_TRANSFORM, &params).unwrap();
}

/// Rows of one top and one bottom part at 30 degrees, measured from an origin at board
/// (10 mm, 30 mm), under both bottom-side conventions.
#[test]
fn bottom_part_at_thirty_degrees_follows_each_convention() {
    let mut s = routed_fixture();
    let ids: Vec<_> = view(&s).footprints().map(|f| f.id).collect();
    let (bottom, top) = (&ids[0], &ids[1]);
    place(&mut s, bottom, Point { x_nm: 40 * MM, y_nm: 25 * MM }, 30, "back");
    place(&mut s, top, Point { x_nm: 40 * MM, y_nm: 45 * MM }, 30, "front");
    set(&mut s, json!({"kind":"point","x_nm":10 * MM,"y_nm":30 * MM})).unwrap();
    let frame = view(&s).placement_origin().unwrap().frame();
    let row = |id: &String, convention| {
        let footprint = view(&s).footprints().find(|f| &f.id == id).unwrap();
        frame.place(footprint.position, footprint.rotation, footprint.bottom, convention)
    };
    // Bottom part, seen from the top: X = 40 - 10 = 30 mm; Y up = 30 - 25 = 5 mm; rotation as
    // placed, 30, still counterclockwise from the top (IPC-2581, 3.3.2).
    assert_eq!(row(bottom, BottomSide::ViewedFromTop), Placed { at: Point { x_nm: 30 * MM, y_nm: 5 * MM }, rotation: 30 });
    // Seen from below: X = -(40 - 10) = -30 mm; Y unchanged, 5 mm; rotation 360 - 30 = 330.
    assert_eq!(row(bottom, BottomSide::ViewedFromBottom), Placed { at: Point { x_nm: -30 * MM, y_nm: 5 * MM }, rotation: 330 });
    // Top part under either convention: X = 40 - 10 = 30 mm; Y up = 30 - 45 = -15 mm; rotation 30.
    for convention in [BottomSide::ViewedFromTop, BottomSide::ViewedFromBottom] {
        assert_eq!(row(top, convention), Placed { at: Point { x_nm: 30 * MM, y_nm: -15 * MM }, rotation: 30 });
    }
    assert_eq!(BottomSide::default(), BottomSide::ViewedFromTop);
    assert_eq!(serde_json::to_value(BottomSide::ViewedFromBottom).unwrap(), "viewed_from_bottom");
}

/// Each convention reproduces where the pads really are. Seen from the top, a bottom row is
/// the mirrored footprint turned by its rotation; seen from below (X negated), it is the
/// unmirrored footprint turned by its rotation. Checked on every quarter turn, which is exact.
#[test]
fn each_convention_reproduces_the_bottom_pads() {
    let mut s = routed_fixture();
    let id = view(&s).footprints().next().unwrap().id;
    let at = Point { x_nm: 40 * MM, y_nm: 25 * MM };
    let pads = |s: &Session| {
        let footprint = view(s).footprints().find(|f| f.id == id).unwrap();
        (footprint.position, footprint.rotation, footprint.pads.iter().map(|pad| pad.center).collect::<Vec<_>>())
    };
    place(&mut s, &id, at, 0, "front");
    // Library offsets from the placement point, Y up.
    let local: Vec<_> = pads(&s).2.iter().map(|pad| (pad.x_nm - at.x_nm, at.y_nm - pad.y_nm)).collect();
    assert!(local.iter().any(|(x, y)| (*x, *y) != (0, 0)));
    set(&mut s, json!({"kind":"point","x_nm":10 * MM,"y_nm":30 * MM})).unwrap();
    let frame = view(&s).placement_origin().unwrap().frame();
    let turn = |(x, y): (i64, i64), degrees: u16| match degrees {
        0 => (x, y),
        90 => (-y, x),
        180 => (-x, -y),
        _ => (y, -x),
    };
    for rotation in [0, 90, 180, 270] {
        place(&mut s, &id, at, rotation, "back");
        let (position, turned, board) = pads(&s);
        assert_eq!(turned, rotation);
        let top = frame.place(position, turned, true, BottomSide::ViewedFromTop);
        let below = frame.place(position, turned, true, BottomSide::ViewedFromBottom);
        for (&(x, y), pad) in local.iter().zip(&board) {
            let seen = frame.to_output(*pad);
            let (dx, dy) = turn((-x, y), top.rotation);
            assert_eq!((seen.x_nm, seen.y_nm), (top.at.x_nm + dx, top.at.y_nm + dy), "from the top at {rotation}");
            let (dx, dy) = turn((x, y), below.rotation);
            assert_eq!((-seen.x_nm, seen.y_nm), (below.at.x_nm + dx, below.at.y_nm + dy), "from below at {rotation}");
        }
    }
}

/// Rotations are folded into one turn: 359 is 1 seen from below, and 360 or 750 write the
/// same rows as 0 or 30.
#[test]
fn rotation_is_folded_into_one_turn() {
    let at = Point { x_nm: 40 * MM, y_nm: 25 * MM };
    let frame = Frame::BOARD_ZERO;
    let placed = |rotation, convention| frame.place(at, rotation, true, convention).rotation;
    assert_eq!(placed(359, BottomSide::ViewedFromTop), 359);
    assert_eq!(placed(359, BottomSide::ViewedFromBottom), 1);
    for convention in [BottomSide::ViewedFromTop, BottomSide::ViewedFromBottom] {
        for on_bottom in [false, true] {
            assert_eq!(frame.place(at, 360, on_bottom, convention), frame.place(at, 0, on_bottom, convention));
            assert_eq!(frame.place(at, 750, on_bottom, convention), frame.place(at, 30, on_bottom, convention));
        }
        assert_eq!(placed(0, convention), 0);
    }
}

/// Both convention names read back, and an unknown name is refused because it is not one of the two.
#[test]
fn bottom_side_names_round_trip() {
    for convention in [BottomSide::ViewedFromTop, BottomSide::ViewedFromBottom] {
        let name = serde_json::to_value(convention).unwrap();
        assert_eq!(serde_json::from_value::<BottomSide>(name).unwrap(), convention);
    }
    assert_eq!(serde_json::from_value::<BottomSide>(json!("viewed_from_top")).unwrap(), BottomSide::ViewedFromTop);
    assert_eq!(serde_json::from_value::<BottomSide>(json!("viewed_from_bottom")).unwrap(), BottomSide::ViewedFromBottom);
    let refused = serde_json::from_value::<BottomSide>(json!("viewed_from_below")).unwrap_err().to_string();
    assert!(refused.contains("unknown variant `viewed_from_below`"), "{refused}");
    assert!(refused.contains("`viewed_from_top`") && refused.contains("`viewed_from_bottom`"), "{refused}");
}

/// A synchronized two-layer board with a closed outline and one placed 0402 resistor, ready for
/// fabrication, assembly, assembly drawing and IPC-2581 exports.
fn synced_manufacturing_board() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": s.revision()})).unwrap();
    outline(&mut s);
    s.apply(crate::PLACE_RESISTOR, &json!({"x_nm": 0, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
    let component = s.project().unwrap().components().last().unwrap().id();
    let definition = crate::board::definition::basic_components("resistor-0402").unwrap();
    s.apply(
        crate::ASSIGN_FOOTPRINT,
        &json!({
            "component": component,
            "library": definition.library,
            "definition": definition.id,
            "definition_revision": definition.revision,
            "mapping": {"1": "1", "2": "2"},
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let preview = s.execute(crate::PREVIEW_UPDATE, &json!({"expected_revision": s.revision()})).unwrap()["board_update_preview"].clone();
    s.apply(crate::APPLY_UPDATE, &json!({"plan_token": preview["plan_token"], "expected_revision": s.revision()})).unwrap();
    s.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component": component, "x_nm": 5 * MM, "y_nm": 10 * MM, "expected_revision": s.revision()}))
        .unwrap();
    s
}

/// Proof: placement CSV exported with the placement origin plus assembly drawing exported with the
/// board origin produces exactly one `mixed_origins` finding naming both outputs and both origins;
/// a drawing made from the placement origin (a different file: its printed datum moves) produces
/// none; the check is read-only and deterministic.
#[test]
fn placement_csv_and_assembly_drawing_mixed_and_matching_origins() {
    use base64::Engine as _;
    let mut s = synced_manufacturing_board();
    set(&mut s, json!({"kind": "point", "x_nm": 10 * MM, "y_nm": -5 * MM})).unwrap();
    let expected_placement_origin = OriginRecord::new(OriginKind::PlacementOrigin, Point { x_nm: 10 * MM, y_nm: -5 * MM });

    let mut ro = Session::with_scope(crate::SessionScope::ReadOnly);
    ro.open_snapshot(s.snapshot().unwrap());
    let revision = ro.revision();

    let assembly = ro.execute(crate::EXPORT_ASSEMBLY, &json!({})).unwrap()["assembly"].clone();
    let placement_name = assembly["files"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|file| file["name"].as_str().filter(|name| name.ends_with("-Placement.csv")))
        .unwrap()
        .to_owned();
    let assembly_archive = ro.export_assembly_archive(&json!({})).unwrap();
    let assembly_manifest = crate::board::fabrication::read_manifest_from_zip(assembly_archive.bytes()).unwrap();
    assert_eq!(assembly_manifest.origin_record, Some(expected_placement_origin));
    assert_eq!(assembly["manifest"]["origin_record"], json!(expected_placement_origin));

    let drawing_board = ro.execute(crate::board::assembly::drawing::EXPORT_ASSEMBLY_DRAWING, &json!({"origin": "board_origin"})).unwrap();
    let drawing_name = drawing_board["file"]["name"].as_str().unwrap().to_owned();
    let board_datum = OriginRecord::board_origin().with_bottom(BottomSide::ViewedFromBottom);
    assert_eq!(drawing_board["origin"], json!(board_datum));

    // Check package (assembly ZIP) + separately exported assembly drawing PDF: exactly one finding.
    let package_b64 = base64::engine::general_purpose::STANDARD.encode(assembly_archive.bytes());
    let mixed = ro
        .execute(
            CHECK_OUTPUT_ORIGINS,
            &json!({
                "package": package_b64,
                "package_name": "assembly.zip",
                "outputs": [{"name": drawing_name, "origin": drawing_board["origin"]}],
            }),
        )
        .unwrap();
    assert_eq!(mixed["revision"], revision);
    let findings = mixed["origin_check"]["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{mixed}");
    assert_eq!(findings[0]["code"], MIXED_ORIGINS_CODE);
    assert_eq!(findings[0]["outputs"], json!([drawing_name, format!("assembly.zip/{placement_name}")]));
    assert_eq!(findings[0]["origins"], json!([board_datum, expected_placement_origin]));
    let message = findings[0]["message"].as_str().unwrap();
    assert!(message.contains(&placement_name) && message.contains(&drawing_name), "{message}");
    assert!(message.contains("placement_origin") && message.contains("board_origin"), "{message}");

    // Same origin across placement CSV and assembly drawing: zero findings. The default drawing
    // is made from the placement origin, like the default placement file, and its PDF differs
    // from the board-origin drawing because each prints its own datum.
    let drawing_placement = ro.execute(crate::board::assembly::drawing::EXPORT_ASSEMBLY_DRAWING, &json!({})).unwrap();
    assert_eq!(drawing_placement["origin"], json!(expected_placement_origin.with_bottom(BottomSide::ViewedFromBottom)));
    assert_ne!(drawing_placement["file"]["contents"], drawing_board["file"]["contents"]);
    let matched = ro
        .execute(
            CHECK_OUTPUT_ORIGINS,
            &json!({
                "package": package_b64,
                "package_name": "assembly.zip",
                "outputs": [{"name": drawing_name, "origin": drawing_placement["origin"]}],
            }),
        )
        .unwrap();
    assert_eq!(matched["origin_check"]["findings"], json!([]));
    assert_eq!(ro.revision(), revision);
}

/// Every manufacturing output records its origin, round-trips in ZIP manifests and review::Package,
/// and reproduces deterministic bytes.
#[test]
fn all_manufacturing_outputs_record_origin_round_trip_and_stay_deterministic() {
    use base64::Engine as _;
    let mut s = synced_manufacturing_board();
    set(&mut s, json!({"kind": "outline_lower_left"})).unwrap();
    let expected = OriginRecord::new(OriginKind::PlacementOrigin, Point { x_nm: -5 * MM, y_nm: 35 * MM });

    // Fabrication ZIP + manifest round-trip + review::Package + deterministic bytes.
    let fab_report = s.execute(EXPORT_FABRICATION, &json!({})).unwrap()["fabrication"].clone();
    assert_eq!(fab_report["manifest"]["origin_record"], json!(expected));
    let fab_zip_1 = s.export_fabrication_archive(&json!({})).unwrap();
    let fab_zip_2 = s.export_fabrication_archive(&json!({})).unwrap();
    assert_eq!(fab_zip_1.bytes(), fab_zip_2.bytes());
    let parsed_fab_manifest = crate::board::fabrication::read_manifest_from_zip(fab_zip_1.bytes()).unwrap();
    assert_eq!(parsed_fab_manifest.origin_record, Some(expected));
    let reviewed = crate::board::fabrication::review::Package::read(fab_zip_1.bytes()).unwrap();
    assert_eq!(reviewed.origin_record, Some(expected));

    // Assembly ZIP + manifest round-trip + deterministic bytes.
    let asm_zip_1 = s.export_assembly_archive(&json!({})).unwrap();
    let asm_zip_2 = s.export_assembly_archive(&json!({})).unwrap();
    assert_eq!(asm_zip_1.bytes(), asm_zip_2.bytes());
    assert_eq!(crate::board::fabrication::read_manifest_from_zip(asm_zip_1.bytes()).unwrap().origin_record, Some(expected));

    // Assembly drawing PDF + deterministic bytes.
    let draw_1 = s.execute(crate::board::assembly::drawing::EXPORT_ASSEMBLY_DRAWING, &json!({"origin": "placement_origin"})).unwrap();
    let draw_2 = s.execute(crate::board::assembly::drawing::EXPORT_ASSEMBLY_DRAWING, &json!({"origin": "placement_origin"})).unwrap();
    assert_eq!(draw_1, draw_2);
    assert_eq!(draw_1["origin"], json!(expected.with_bottom(BottomSide::ViewedFromBottom)));

    // IPC-2581 XML + deterministic bytes.
    let ipc_1 = s.execute(crate::board::fabrication::ipc2581::EXPORT_IPC2581, &json!({})).unwrap()["ipc2581"].clone();
    let ipc_2 = s.execute(crate::board::fabrication::ipc2581::EXPORT_IPC2581, &json!({})).unwrap()["ipc2581"].clone();
    assert_eq!(ipc_1, ipc_2);
    assert_eq!(ipc_1["origin"], json!(expected));

    // All four outputs together share one origin -> zero findings.
    let fab_b64 = base64::engine::general_purpose::STANDARD.encode(fab_zip_1.bytes());
    let report = s
        .execute(
            CHECK_OUTPUT_ORIGINS,
            &json!({
                "package": fab_b64,
                "package_name": "fabrication.zip",
                "outputs": [
                    {"name": "assembly.zip", "origin": expected},
                    {"name": draw_1["file"]["name"], "origin": draw_1["origin"]},
                    {"name": ipc_1["files"][0]["name"], "origin": ipc_1["origin"]},
                ],
            }),
        )
        .unwrap();
    assert_eq!(report["origin_check"]["outputs"].as_array().unwrap().len(), parsed_fab_manifest.files.len() + 3);
    assert_eq!(report["origin_check"]["findings"], json!([]));
}

/// Saved output recipes participate in `pcb.check_output_origins` and carry `origin_record` in their
/// ZIP manifests. Reopening retains the selected recipe and its physical frame.
#[test]
fn saved_recipe_origin_check_and_refusals() {
    use base64::Engine as _;
    const RECIPE: Uuid = Uuid::from_u128(0x5050);
    let mut s = synced_manufacturing_board();
    set(&mut s, json!({"kind": "point", "x_nm": 2 * MM, "y_nm": 4 * MM})).unwrap();
    let board_id = view(&s).target.board;
    let outline_layer = view(&s).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    let content = json!({
        "board": board_id,
        "name": "Fab Recipe",
        "units": "mm",
        "file_stem": "fab",
        "gerber_layers": [outline_layer],
        "drill": false,
        "test_netlist": true,
        "origin": {"kind": "board_zero"}
    });
    s.apply(crate::SET_OUTPUT_RECIPE, &json!({"recipe": RECIPE, "expected_revision": s.revision(), "content": content})).unwrap();

    // Recipe archive manifest round-trips its board_origin record.
    let recipe_zip = s.export_fabrication_archive(&json!({"recipe": RECIPE})).unwrap();
    let recipe_manifest = crate::board::fabrication::read_manifest_from_zip(recipe_zip.bytes()).unwrap();
    assert_eq!(recipe_manifest.origin_record, Some(OriginRecord::board_origin()));
    let netlist = OriginRecord { units: Some(Units::TenThousandthInch), ..OriginRecord::board_origin() };
    assert_eq!(recipe_manifest.test_netlist_origin, Some(netlist));
    // Separate exports can have different Gerber creation times. Compare the physical frame here.
    let repeated = s.export_fabrication_archive(&json!({"recipe": RECIPE})).unwrap();
    let manifest = crate::board::fabrication::read_manifest_from_zip(repeated.bytes()).unwrap();
    assert_eq!(manifest.origin_record, recipe_manifest.origin_record);
    assert_eq!(manifest.test_netlist_origin, recipe_manifest.test_netlist_origin);
    let check_zip = |s: &mut Session, bytes: &[u8]| {
        let package = base64::engine::general_purpose::STANDARD.encode(bytes);
        s.execute(CHECK_OUTPUT_ORIGINS, &json!({"package":package})).unwrap()["origin_check"].clone()
    };
    let checked = check_zip(&mut s, recipe_zip.bytes());
    assert_eq!(checked["status"], "aligned");
    let members = checked["outputs"].as_array().unwrap();
    assert_eq!(members.len(), 2);
    for member in members {
        if member["name"] == "package/fab-Netlist.d356" {
            assert_eq!(member["origin"], json!(netlist));
            assert_eq!(member["origin"]["units"], "ten_thousandth_inch");
        } else {
            assert_eq!(member["origin"], json!(OriginRecord::board_origin()));
        }
    }
    let mut legacy = recipe_manifest;
    legacy.test_netlist_origin = None;
    let files = s.export_fabrication(&json!({"recipe": RECIPE})).unwrap();
    let legacy_zip = crate::board::fabrication::Archive::with_manifest(&files, &legacy).unwrap();
    let unknown = check_zip(&mut s, legacy_zip.bytes());
    assert_eq!(unknown["status"], "unverified");
    assert_eq!(unknown["unverified"], json!(["package/fab-Netlist.d356"]));

    // Comparing the saved recipe (board_origin) against an assembly package (placement_origin) flags 1 pair.
    let asm_zip = s.export_assembly_archive(&json!({})).unwrap();
    let asm_b64 = base64::engine::general_purpose::STANDARD.encode(asm_zip.bytes());
    let reply = s.execute(CHECK_OUTPUT_ORIGINS, &json!({"package": asm_b64, "package_name": "assembly.zip", "recipe": RECIPE})).unwrap();
    let findings = reply["origin_check"]["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["outputs"][0], "Fab Recipe");
    assert!(findings[0]["outputs"][1].as_str().unwrap().ends_with("-Placement.csv"));
    assert_eq!(findings[0]["offset"], json!({"x_nm": -2 * MM,"y_nm":4 * MM}));
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    let again = reopened.execute(CHECK_OUTPUT_ORIGINS, &json!({"package": asm_b64,"package_name":"assembly.zip","recipe":RECIPE})).unwrap();
    assert_eq!(reply["origin_check"], again["origin_check"]);

    // A saved selection that fabrication cannot generate must not be assumed to use mm.
    let mut unsupported = content;
    unsupported["units"] = json!("in");
    s.apply(crate::SET_OUTPUT_RECIPE, &json!({"recipe":RECIPE,"expected_revision":s.revision(),"content":unsupported})).unwrap();
    let unknown = s.execute(CHECK_OUTPUT_ORIGINS, &json!({"recipe":RECIPE})).unwrap();
    assert_eq!(unknown["origin_check"]["status"], "unverified");
    assert_eq!(unknown["origin_check"]["unverified"], json!(["Fab Recipe"]));

    // Malformed requests are refused cleanly.
    assert!(matches!(s.execute(CHECK_OUTPUT_ORIGINS, &json!({})), Err(CommandError::InvalidParams(_))));
    assert!(matches!(s.execute(CHECK_OUTPUT_ORIGINS, &json!({"package_name": "orphan.zip", "recipe": RECIPE})), Err(CommandError::InvalidParams(_))));
    let bare_zip = crate::board::fabrication::Archive::new(&[Output { name: "a.txt".into(), contents: "x".into() }]).unwrap();
    let bare_b64 = base64::engine::general_purpose::STANDARD.encode(bare_zip.bytes());
    let reply = s.execute(CHECK_OUTPUT_ORIGINS, &json!({"package": bare_b64})).unwrap();
    assert_eq!(reply["origin_check"]["status"], "unverified");
    assert_eq!(reply["origin_check"]["unverified"], json!(["package/a.txt"]));
}

/// Equivalent physical frames across units, axes and bottom-side views align without warning,
/// a shifted placement file against several aligned layers emits one grouped warning with its
/// signed offset, and omitting any required origin field marks that output unverified.
#[test]
fn independent_frames_normalize_units_and_bottom_view_and_group_a_shift() {
    let mut s = synced_manufacturing_board();
    let base = OriginRecord::new(OriginKind::Absolute, Point { x_nm: 25_400_000, y_nm: -MM });
    let bottom = OriginRecord {
        kind: OriginKind::PlacementOrigin,
        units: Some(Units::In),
        axes: Some(Axes::RightDown),
        bottom_side: Some(BottomSide::ViewedFromBottom),
        ..base
    };
    let mut files = json!([
        {"name":"top.gbr","origin":base}, {"name":"back.gbr","origin":base},
        {"name":"holes.drl","origin":OriginRecord::new(OriginKind::DrillOrigin,base.at)},
        {"name":"bottom.csv","origin":bottom}
    ]);
    let mut check = |files: &Value| s.execute(CHECK_OUTPUT_ORIGINS, &json!({"outputs":files})).unwrap()["origin_check"].clone();
    let aligned = check(&files);
    assert_eq!(aligned["status"], "aligned");
    assert_eq!(aligned["findings"], json!([]));
    files[3]["origin"]["at"] = json!({"x_nm":25_400_001,"y_nm":-3*MM});
    let shifted = check(&files);
    assert_eq!(shifted["findings"].as_array().unwrap().len(), 1);
    let warning = &shifted["findings"][0];
    assert_eq!(warning["outputs"], json!(["back.gbr", "holes.drl", "top.gbr", "bottom.csv"]));
    assert_eq!(warning["severity"], "warning");
    assert_eq!(warning["units"], "nm");
    assert_eq!(warning["offset"], json!({"x_nm":-1,"y_nm":-2*MM}));
    files.as_array_mut().unwrap().reverse();
    assert_eq!(check(&files)["findings"], shifted["findings"]);
    for field in ["kind", "at", "units", "axes", "bottom_side"] {
        let mut missing = files.clone();
        missing[0]["origin"].as_object_mut().unwrap().remove(field);
        let report = check(&missing);
        assert_eq!(report["status"], "unverified", "{field}");
        assert_eq!(report["unverified"], json!(["bottom.csv"]));
        assert_eq!(report["findings"], json!([]));
    }
}

/// A curved Board Outline whose arc extremum reaches past the board coordinate range must be
/// refused when resolving an outline-attached origin or constructing its manifest record, so no
/// exporter can emit a record that package readers or folder provenance reject.
#[test]
fn out_of_range_curved_outline_origin_is_refused_before_export() {
    let out_of_range = Resolved {
        anchor: Anchor::OutlineLowerLeft,
        source: Source::Builtin,
        at: Point { x_nm: -crate::schematic::MAX_CENTER_NM - 1, y_nm: 0 },
        axes: "x_right_y_up",
    };
    assert!(out_of_range.record().unwrap_err().contains("board coordinate range"));

    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": s.revision()})).unwrap();
    let outline_layer = view(&s).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
    // All vertices and the arc center sit inside ±MAX_CENTER_NM (±987.3 mm), while the western
    // semicircle extremum reaches x = -1000 mm, outside the board coordinate range.
    s.apply(
        crate::board::drawing::ADD_DRAWING,
        &json!({
            "layer": outline_layer,
            "points": [
                {"x_nm": -950 * MM, "y_nm": -50 * MM},
                {"x_nm": -900 * MM, "y_nm": -50 * MM},
                {"x_nm": -900 * MM, "y_nm": 50 * MM},
                {"x_nm": -950 * MM, "y_nm": 50 * MM},
            ],
            "arcs": [
                {"edge": 3, "center": {"x_nm": -950 * MM, "y_nm": 0}, "direction": "clockwise"},
            ],
            "closed": true,
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    s.apply(crate::PLACE_RESISTOR, &json!({"x_nm": 0, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
    let component = s.project().unwrap().components().last().unwrap().id();
    let definition = crate::board::definition::basic_components("resistor-0402").unwrap();
    s.apply(
        crate::ASSIGN_FOOTPRINT,
        &json!({
            "component": component,
            "library": definition.library,
            "definition": definition.id,
            "definition_revision": definition.revision,
            "mapping": {"1": "1", "2": "2"},
            "expected_revision": s.revision(),
        }),
    )
    .unwrap();
    let preview = s.execute(crate::PREVIEW_UPDATE, &json!({"expected_revision": s.revision()})).unwrap()["board_update_preview"].clone();
    s.apply(crate::APPLY_UPDATE, &json!({"plan_token": preview["plan_token"], "expected_revision": s.revision()})).unwrap();
    s.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component": component, "x_nm": -925 * MM, "y_nm": 0, "expected_revision": s.revision()}))
        .unwrap();
    set(&mut s, json!({"kind": "outline_lower_left"})).unwrap();

    assert!(view(&s).placement_origin().unwrap_err().contains("board coordinate range"));
    assert!(s.export_fabrication_archive(&json!({})).unwrap_err().to_string().contains("board coordinate range"));
    assert!(s.execute(EXPORT_FABRICATION, &json!({})).unwrap_err().to_string().contains("board coordinate range"));
    assert!(s.export_assembly_archive(&json!({})).unwrap_err().to_string().contains("board coordinate range"));
    assert!(view(&s).assembly_drawing(None, None).unwrap_err().to_string().contains("board coordinate range"));
    assert!(s.execute(crate::board::fabrication::ipc2581::EXPORT_IPC2581, &json!({})).unwrap_err().to_string().contains("board coordinate range"));

    const RECIPE: Uuid = Uuid::from_u128(0x5051);
    let board_id = view(&s).target.board;
    let content = json!({
        "board": board_id,
        "name": "Curved Outline Recipe",
        "units": "mm",
        "file_stem": "curved",
        "gerber_layers": [outline_layer],
        "drill": false,
        "origin": {"kind": "outline_lower_left"}
    });
    s.apply(crate::SET_OUTPUT_RECIPE, &json!({"recipe": RECIPE, "expected_revision": s.revision(), "content": content})).unwrap();
    let checked = s.execute(CHECK_OUTPUT_ORIGINS, &json!({"recipe": RECIPE})).unwrap()["origin_check"].clone();
    assert_eq!(checked["status"], "unverified");
    assert_eq!(checked["unverified"], json!(["Curved Outline Recipe"]));
}
