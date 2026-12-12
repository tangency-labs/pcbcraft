use super::{LineStyle, Shape, SheetGraphic};
use crate::schematic::{GRID_NM as G, Point};
use crate::*;

/// Exercise catalog validation and revision checks for every authored test operation.
fn apply(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap();
}

/// Create an isolated in-memory project through the production command path.
fn session() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s
}

/// The inspected drawing records of one sheet, in their stable saved order.
fn graphics(s: &Session, sheet: SheetTarget) -> Vec<Value> {
    s.project().unwrap().for_sheet(sheet).unwrap().inspect_schematic()["graphics"].as_array().cloned().unwrap_or_default()
}

/// A point in grid steps, as the shared command format writes it.
fn at(x: i64, y: i64) -> Value {
    json!({"x_nm":x * G,"y_nm":y * G})
}

/// Draw one shape on a sheet and return its stable command identity.
fn draw(s: &mut Session, sheet: SheetTarget, shape: Value) -> String {
    apply(s, "schematic.place_graphic", json!({"sheet":sheet.id(),"shape":shape}));
    graphics(s, sheet).last().unwrap()["id"].as_str().unwrap().to_owned()
}

/// A line and a rectangle are drawn with their defaults, edited and deleted through shared
/// commands; each edit is one undo step, an unchanged edit records nothing, a dry run changes
/// nothing, and a rectangle drawn from its bottom-right corner is stored top-left first.
#[test]
fn draw_edit_and_delete_are_single_undo_steps() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let line = draw(&mut s, sheet, json!({"kind":"line","points":[at(0, 0), at(4, 0), at(4, 3)]}));
    let rectangle = draw(&mut s, sheet, json!({"kind":"rectangle","start":at(10, 8),"end":at(2, 2)}));
    assert_eq!(
        graphics(&s, sheet),
        vec![
            json!({"id":line,"shape":{"kind":"line","points":[at(0, 0), at(4, 0), at(4, 3)]},"stroke_width_nm":152_400,"style":"solid"}),
            json!({"id":rectangle,"shape":{"kind":"rectangle","start":at(2, 2),"end":at(10, 8)},"stroke_width_nm":152_400,"style":"solid"}),
        ]
    );
    let drawn = s.revision();
    apply(&mut s, "schematic.set_graphic", json!({"id":rectangle,"shape":{"kind":"rectangle","start":at(2, 8),"end":at(10, 2)}}));
    assert_eq!(s.revision(), drawn, "the same rectangle from other corners records no history");
    let before = s.snapshot().unwrap();
    let preview = s.execute("schematic.set_graphic", &json!({"id":line,"style":"dashed","dry_run":true,"expected_revision":s.revision()})).unwrap();
    assert_eq!(preview["changes"].as_array().unwrap().len(), 1, "{preview}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "a dry run changes nothing");
    apply(&mut s, "schematic.set_graphic", json!({"id":line,"stroke_width_nm":300_000,"style":"dotted"}));
    assert_eq!((graphics(&s, sheet)[0]["stroke_width_nm"].clone(), graphics(&s, sheet)[0]["style"].clone()), (json!(300_000), json!("dotted")));
    assert_eq!(graphics(&s, sheet)[0]["shape"]["points"][2], at(4, 3), "omitted properties keep their values");
    apply(&mut s, "schematic.delete_graphic", json!({"id":rectangle}));
    assert_eq!(graphics(&s, sheet).len(), 1);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(graphics(&s, sheet)[1]["id"], json!(rectangle));
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(graphics(&s, sheet)[0]["style"], "solid");
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(graphics(&s, sheet)[0]["style"], "dotted");
}

/// Zero-length lines, segments and degenerate rectangles, drawings off the schematic area,
/// out-of-range widths, unknown styles, foreign IDs and stale revisions are refused, each
/// leaving the snapshot intact.
#[test]
fn invalid_drawings_are_refused_atomically() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let id = draw(&mut s, sheet, json!({"kind":"line","points":[at(0, 0), at(4, 0)]}));
    let before = s.snapshot().unwrap();
    let edge = crate::schematic::MAX_CENTER_NM;
    let too_many: Vec<_> = (0..65).map(|i| at(i, i % 2)).collect();
    for patch in [
        json!({"shape":{"kind":"line","points":[at(1, 1), at(1, 1)]}}),
        json!({"shape":{"kind":"line","points":[at(0, 0), at(2, 0), at(2, 0), at(3, 3)]}}),
        json!({"shape":{"kind":"line","points":[at(0, 0)]}}),
        json!({"shape":{"kind":"line","points":too_many}}),
        json!({"shape":{"kind":"rectangle","start":at(0, 0),"end":at(0, 5)}}),
        json!({"shape":{"kind":"rectangle","start":at(0, 0),"end":at(5, 0)}}),
        json!({"shape":{"kind":"rectangle","start":at(0, 0),"end":at(0, 0)}}),
        json!({"shape":{"kind":"line","points":[{"x_nm":edge + 1,"y_nm":0}, at(0, 0)]}}),
        json!({"shape":{"kind":"line","points":[{"x_nm":edge,"y_nm":0}, at(0, 0)],"extra":1}}),
        json!({"shape":{"kind":"circle","center":at(0, 0)}}),
        json!({"stroke_width_nm":9_999}),
        json!({"stroke_width_nm":2_000_001}),
        json!({"style":"dash_dot"}),
        json!({"id":"graphic-9999"}),
        json!({"id":"text-1"}),
        json!({"expected_revision":0}),
    ] {
        let mut params = json!({"id":id,"expected_revision":s.revision()});
        params.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
        assert!(s.apply("schematic.set_graphic", &params).is_err(), "{patch}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "{patch}");
    }
    let add = json!({"shape":{"kind":"rectangle","start":at(3, 3),"end":at(3, 9)},"expected_revision":s.revision()});
    let error = s.apply("schematic.place_graphic", &add).unwrap_err().to_string();
    assert!(error.contains("nonzero width and height"), "{error}");
    assert!(s.apply("schematic.place_graphic", &json!({"expected_revision":s.revision()})).is_err(), "a new drawing needs a shape");
    assert!(s.apply("schematic.delete_graphic", &json!({"id":"graphic-9999","expected_revision":s.revision()})).is_err());
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    // A drawing may lie beyond the paper, anywhere within the schematic area.
    draw(&mut s, sheet, json!({"kind":"line","points":[{"x_nm":edge,"y_nm":edge}, {"x_nm":edge - G,"y_nm":edge}]}));
}

/// Graphics never touch connectivity: a line over a pin, along a wire and through its free end,
/// and a rectangle around the circuit leave the netlist, wires and junctions unchanged, also
/// after the drawings are moved with healing on and after wire cleanup.
#[test]
fn drawings_over_wires_and_pins_change_no_connection() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    apply(&mut s, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    apply(&mut s, PLACE_RESISTOR, json!({"x_nm":20 * G,"y_nm":0}));
    let [first, second] = [0, 1].map(|i| s.project().unwrap().symbols()[i].id());
    apply(&mut s, CONNECT_PINS, json!({"from":{"symbol":first,"terminal":"2"},"to":{"symbol":second,"terminal":"1"}}));
    let wiring = |s: &Session| {
        let inspected = s.project().unwrap().for_sheet(sheet).unwrap().inspect_schematic();
        (inspected["netlist"].clone(), inspected["wires"].clone(), inspected["junctions"].clone())
    };
    let before = wiring(&s);
    let pins: Vec<Point> = s.project().unwrap().symbols().iter().flat_map(|symbol| symbol.pins()).collect();
    let points: Vec<Value> = pins.iter().map(|pin| json!(pin)).collect();
    let line = draw(&mut s, sheet, json!({"kind":"line","points":points}));
    let rectangle = draw(&mut s, sheet, json!({"kind":"rectangle","start":at(-10, -10),"end":at(30, 10)}));
    assert_eq!(wiring(&s), before);
    let items = json!({"symbols":[],"wires":[],"graphics":[line, rectangle]});
    apply(&mut s, "schematic.move_items", json!({"items":items,"dx_nm":G,"dy_nm":G,"auto_heal":true}));
    assert_eq!(wiring(&s), before, "moving drawings heals and joins nothing");
    apply(&mut s, "schematic.move_items", json!({"items":items,"dx_nm":-G,"dy_nm":-G,"auto_heal":true}));
    assert_eq!(wiring(&s), before);
    let wire = s.project().unwrap().wires()[0].id();
    let healed = s.execute("schematic.heal_wires", &json!({"items":{"symbols":[],"wires":[wire]},"expected_revision":s.revision()}));
    assert!(healed.is_ok(), "{healed:?}");
    assert_eq!(graphics(&s, sheet).len(), 2, "healing leaves drawings alone");
    assert_eq!(wiring(&s).0, before.0);
}

/// Group commands treat selected drawings like other items: move translates every point,
/// mirror reflects them with the group, delete removes them, all as single undo steps.
#[test]
fn group_move_mirror_and_delete_include_selected_drawings() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let line = draw(&mut s, sheet, json!({"kind":"line","points":[at(0, 0), at(4, 0), at(4, 2)]}));
    let rectangle = draw(&mut s, sheet, json!({"kind":"rectangle","start":at(0, 4),"end":at(2, 6)}));
    let items = json!({"symbols":[],"wires":[],"graphics":[line, rectangle]});
    apply(&mut s, "schematic.move_items", json!({"items":items,"dx_nm":G,"dy_nm":2 * G}));
    assert_eq!(graphics(&s, sheet)[0]["shape"]["points"], json!([at(1, 2), at(5, 2), at(5, 4)]));
    assert_eq!(graphics(&s, sheet)[1]["shape"], json!({"kind":"rectangle","start":at(1, 6),"end":at(3, 8)}));
    // The group spans x 1..5, so it mirrors about x = 3 and stays where it was.
    apply(&mut s, "schematic.mirror_items", json!({"items":items,"axis":"horizontal"}));
    assert_eq!(graphics(&s, sheet)[0]["shape"]["points"], json!([at(5, 2), at(1, 2), at(1, 4)]));
    assert_eq!(graphics(&s, sheet)[1]["shape"], json!({"kind":"rectangle","start":at(3, 6),"end":at(5, 8)}), "corners stay normalized");
    apply(&mut s, "schematic.delete_items", json!({"items":items}));
    assert!(graphics(&s, sheet).is_empty());
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(graphics(&s, sheet).len(), 2);
    let stale = json!({"items":{"symbols":[],"wires":[],"graphics":["graphic-9999"]},"dx_nm":G,"dy_nm":0,"expected_revision":s.revision()});
    assert!(s.apply("schematic.move_items", &stale).is_err());
}

/// A lone drawing mirrors about its exact center on either axis, also when that center is off
/// the grid, so a rectangle one millimetre wide flips in place instead of shifting to a
/// grid-snapped pivot; a group with it keeps the grid-snapped pivot.
#[test]
fn mirroring_one_drawing_keeps_its_exact_center() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let shape = json!({"kind":"rectangle","start":{"x_nm":0,"y_nm":0},"end":{"x_nm":1_000_000,"y_nm":1_000_000}});
    let rectangle = draw(&mut s, sheet, shape.clone());
    for axis in ["horizontal", "vertical"] {
        apply(&mut s, "schematic.mirror_items", json!({"items":{"symbols":[],"wires":[],"graphics":[rectangle.clone()]},"axis":axis}));
        assert_eq!(graphics(&s, sheet)[0]["shape"], shape, "{axis}");
    }
    let line = draw(&mut s, sheet, json!({"kind":"line","points":[at(0, 2), at(1, 2)]}));
    apply(&mut s, "schematic.mirror_items", json!({"items":{"symbols":[],"wires":[],"graphics":[rectangle, line]},"axis":"horizontal"}));
    // The group spans x 0..1 grid step and mirrors about its grid-based pivot, so the line's
    // ends swap and the rectangle, narrower than the group, moves to the group's right edge.
    assert_eq!(graphics(&s, sheet)[1]["shape"]["points"], json!([at(1, 2), at(0, 2)]));
    assert_eq!(graphics(&s, sheet)[0]["shape"]["start"], json!({"x_nm":G - 1_000_000,"y_nm":0}));
}

/// Copy and paste carry drawings to another sheet with new IDs, the paste rotation turning
/// them; the paste preview shows them where the paste commits them, and cut removes them.
#[test]
fn copy_cut_and_paste_carry_drawings_across_sheets() {
    let mut s = session();
    let main = s.project().unwrap().sheet_target();
    apply(&mut s, sheets::CREATE_SHEET, json!({"name":"Second"}));
    let second = s.project().unwrap().sheets().nth(1).unwrap().target;
    let id = draw(&mut s, main, json!({"kind":"rectangle","start":at(0, 0),"end":at(4, 2)}));
    let items = json!({"symbols":[],"wires":[],"graphics":[id]});
    let copied = s.execute("schematic.copy", &json!({"sheet":main.id(),"items":items,"expected_revision":s.revision()})).unwrap();
    let clipboard = copied["clipboard"].as_str().unwrap().to_owned();
    let point = Point { x_nm: 10 * G, y_nm: 10 * G };
    let fragment = crate::clipboard::Fragment::from_text(&clipboard).unwrap();
    let destination = s.project().unwrap().for_sheet(second).unwrap();
    let preview = fragment.preview(&destination, s.next_object_id().unwrap(), &crate::clipboard::PasteOptions::default()).unwrap();
    let shown = preview.at(point, 1).unwrap().graphics().last().unwrap().clone();
    apply(&mut s, "schematic.paste", json!({"sheet":second.id(),"text":clipboard,"x_nm":point.x_nm,"y_nm":point.y_nm,"rotation":90}));
    let pasted = graphics(&s, second);
    assert_eq!(pasted.len(), 1);
    assert_ne!(pasted[0]["id"], json!(id));
    // A quarter turn about the anchor (the first corner) turns the 4 x 2 rectangle into 2 x 4.
    assert_eq!(pasted[0]["shape"], json!({"kind":"rectangle","start":at(10, 6),"end":at(12, 10)}));
    assert_eq!(json!(shown.shape), pasted[0]["shape"], "the preview matches the commit");
    assert_eq!(graphics(&s, main).len(), 1);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(graphics(&s, second).is_empty());
    apply(&mut s, "schematic.cut", json!({"sheet":main.id(),"items":items}));
    assert!(graphics(&s, main).is_empty());
}

/// Drawings are an optional `graphics` record of sheet format 18, written only on a sheet that
/// has one: that sheet opens and reopens to the same bytes, other sheets keep their exact format
/// 10 bytes, and deleting the last drawing restores the sheet's earlier format and bytes.
#[test]
fn storage_round_trip_keeps_sheets_without_drawings_unchanged() {
    let mut s = session();
    let main = s.project().unwrap().sheet_target();
    apply(&mut s, sheets::CREATE_SHEET, json!({"name":"Second"}));
    let second = s.project().unwrap().sheets().nth(1).unwrap().target;
    let before = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let id = draw(&mut s, main, json!({"kind":"line","points":[at(0, 0), at(3, 0)]}));
    apply(&mut s, "schematic.set_graphic", json!({"sheet":main.id(),"id":id,"style":"dashed"}));
    apply(&mut s, "schematic.place_text", json!({"sheet":main.id(),"text":"Both records","x_nm":0,"y_nm":G}));
    let docs = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let main_path = format!("sheets/{}.json", main.id());
    let second_path = format!("sheets/{}.json", second.id());
    assert_eq!(docs[&second_path], before[&second_path]);
    let saved = String::from_utf8(docs[&main_path].clone()).unwrap();
    assert!(saved.contains("\"format\": \"pcbcraft-sheet/18\""), "{saved}");
    assert!(String::from_utf8(docs[&second_path].clone()).unwrap().contains("\"format\": \"pcbcraft-sheet/10\""));
    let (texts, drawings) = (saved.find("\"texts\": [\n").unwrap(), saved.find("\"graphics\": [\n").unwrap());
    assert!(texts < drawings, "drawings are the sheet's last record: {saved}");
    assert!(saved.contains("\"style\":\"dashed\""), "{saved}");
    let reopened = persistence::decode_documents(&docs).unwrap();
    assert_eq!(persistence::encode_documents(reopened.clone()).unwrap(), docs, "a no-op save keeps every byte");
    assert_eq!(reopened.for_sheet(main).unwrap().inspect_schematic()["graphics"], json!(graphics(&s, main)));
    let packed = persistence::encode_packed(reopened).unwrap();
    assert_eq!(persistence::encode_documents(persistence::decode_packed(&packed).unwrap().project).unwrap(), docs);
    let text = s.project().unwrap().for_sheet(main).unwrap().texts()[0].object_id();
    apply(&mut s, "schematic.delete_text", json!({"sheet":main.id(),"id":text}));
    apply(&mut s, "schematic.delete_graphic", json!({"sheet":main.id(),"id":id}));
    let cleared = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(cleared[&main_path], before[&main_path], "removing the last drawing restores the sheet's bytes");
}

/// The reader accepts drawings only in sheet formats 18, 19 and 20, as a non-empty record,
/// refuses every other format carrying one (including the unassigned format 13) and format 18
/// without one, and checks every record with the same rules as the commands.
#[test]
fn reader_refuses_misplaced_or_invalid_drawing_records() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    draw(&mut s, sheet, json!({"kind":"rectangle","start":at(0, 0),"end":at(2, 2)}));
    let docs = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let path = format!("sheets/{}.json", sheet.id());
    let edit = |change: &dyn Fn(&mut Value)| {
        let mut bad = docs.clone();
        let mut value: Value = serde_json::from_slice(&bad[&path]).unwrap();
        change(&mut value);
        bad.insert(path.clone(), serde_json::to_vec(&value).unwrap());
        persistence::decode_documents(&bad)
    };
    assert!(edit(&|_| {}).is_ok());
    for older in [
        "pcbcraft-sheet/9",
        "pcbcraft-sheet/10",
        "pcbcraft-sheet/11",
        "pcbcraft-sheet/12",
        "pcbcraft-sheet/13",
        "pcbcraft-sheet/14",
        "pcbcraft-sheet/15",
        "pcbcraft-sheet/16",
        "pcbcraft-sheet/17",
    ] {
        let refused = edit(&|v| v["format"] = json!(older)).unwrap_err();
        assert!(refused.contains("drawings") && !refused.contains("newer"), "{older} cannot carry drawings: {refused}");
    }
    let refused = edit(&|v| {
        v.as_object_mut().unwrap().remove("graphics");
    })
    .unwrap_err();
    assert!(refused.contains("format 18 requires at least one drawing"), "{refused}");
    assert!(edit(&|v| v["graphics"] = json!([])).unwrap_err().contains("drawings"), "an empty record is never written");
    for (key, value) in [
        ("stroke_width_nm", json!(0)),
        ("style", json!("wavy")),
        ("id", json!(0)),
        ("unknown", json!(true)),
        ("shape", json!({"kind":"rectangle","start":at(2, 2),"end":at(0, 0)})),
        ("shape", json!({"kind":"line","points":[at(1, 1), at(1, 1)]})),
    ] {
        assert!(edit(&|v| v["graphics"][0][key] = value.clone()).is_err(), "{key} {value}");
    }
    assert!(
        edit(&|v| {
            let first = v["graphics"][0].clone();
            v["graphics"].as_array_mut().unwrap().push(first);
        })
        .is_err(),
        "duplicate IDs are refused"
    );
}

/// Sheet/18 carries sheet/14's vocabulary: a drawing beside a multi-line note saves as sheet/18
/// and reopens to the same bytes, removing the last line break keeps sheet/18, and deleting the
/// drawing writes sheet/14 again with the bytes of the sheet saved before it. Sheet/14 refuses
/// a drawing.
#[test]
fn drawings_and_multi_line_notes_save_as_sheet_format_18() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let path = format!("sheets/{}.json", sheet.id());
    apply(&mut s, "schematic.place_text", json!({"sheet":sheet.id(),"text":"First\nsecond","x_nm":0,"y_nm":4 * G}));
    let note = s.project().unwrap().for_sheet(sheet).unwrap().texts()[0].object_id();
    let multi_line = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(String::from_utf8(multi_line[&path].clone()).unwrap().contains("\"format\": \"pcbcraft-sheet/14\""));

    let id = draw(&mut s, sheet, json!({"kind":"line","points":[at(0, 0), at(3, 0)]}));
    let both = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let saved = String::from_utf8(both[&path].clone()).unwrap();
    assert!(saved.contains("\"format\": \"pcbcraft-sheet/18\""), "a drawing selects sheet/18 beside a line break: {saved}");
    assert!(saved.contains(r#""text":"First\nsecond""#), "{saved}");
    let reopened = persistence::decode_documents(&both).unwrap();
    assert_eq!(reopened.for_sheet(sheet).unwrap().inspect_schematic()["graphics"], json!(graphics(&s, sheet)));
    assert_eq!(persistence::encode_documents(reopened).unwrap(), both, "a no-op save keeps every byte");

    let mut as_14 = both.clone();
    as_14.insert(path.clone(), saved.replace("pcbcraft-sheet/18", "pcbcraft-sheet/14").into_bytes());
    assert!(persistence::decode_documents(&as_14).unwrap_err().contains("drawings require sheet format 18"), "sheet/14 refuses a drawing");

    apply(&mut s, "schematic.set_text", json!({"sheet":sheet.id(),"id":note,"text":"First","x_nm":0,"y_nm":4 * G}));
    let single = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(String::from_utf8(single[&path].clone()).unwrap().contains("\"format\": \"pcbcraft-sheet/18\""), "the drawing keeps sheet/18");
    assert_eq!(persistence::encode_documents(persistence::decode_documents(&single).unwrap()).unwrap(), single);
    s.apply("edit.undo", &Value::Null).unwrap();

    apply(&mut s, "schematic.delete_graphic", json!({"sheet":sheet.id(),"id":id}));
    let cleared = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(cleared[&path], multi_line[&path], "deleting the drawing writes sheet/14 and its earlier bytes");
}

/// A drawing beside a bus or bus entry needs sheet/19 (sheet/15's vocabulary plus drawings):
/// a drawing alone saves as sheet/18 and a bus alone as sheet/15, while both save as sheet/19,
/// with the drawings before the bus records, and reopen to the same bytes. Removing the bus
/// writes the sheet's sheet/18 bytes again. Sheet/15 refuses a drawing, sheet/18 a bus record,
/// sheet/19 refuses a sheet missing either, sheet/20 refuses one without a locked wire, and
/// sheet/21 is from a newer release.
#[test]
fn drawings_beside_buses_save_as_sheet_format_19() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let path = format!("sheets/{}.json", sheet.id());
    let saved = |s: &Session| persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let text = |docs: &persistence::Documents| String::from_utf8(docs[&path].clone()).unwrap();

    let drawing = draw(&mut s, sheet, json!({"kind":"line","points":[at(0, 0), at(3, 0)]}));
    let drawing_only = saved(&s);
    assert!(text(&drawing_only).contains("\"format\": \"pcbcraft-sheet/18\""), "{}", text(&drawing_only));

    apply(&mut s, crate::buses::DRAW, json!({"sheet":sheet.id(),"points":[at(0, 10), at(20, 10)]}));
    let both = saved(&s);
    let combined = text(&both);
    assert!(combined.contains("\"format\": \"pcbcraft-sheet/19\""), "a drawing beside a bus selects sheet/19: {combined}");
    let (drawings, buses) = (combined.find("\"graphics\": [\n").unwrap(), combined.find("\"buses\": [\n").unwrap());
    assert!(drawings < buses, "drawings precede the bus records: {combined}");
    let reopened = persistence::decode_documents(&both).unwrap();
    assert_eq!(reopened.for_sheet(sheet).unwrap().inspect_schematic()["graphics"], json!(graphics(&s, sheet)));
    assert_eq!(reopened.for_sheet(sheet).unwrap().buses(), s.project().unwrap().for_sheet(sheet).unwrap().buses());
    assert_eq!(persistence::encode_documents(reopened).unwrap(), both, "a no-op save keeps every byte");

    let edit = |change: &dyn Fn(&mut Value)| {
        let mut bad = both.clone();
        let mut value: Value = serde_json::from_slice(&bad[&path]).unwrap();
        change(&mut value);
        bad.insert(path.clone(), serde_json::to_vec(&value).unwrap());
        persistence::decode_documents(&bad)
    };
    assert!(edit(&|_| {}).is_ok());
    let refused = edit(&|v| v["format"] = json!("pcbcraft-sheet/15")).unwrap_err();
    assert!(refused.contains("drawings require sheet format 18 (or 19"), "sheet/15 refuses a drawing: {refused}");
    let refused = edit(&|v| v["format"] = json!("pcbcraft-sheet/18")).unwrap_err();
    assert!(refused.contains("buses and bus entries require sheet format 15"), "sheet/18 refuses a bus: {refused}");
    let refused = edit(&|v| {
        v.as_object_mut().unwrap().remove("graphics");
    })
    .unwrap_err();
    assert!(refused.contains("as do formats 19 and 20"), "sheet/19 requires a drawing: {refused}");
    let refused = edit(&|v| {
        v.as_object_mut().unwrap().remove("buses");
    })
    .unwrap_err();
    assert!(refused.contains("as do formats 17 and 19"), "sheet/19 requires a bus record: {refused}");
    let refused = edit(&|v| v["format"] = json!("pcbcraft-sheet/20")).unwrap_err();
    assert!(refused.contains("wire locks require"), "sheet/20 requires a locked wire: {refused}");
    let refused = edit(&|v| v["format"] = json!("pcbcraft-sheet/21")).unwrap_err();
    assert!(refused.contains("saved by a newer PCBCraft"), "{refused}");

    let bus = s.project().unwrap().for_sheet(sheet).unwrap().buses()[0].object_id();
    apply(&mut s, crate::buses::DELETE, json!({"sheet":sheet.id(),"id":bus}));
    assert_eq!(saved(&s)[&path], drawing_only[&path], "removing the bus restores the sheet/18 bytes");

    apply(&mut s, "schematic.delete_graphic", json!({"sheet":sheet.id(),"id":drawing}));
    apply(&mut s, crate::buses::DRAW, json!({"sheet":sheet.id(),"points":[at(0, 10), at(20, 10)]}));
    let bus_only = saved(&s);
    assert!(text(&bus_only).contains("\"format\": \"pcbcraft-sheet/15\""), "a bus alone keeps sheet/15: {}", text(&bus_only));
    assert_eq!(persistence::encode_documents(persistence::decode_documents(&bus_only).unwrap()).unwrap(), bus_only);
}

/// Draw a free-ended wire on the active sheet and return its ID.
fn draw_wire(s: &mut Session, from: Value, to: Value) -> String {
    apply(s, DRAW_WIRE, json!({"from":from,"to":to,"bends":[],"auto_heal":false}));
    s.project().unwrap().wires().last().unwrap().id()
}

/// Lock or unlock one wire through the shared command.
fn set_locked(s: &mut Session, wire: &str, locked: bool) {
    apply(s, crate::wire::lock::SET_WIRES_LOCKED, json!({"items":{"symbols":[],"wires":[wire]},"locked":locked}));
}

/// A drawing beside a locked wire needs sheet/20, the only format carrying both; sheet/20 also
/// carries buses and multi-line notes, so a locked sheet with a drawing saves as sheet/20 with
/// or without them and reopens to the same bytes. Unlocking the wire writes the sheet's earlier
/// sheet/18 bytes, and deleting the drawing writes its sheet/12 bytes, so sheets without both
/// features keep their existing headers.
#[test]
fn drawings_beside_locked_wires_save_as_sheet_format_20() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let path = format!("sheets/{}.json", sheet.id());
    let saved = |s: &Session| persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let header = |docs: &persistence::Documents| {
        let value: Value = serde_json::from_slice(&docs[&path]).unwrap();
        value["format"].as_str().unwrap().to_owned()
    };
    let round_trips = |docs: &persistence::Documents| {
        assert_eq!(&persistence::encode_documents(persistence::decode_documents(docs).unwrap()).unwrap(), docs, "a no-op save keeps every byte");
    };

    let wire = draw_wire(&mut s, at(0, 20), at(10, 20));
    let plain = saved(&s);
    set_locked(&mut s, &wire, true);
    let lock_only = saved(&s);
    assert_eq!(header(&lock_only), "pcbcraft-sheet/12", "a lock alone keeps sheet/12");
    set_locked(&mut s, &wire, false);
    assert_eq!(saved(&s), plain);
    let drawing = draw(&mut s, sheet, json!({"kind":"line","points":[at(0, 0), at(3, 0)]}));
    let drawing_only = saved(&s);
    assert_eq!(header(&drawing_only), "pcbcraft-sheet/18", "a drawing alone keeps sheet/18");

    set_locked(&mut s, &wire, true);
    let both = saved(&s);
    let text = String::from_utf8(both[&path].clone()).unwrap();
    assert_eq!(header(&both), "pcbcraft-sheet/20", "a drawing beside a lock selects sheet/20: {text}");
    assert!(text.contains(r#""locked":true"#) && text.contains("\"graphics\": [\n"), "{text}");
    round_trips(&both);

    apply(&mut s, crate::buses::DRAW, json!({"sheet":sheet.id(),"points":[at(0, 30), at(20, 30)]}));
    let with_bus = saved(&s);
    assert_eq!(header(&with_bus), "pcbcraft-sheet/20", "a bus beside a drawing and a lock keeps sheet/20");
    round_trips(&with_bus);
    s.apply("edit.undo", &Value::Null).unwrap();

    apply(&mut s, "schematic.place_text", json!({"sheet":sheet.id(),"text":"First\nsecond","x_nm":0,"y_nm":4 * G}));
    let with_note = saved(&s);
    assert_eq!(header(&with_note), "pcbcraft-sheet/20", "a multi-line note beside a drawing and a lock keeps sheet/20");
    round_trips(&with_note);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(saved(&s)[&path], both[&path], "undoing the note restores the sheet/20 bytes");

    set_locked(&mut s, &wire, false);
    assert_eq!(saved(&s)[&path], drawing_only[&path], "unlocking writes sheet/18 and its earlier bytes");
    set_locked(&mut s, &wire, true);
    apply(&mut s, "schematic.delete_graphic", json!({"sheet":sheet.id(),"id":drawing}));
    assert_eq!(saved(&s)[&path], lock_only[&path], "deleting the drawing writes sheet/12 and its earlier bytes");
}

/// A sheet with drawings, a locked wire, a bus and a multi-line note saves as sheet/20 and
/// reopens to exactly the same bytes, through both the split documents and the packed file.
/// Removing the lock writes the sheet/19 bytes of the same content, and removing the drawings
/// instead writes the sheet/17 bytes saved before they were drawn. The reader refuses the
/// combined sheet under every other format, sheet/20 without a drawing or a locked wire, and
/// sheet/21 as newer.
#[test]
fn drawings_locks_buses_and_notes_reopen_byte_exact_as_sheet_format_20() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let path = format!("sheets/{}.json", sheet.id());
    let saved = |s: &Session| persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let header = |docs: &persistence::Documents| {
        let value: Value = serde_json::from_slice(&docs[&path]).unwrap();
        value["format"].as_str().unwrap().to_owned()
    };

    let wire = draw_wire(&mut s, at(0, 20), at(10, 20));
    apply(&mut s, crate::buses::DRAW, json!({"sheet":sheet.id(),"points":[at(0, 30), at(20, 30)]}));
    apply(&mut s, "schematic.place_text", json!({"sheet":sheet.id(),"text":"First\nsecond","x_nm":0,"y_nm":4 * G}));
    set_locked(&mut s, &wire, true);
    let locked_bus = saved(&s);
    assert_eq!(header(&locked_bus), "pcbcraft-sheet/17", "a lock beside a bus keeps sheet/17 without drawings");
    set_locked(&mut s, &wire, false);
    draw(&mut s, sheet, json!({"kind":"rectangle","start":at(0, 0),"end":at(3, 2)}));
    draw(&mut s, sheet, json!({"kind":"line","points":[at(5, 0), at(8, 0)]}));
    let unlocked = saved(&s);
    assert_eq!(header(&unlocked), "pcbcraft-sheet/19", "drawings beside a bus keep sheet/19 without a lock");

    set_locked(&mut s, &wire, true);
    let all = saved(&s);
    let text = String::from_utf8(all[&path].clone()).unwrap();
    assert_eq!(header(&all), "pcbcraft-sheet/20", "{text}");
    for record in ["\"graphics\": [\n", "\"buses\": [\n", r#""locked":true"#, r#""text":"First\nsecond""#] {
        assert!(text.contains(record), "{record} is saved: {text}");
    }
    let reopened = persistence::decode_documents(&all).unwrap();
    let (stored, live) = (reopened.for_sheet(sheet).unwrap().inspect_schematic(), s.project().unwrap().for_sheet(sheet).unwrap().inspect_schematic());
    assert_eq!((&stored["graphics"], &stored["texts"]), (&live["graphics"], &live["texts"]));
    assert_eq!(reopened.for_sheet(sheet).unwrap().buses(), s.project().unwrap().for_sheet(sheet).unwrap().buses());
    assert!(reopened.wires().iter().find(|w| w.id() == wire).unwrap().locked());
    assert_eq!(persistence::encode_documents(reopened.clone()).unwrap(), all, "a no-op save keeps every byte");
    let packed = persistence::encode_packed(reopened).unwrap();
    assert_eq!(persistence::encode_documents(persistence::decode_packed(&packed).unwrap().project).unwrap(), all);

    let edit = |change: &dyn Fn(&mut Value)| {
        let mut bad = all.clone();
        let mut value: Value = serde_json::from_slice(&bad[&path]).unwrap();
        change(&mut value);
        bad.insert(path.clone(), serde_json::to_vec(&value).unwrap());
        persistence::decode_documents(&bad)
    };
    assert!(edit(&|_| {}).is_ok());
    for older in 9..=19 {
        let format = format!("pcbcraft-sheet/{older}");
        assert!(edit(&|v| v["format"] = json!(format)).is_err(), "{format} cannot carry drawings beside a locked wire");
    }
    for (format, refusal) in [
        ("pcbcraft-sheet/12", "drawings require"),
        ("pcbcraft-sheet/18", "buses and bus entries require"),
        ("pcbcraft-sheet/16", "drawings require"),
        ("pcbcraft-sheet/17", "drawings require"),
        ("pcbcraft-sheet/19", "wire locks require"),
    ] {
        let refused = edit(&|v| v["format"] = json!(format)).unwrap_err();
        assert!(refused.contains(refusal), "{format} refuses the other feature: {refused}");
    }
    let without_locks = |v: &mut Value| {
        for wire in v["wires"].as_array_mut().unwrap() {
            wire.as_object_mut().unwrap().remove("locked");
        }
    };
    assert!(edit(&without_locks).unwrap_err().contains("formats 12, 16, 17 and 20 require a locked wire"), "sheet/20 requires a lock");
    let without_drawings = |v: &mut Value| {
        v.as_object_mut().unwrap().remove("graphics");
    };
    assert!(edit(&without_drawings).unwrap_err().contains("as do formats 19 and 20"), "sheet/20 requires a drawing");
    assert!(edit(&|v| v["format"] = json!("pcbcraft-sheet/21")).unwrap_err().contains("saved by a newer PCBCraft"));

    set_locked(&mut s, &wire, false);
    assert_eq!(saved(&s), unlocked, "unlocking writes sheet/19 and its earlier bytes");
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(saved(&s), all);
    for graphic in graphics(&s, sheet) {
        apply(&mut s, "schematic.delete_graphic", json!({"sheet":sheet.id(),"id":graphic["id"]}));
    }
    assert_eq!(saved(&s)[&path], locked_bus[&path], "deleting the drawings writes sheet/17 and its earlier bytes");
}

/// Move to New Sheet carries selected drawings with the circuitry; drawings alone are refused.
#[test]
fn move_to_new_sheet_carries_selected_drawings() {
    let mut s = session();
    let main = s.project().unwrap().sheet_target();
    apply(&mut s, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let symbol = s.project().unwrap().symbols()[0].id();
    let moved = draw(&mut s, main, json!({"kind":"rectangle","start":at(-4, -4),"end":at(4, 4)}));
    let stays = draw(&mut s, main, json!({"kind":"line","points":[at(10, 0), at(12, 0)]}));
    apply(&mut s, "schematic.split_sheet", json!({"items":{"symbols":[symbol],"wires":[],"graphics":[moved]},"name":"Child"}));
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "Child").unwrap().target;
    assert_eq!(graphics(&s, child).iter().map(|g| g["id"].clone()).collect::<Vec<_>>(), vec![json!(moved)]);
    assert_eq!(graphics(&s, main).iter().map(|g| g["id"].clone()).collect::<Vec<_>>(), vec![json!(stays)]);
    let revision = s.revision();
    let refused = s
        .apply(
            "schematic.split_sheet",
            &json!({"items":{"symbols":[],"wires":[],"graphics":[stays]},"name":"Lines","sheet":main.id(),"expected_revision":revision}),
        )
        .unwrap_err()
        .to_string();
    assert!(refused.contains("Drawings move to a new sheet only with a symbol or net label"), "{refused}");
    assert_eq!(s.revision(), revision);
}

/// A sheet holds at most 1024 drawings; the next one is refused without changing anything.
#[test]
fn per_sheet_drawing_limit_is_enforced() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    // Short lines on a 64-wide grid, so all of them stay on the sheet.
    for i in 0..super::MAX_GRAPHICS as i64 {
        let (x, y) = ((i % 64) * 2 - 100, (i / 64) * 2 - 40);
        apply(&mut s, "schematic.place_graphic", json!({"shape":{"kind":"line","points":[at(x, y), at(x + 1, y)]}}));
    }
    let before = s.snapshot().unwrap();
    let add = json!({"shape":{"kind":"line","points":[at(0, 0), at(0, 1)]},"expected_revision":s.revision()});
    let error = s.apply("schematic.place_graphic", &add).unwrap_err();
    assert!(matches!(error, CommandError::CapExceeded(_)), "{error}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(graphics(&s, sheet).len(), super::MAX_GRAPHICS);
}

/// Dashes follow the outline and continue around corners; dots are discs at a fixed pitch;
/// solid lines and rectangles are one closed piece.
#[test]
fn line_styles_split_the_outline_into_pieces() {
    let point = |x, y| Point { x_nm: x, y_nm: y };
    let mut graphic = SheetGraphic {
        id: 1,
        shape: Shape::Rectangle { start: point(0, 0), end: point(10_000_000, 5_000_000) },
        stroke_width_nm: super::DEFAULT_STROKE_NM,
        style: LineStyle::Solid,
    };
    let solid = graphic.strokes();
    assert_eq!(solid.len(), 1);
    assert_eq!(solid[0].first(), solid[0].last(), "a rectangle closes");
    graphic.style = LineStyle::Dashed;
    let dashes = graphic.strokes();
    // A 30 mm outline in 1.651 mm periods.
    assert_eq!(dashes.len(), 19, "{dashes:?}");
    assert!(dashes.iter().any(|dash| dash.len() == 3), "a dash bends around a corner");
    assert!(dashes.iter().flatten().all(|p| p.x_nm == 0 || p.x_nm == 10_000_000 || p.y_nm == 0 || p.y_nm == 5_000_000));
    graphic.style = LineStyle::Dotted;
    let dots = graphic.strokes();
    assert_eq!(dots.len(), 60, "one dot every 0.508 mm");
    assert!(dots.iter().all(|dot| dot.len() == 2 && (dot[0].x_nm - dot[1].x_nm).abs() + (dot[0].y_nm - dot[1].y_nm).abs() <= 1));
}

/// The piece bound a view budgets with is never below the pieces it then strokes, for windows
/// at every offset and size across dashed and dotted lines and rectangles; solid lines have no
/// bound, and a window away from the drawing bounds it at zero.
#[test]
fn piece_bound_covers_the_pieces_within_every_window() {
    let point = |x, y| Point { x_nm: x, y_nm: y };
    let shapes = [
        Shape::Rectangle { start: point(0, 0), end: point(10_000_000, 5_000_000) },
        Shape::Line { points: vec![point(0, 0), point(7_000_000, 3_000_000), point(7_000_000, -4_000_000), point(-2_000_000, 1_000_000)] },
    ];
    for shape in shapes {
        for style in [LineStyle::Dashed, LineStyle::Dotted] {
            let graphic = SheetGraphic { id: 1, shape: shape.clone(), stroke_width_nm: super::DEFAULT_STROKE_NM, style };
            for size in [100_000, 1_000_000, 3_000_000, 20_000_000] {
                for x in (-6_000_000..12_000_000).step_by(700_000) {
                    for y in (-6_000_000..8_000_000).step_by(900_000) {
                        let window = [point(x, y), point(x + size, y + size)];
                        let (bound, pieces) = (graphic.pieces_within_bound(window).unwrap(), graphic.strokes_within(window).len());
                        assert!(bound >= pieces, "{style:?} {window:?}: bound {bound} below {pieces}");
                    }
                }
            }
            let far = [point(50_000_000, 50_000_000), point(60_000_000, 60_000_000)];
            assert_eq!(graphic.pieces_within_bound(far), Some(0));
            assert!(graphic.strokes_within(far).is_empty());
        }
        let solid = SheetGraphic { id: 1, shape, stroke_width_nm: super::DEFAULT_STROKE_NM, style: LineStyle::Solid };
        assert_eq!(solid.pieces_within_bound([point(0, 0), point(1, 1)]), None);
    }
}

/// The legacy single-document encoder cannot write drawings, so it refuses a sheet that holds
/// one instead of silently dropping it; the same sheet without drawings still encodes.
#[test]
fn diagnostic_encoding_refuses_drawings() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    assert!(crate::persistence::encode(crate::persistence::diagnostic_snapshot(s.snapshot().unwrap())).is_ok());
    draw(&mut s, sheet, json!({"kind":"line","points":[at(0, 0), at(4, 0)]}));
    let error = crate::persistence::encode(crate::persistence::diagnostic_snapshot(s.snapshot().unwrap())).unwrap_err();
    assert!(error.contains("sheet drawings"), "{error}");
}
