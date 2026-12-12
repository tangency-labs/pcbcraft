use crate::schematic::GRID_NM as G;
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

/// The inspected text records of one sheet, in their stable saved order.
fn texts(s: &Session, sheet: SheetTarget) -> Vec<Value> {
    s.project().unwrap().for_sheet(sheet).unwrap().inspect_schematic()["texts"].as_array().cloned().unwrap_or_default()
}

/// Place one note on a sheet and return its stable command identity.
fn place(s: &mut Session, sheet: SheetTarget, text: &str, x: i64, y: i64) -> String {
    apply(s, "schematic.place_text", json!({"sheet":sheet.id(),"text":text,"x_nm":x,"y_nm":y}));
    texts(s, sheet).last().unwrap()["id"].as_str().unwrap().to_owned()
}

/// A note is placed with its defaults, edited, rotated and deleted through shared commands;
/// each edit is one undo step, an unchanged edit records nothing and IDs stay stable.
#[test]
fn place_edit_rotate_and_delete_are_single_undo_steps() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let id = place(&mut s, sheet, "Supply 5 V", 10 * G, 4 * G);
    assert_eq!(
        texts(&s, sheet),
        vec![json!({"id":id,"text":"Supply 5 V","at":{"x_nm":10 * G,"y_nm":4 * G},"rotation":0,"height_nm":1_270_000,"align":"start"})]
    );
    let placed = s.revision();
    apply(&mut s, "schematic.set_text", json!({"id":id,"text":"Supply 5 V","x_nm":10 * G,"y_nm":4 * G}));
    assert_eq!(s.revision(), placed, "an unchanged edit records no history");
    apply(
        &mut s,
        "schematic.set_text",
        json!({"id":id,"text":"Input 12 V","x_nm":12 * G,"y_nm":4 * G,"rotation":90,"height_nm":2_000_000,"align":"middle"}),
    );
    assert_eq!(
        texts(&s, sheet),
        vec![json!({"id":id,"text":"Input 12 V","at":{"x_nm":12 * G,"y_nm":4 * G},"rotation":90,"height_nm":2_000_000,"align":"middle"})]
    );
    apply(&mut s, "schematic.delete_text", json!({"id":id}));
    assert!(texts(&s, sheet).is_empty());
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(texts(&s, sheet)[0]["text"], "Input 12 V");
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(texts(&s, sheet)[0]["text"], "Supply 5 V");
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(texts(&s, sheet)[0]["rotation"], 90);
    assert_eq!(texts(&s, sheet)[0]["id"], id);
}

/// What the library text check refuses, the sheet commands refuse too, as do quarter-turn,
/// alignment, coordinate, identity and revision errors. A refusal leaves the snapshot intact.
#[test]
fn invalid_edits_are_refused_atomically() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let id = place(&mut s, sheet, "Note", 0, 0);
    let before = s.snapshot().unwrap();
    let good = json!({"id":id,"text":"Note","x_nm":0,"y_nm":0,"expected_revision":s.revision()});
    for patch in [
        json!({"text":""}),
        json!({"text":"   "}),
        json!({"text":"\n\n"}),
        json!({"text":"Tab\there"}),
        json!({"text":"Lone\rreturn"}),
        json!({"text":"x".repeat(129)}),
        json!({"text":format!("ok\n{}", "x".repeat(129))}),
        json!({"rotation":45}),
        json!({"height_nm":99_999}),
        json!({"height_nm":10_000_001}),
        json!({"align":"left"}),
        json!({"x_nm":crate::schematic::MAX_CENTER_NM + 1}),
        json!({"id":"text-9999"}),
        json!({"id":"net-label-1"}),
        json!({"expected_revision":0}),
    ] {
        let mut params = good.clone();
        params.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
        assert!(s.apply("schematic.set_text", &params).is_err(), "{patch}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "{patch}");
    }
    let mut add = good.clone();
    add.as_object_mut().unwrap().remove("id");
    add["text"] = json!(" ");
    assert!(s.apply("schematic.place_text", &add).is_err());
    assert!(s.apply("schematic.delete_text", &json!({"id":"text-9999","expected_revision":s.revision()})).is_err());
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    // The longest accepted line is the library limit, 128 characters.
    add["text"] = json!("x".repeat(128));
    s.apply("schematic.place_text", &add).unwrap();
}

/// Commands accept line breaks: `\r\n` is read as `\n`, blank lines at either end are dropped
/// and a blank line inside is kept, but a tab or other control character at either end is
/// refused rather than dropped. The note keeps its limits on characters, lines and the
/// characters in a line, and a refusal changes nothing (#897).
#[test]
fn multi_line_text_is_tidied_and_bounded() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let stored = |s: &mut Session, text: &str| {
        let id = place(s, sheet, text, 0, 0);
        texts(s, sheet).iter().find(|t| t["id"] == id).unwrap()["text"].as_str().unwrap().to_owned()
    };
    assert_eq!(stored(&mut s, "First\r\nSecond\r\n"), "First\nSecond");
    assert_eq!(stored(&mut s, "\n \nA\n\n  B\n \n"), "A\n\n  B", "inner blank lines and indents are kept");
    assert_eq!(stored(&mut s, "Single"), "Single");
    let most = vec!["x"; sheet_text::MAX_LINES].join("\n");
    assert_eq!(stored(&mut s, &most), most);
    // 16 lines of 127 characters: 2047 characters with the line breaks.
    let longest = vec!["y".repeat(127); 16].join("\n");
    assert_eq!(longest.chars().count(), sheet_text::MAX_CHARS - 1);
    assert_eq!(stored(&mut s, &longest), longest);
    let before = s.snapshot().unwrap();
    for (text, reason) in [
        (vec!["x"; sheet_text::MAX_LINES + 1].join("\n"), "64 lines"),
        (vec!["y".repeat(128); 16].join("\n"), "2048 characters"),
        ("\n \n".to_owned(), "1–2048 characters"),
        // A control character on a blank-looking end line is refused, not dropped with the line.
        ("\t\nNote".to_owned(), "no other control characters"),
        ("Note\n\t".to_owned(), "no other control characters"),
        ("Note\r".to_owned(), "no other control characters"),
    ] {
        let error = s.apply("schematic.place_text", &json!({"text":text,"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }
    // A note whose later lines would leave the schematic area is refused as a whole.
    let edge = crate::schematic::MAX_CENTER_NM;
    let error =
        s.apply("schematic.place_text", &json!({"text":"fits\nleaves","x_nm":0,"y_nm":edge,"height_nm":10_000_000,"expected_revision":s.revision()}));
    assert!(error.unwrap_err().to_string().contains("outside the schematic area"));
    s.apply("schematic.place_text", &json!({"text":"fits","x_nm":0,"y_nm":edge,"height_nm":10_000_000,"expected_revision":s.revision()})).unwrap();
}

/// The lines of a note stack one pitch apart across the drawn lettering and turn with it:
/// below the anchor at 0°, right of it at 90°, above it at 180° and left of it at 270°, the
/// line nearest the anchor being the first below 180° and the last from 180°. Blank lines keep
/// their place but draw nothing; a single line sits on the anchor at every turn (#897).
#[test]
fn lines_stack_across_the_lettering_and_turn_with_the_note() {
    let p = |x_nm, y_nm| crate::schematic::Point { x_nm, y_nm };
    let note = |text: &str, rotation| sheet_text::Text {
        id: 1,
        text: text.into(),
        at: p(10 * G, 20 * G),
        rotation,
        height_nm: sheet_text::DEFAULT_HEIGHT_NM,
        align: crate::schematic::TextAlign::Start,
    };
    let d = 2 * sheet_text::line_pitch_nm(sheet_text::DEFAULT_HEIGHT_NM);
    assert_eq!(sheet_text::line_pitch_nm(sheet_text::DEFAULT_HEIGHT_NM), 2_044_700);
    for (rotation, a, c) in [
        (0, p(10 * G, 20 * G), p(10 * G, 20 * G + d)),
        (90, p(10 * G, 20 * G), p(10 * G + d, 20 * G)),
        (180, p(10 * G, 20 * G - d), p(10 * G, 20 * G)),
        (270, p(10 * G - d, 20 * G), p(10 * G, 20 * G)),
    ] {
        let text = note("a\n\nc", rotation);
        assert_eq!(text.lines(), [(a, "a"), (c, "c")], "{rotation}");
        assert_eq!(text.graphics().len(), 2, "the blank line draws nothing");
        assert!(text.validate().is_ok());
        assert_eq!(note("a", rotation).lines(), [(p(10 * G, 20 * G), "a")], "{rotation}");
    }
}

/// A multi-line note edits, rotates, mirrors, moves, copies and undoes as one object (#897).
#[test]
fn a_multi_line_note_edits_and_undoes_as_one_object() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let id = place(&mut s, sheet, "One line", 0, 0);
    apply(&mut s, "schematic.set_text", json!({"id":id,"text":"Two\nlines","x_nm":0,"y_nm":0,"rotation":90}));
    assert_eq!((texts(&s, sheet)[0]["text"].clone(), texts(&s, sheet)[0]["rotation"].clone()), (json!("Two\nlines"), json!(90)));
    let edited = s.revision();
    apply(&mut s, "schematic.set_text", json!({"id":id,"text":"Two\r\nlines\n","x_nm":0,"y_nm":0}));
    assert_eq!(s.revision(), edited, "the same text with other line endings is no change");
    let items = json!({"symbols":[],"wires":[],"texts":[id]});
    apply(&mut s, "schematic.move_items", json!({"items":items,"dx_nm":G,"dy_nm":G}));
    apply(&mut s, "schematic.mirror_items", json!({"items":items,"axis":"vertical"}));
    assert_eq!(texts(&s, sheet).len(), 1);
    assert_eq!(texts(&s, sheet)[0]["text"], "Two\nlines");
    let copied = s.execute("schematic.copy", &json!({"items":items,"expected_revision":s.revision()})).unwrap();
    apply(&mut s, "schematic.paste", json!({"text":copied["clipboard"],"x_nm":10 * G,"y_nm":10 * G}));
    assert_eq!(texts(&s, sheet).iter().map(|t| t["text"].clone()).collect::<Vec<_>>(), [json!("Two\nlines"), json!("Two\nlines")]);
    for _ in 0..4 {
        s.apply("edit.undo", &Value::Null).unwrap();
    }
    assert_eq!(texts(&s, sheet).len(), 1);
    assert_eq!((texts(&s, sheet)[0]["text"].clone(), texts(&s, sheet)[0]["rotation"].clone()), (json!("One line"), json!(0)));
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(texts(&s, sheet)[0]["text"], "Two\nlines");
}

/// Group commands treat selected notes like other items: move translates them, mirror flips
/// their anchor and keeps them readable, delete removes them, all as single undo steps.
#[test]
fn group_move_mirror_and_delete_include_selected_text() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let id = place(&mut s, sheet, "Note", 2 * G, 0);
    apply(&mut s, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let symbol = s.project().unwrap().symbols()[0].id();
    let items = json!({"symbols":[symbol],"wires":[],"texts":[id]});
    apply(&mut s, "schematic.move_items", json!({"items":items,"dx_nm":G,"dy_nm":2 * G}));
    assert_eq!(texts(&s, sheet)[0]["at"], json!({"x_nm":3 * G,"y_nm":2 * G}));
    assert_eq!(s.project().unwrap().symbols()[0].position, crate::schematic::Point { x_nm: G, y_nm: 2 * G });
    apply(&mut s, "schematic.mirror_items", json!({"items":{"symbols":[],"wires":[],"texts":[id]},"axis":"horizontal"}));
    let mirrored = &texts(&s, sheet)[0];
    assert_eq!(mirrored["at"], json!({"x_nm":3 * G,"y_nm":2 * G}), "a lone note mirrors about its own anchor");
    assert_eq!(mirrored["align"], "end", "the mirrored note still reads left to right");
    apply(&mut s, "schematic.delete_items", json!({"items":{"symbols":[],"wires":[],"texts":[id]}}));
    assert!(texts(&s, sheet).is_empty());
    assert_eq!(s.project().unwrap().symbols().len(), 1);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(texts(&s, sheet).len(), 1);
    let stale = json!({"items":{"symbols":[],"wires":[],"texts":["text-9999"]},"dx_nm":G,"dy_nm":0,"expected_revision":s.revision()});
    assert!(s.apply("schematic.move_items", &stale).is_err());
}

/// A lone note mirrors about its exact anchor on either axis, also off the grid, so the
/// lettering flips sides without the anchor moving to a grid-snapped pivot.
#[test]
fn mirroring_one_off_grid_note_keeps_its_exact_anchor() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let at = json!({"x_nm":300_000,"y_nm":-700_000});
    let id = place(&mut s, sheet, "Off grid", 300_000, -700_000);
    for axis in ["horizontal", "vertical"] {
        apply(&mut s, "schematic.mirror_items", json!({"items":{"symbols":[],"wires":[],"texts":[id]},"axis":axis}));
        assert_eq!(texts(&s, sheet)[0]["at"], at, "{axis}");
    }
}

/// Copy and paste carry notes to another sheet with new IDs, the paste rotation turning them,
/// and cut removes them from the source. Each paste is one undo step.
#[test]
fn copy_cut_and_paste_carry_text_across_sheets() {
    let mut s = session();
    let main = s.project().unwrap().sheet_target();
    apply(&mut s, sheets::CREATE_SHEET, json!({"name":"Second"}));
    let second = s.project().unwrap().sheets().nth(1).unwrap().target;
    let id = place(&mut s, main, "Copied note", 4 * G, 0);
    let items = json!({"symbols":[],"wires":[],"texts":[id]});
    let copied = s.execute("schematic.copy", &json!({"sheet":main.id(),"items":items,"expected_revision":s.revision()})).unwrap();
    let clipboard = copied["clipboard"].as_str().unwrap().to_owned();
    apply(&mut s, "schematic.paste", json!({"sheet":second.id(),"text":clipboard,"x_nm":10 * G,"y_nm":10 * G,"rotation":90}));
    let pasted = texts(&s, second);
    assert_eq!(pasted.len(), 1);
    assert_ne!(pasted[0]["id"], json!(id));
    assert_eq!(pasted[0]["text"], "Copied note");
    assert_eq!(pasted[0]["at"], json!({"x_nm":10 * G,"y_nm":10 * G}));
    assert_eq!(pasted[0]["rotation"], 90);
    assert_eq!(texts(&s, main).len(), 1);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(texts(&s, second).is_empty());
    apply(&mut s, "schematic.cut", json!({"sheet":main.id(),"items":items}));
    assert!(texts(&s, main).is_empty());
}

/// The paste preview places a note by the committed paste's rule: at a point and quarter turn
/// it shows the note where clicking there commits it, and it refuses what the paste refuses.
#[test]
fn paste_preview_shows_notes_where_the_paste_commits_them() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let id = place(&mut s, sheet, "Preview me", 4 * G, 0);
    let items = json!({"symbols":[],"wires":[],"texts":[id]});
    let copied = s.execute("schematic.copy", &json!({"sheet":sheet.id(),"items":items,"expected_revision":s.revision()})).unwrap();
    let clipboard = copied["clipboard"].as_str().unwrap().to_owned();
    let at = crate::schematic::Point { x_nm: 10 * G, y_nm: 10 * G };
    let fragment = crate::clipboard::Fragment::from_text(&clipboard).unwrap();
    let preview = fragment.preview(s.project().unwrap(), s.next_object_id().unwrap(), &crate::clipboard::PasteOptions::default()).unwrap();
    let shown = preview.at(at, 1).unwrap().texts().last().unwrap().clone();
    apply(&mut s, "schematic.paste", json!({"sheet":sheet.id(),"text":clipboard,"x_nm":at.x_nm,"y_nm":at.y_nm,"rotation":90}));
    let committed = s.project().unwrap().texts().last().unwrap().clone();
    assert_eq!((committed.at, committed.rotation), (at, 90));
    assert_eq!((shown.at, shown.rotation), (committed.at, committed.rotation), "the preview matches the commit");
    let outside = crate::schematic::Point { x_nm: crate::schematic::MAX_CENTER_NM + G, y_nm: 0 };
    assert!(preview.at(outside, 0).is_err(), "a note outside the schematic area is refused, as the paste refuses it");
}

/// Notes are an optional `texts` record in the current sheet format: a sheet with notes reopens
/// to the same bytes, sheets without notes keep their exact bytes, and deleting the last note
/// keeps the format and restores the sheet's earlier bytes. A line break writes sheet format 14
/// until the note is a single line again.
#[test]
fn storage_round_trip_keeps_sheets_without_text_unchanged() {
    let mut s = session();
    let main = s.project().unwrap().sheet_target();
    apply(&mut s, sheets::CREATE_SHEET, json!({"name":"Second"}));
    let second = s.project().unwrap().sheets().nth(1).unwrap().target;
    let before = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let id = place(&mut s, main, "Saved note", G, G);
    let docs = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let main_path = format!("sheets/{}.json", main.id());
    let second_path = format!("sheets/{}.json", second.id());
    assert_eq!(
        docs.iter().filter(|(k, v)| before.get(*k) != Some(*v)).map(|(k, _)| k.as_str()).collect::<Vec<_>>(),
        vec!["project.json", &main_path]
    );
    let saved = String::from_utf8(docs[&main_path].clone()).unwrap();
    assert!(saved.contains("\"format\": \"pcbcraft-sheet/10\""), "{saved}");
    // A second line is an escaped line break inside the same record line (#897).
    let lines = saved.lines().count();
    apply(&mut s, "schematic.set_text", json!({"sheet":main.id(),"id":id,"text":"Saved note\nsecond line","x_nm":G,"y_nm":G}));
    let multi = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let multi_sheet = String::from_utf8(multi[&main_path].clone()).unwrap();
    assert!(multi_sheet.contains(r#""text":"Saved note\nsecond line""#), "{multi_sheet}");
    assert!(multi_sheet.contains("\"format\": \"pcbcraft-sheet/14\""), "a multi-line note needs format 14: {multi_sheet}");
    assert_eq!(multi[&second_path], docs[&second_path], "other sheets keep their format");
    assert_eq!(multi_sheet.lines().count(), lines);
    assert_eq!(persistence::encode_documents(persistence::decode_documents(&multi).unwrap()).unwrap(), multi);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(persistence::encode_documents(s.snapshot().unwrap()).unwrap(), docs, "undo restores the single-line bytes");
    assert!(saved.contains("\"texts\": [\n"), "{saved}");
    assert!(String::from_utf8(docs[&second_path].clone()).unwrap().contains(crate::persistence::CURRENT_SHEET_FORMAT));
    let reopened = persistence::decode_documents(&docs).unwrap();
    assert_eq!(persistence::encode_documents(reopened.clone()).unwrap(), docs, "a no-op save keeps every byte");
    assert_eq!(reopened.for_sheet(main).unwrap().inspect_schematic()["texts"], json!(texts(&s, main)));
    let packed = persistence::encode_packed(reopened).unwrap();
    assert_eq!(persistence::encode_documents(persistence::decode_packed(&packed).unwrap().project).unwrap(), docs);
    apply(&mut s, "schematic.delete_text", json!({"sheet":main.id(),"id":id}));
    let cleared = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(cleared[&main_path], before[&main_path], "removing the last note keeps format 10 and its bytes");
}

/// The reader accepts notes only in the current sheet formats, as a non-empty optional record,
/// line breaks only in format 14, which needs one, and checks every record with the same rules
/// as the commands before adopting anything.
#[test]
fn reader_refuses_misplaced_or_invalid_text_records() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    place(&mut s, sheet, "Note", 0, 0);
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
    assert!(edit(&|v| v["format"] = json!("pcbcraft-sheet/9")).unwrap_err().contains("text notes"), "older formats cannot carry notes");
    assert!(edit(&|v| v["texts"] = json!([])).unwrap_err().contains("text notes"), "an empty record is never written");
    let multi_line = |v: &mut Value| v["texts"][0]["text"] = json!("Note\nsecond line");
    for format in ["pcbcraft-sheet/10", "pcbcraft-sheet/11"] {
        let refused = edit(&|v| {
            multi_line(v);
            v["format"] = json!(format);
        });
        assert!(refused.unwrap_err().contains("require sheet format 14"), "{format} cannot carry a line break");
    }
    assert!(edit(&|v| v["format"] = json!("pcbcraft-sheet/14")).unwrap_err().contains("formats 14 and 16 require one"));
    assert!(
        edit(&|v| {
            multi_line(v);
            v["format"] = json!("pcbcraft-sheet/14");
        })
        .is_ok()
    );
    assert!(
        edit(&|v| {
            v.as_object_mut().unwrap().remove("texts");
        })
        .is_ok(),
        "a sheet without notes has no texts record"
    );
    for (key, value) in [
        ("text", json!("")),
        ("text", json!("a\tb")),
        ("text", json!("a\r\nb")),
        ("text", json!("a\n")),
        ("text", json!("\na")),
        ("rotation", json!(45)),
        ("height_nm", json!(0)),
        ("id", json!(0)),
        ("align", json!("left")),
        ("unknown", json!(true)),
    ] {
        assert!(edit(&|v| v["texts"][0][key] = value.clone()).is_err(), "{key}");
    }
    assert!(
        edit(&|v| {
            let first = v["texts"][0].clone();
            v["texts"].as_array_mut().unwrap().push(first);
        })
        .is_err(),
        "duplicate IDs are refused"
    );
    assert!(edit(&|v| v["format"] = json!("pcbcraft-sheet/18")).unwrap_err().contains("saved by a newer PCBCraft"));
}

/// A sheet holds at most 256 notes; the next placement is refused without changing anything.
#[test]
fn per_sheet_text_limit_is_enforced() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    for i in 0..256 {
        apply(&mut s, "schematic.place_text", json!({"text":format!("N{i}"),"x_nm":0,"y_nm":i * G}));
    }
    let before = s.snapshot().unwrap();
    let error = s.apply("schematic.place_text", &json!({"text":"one more","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap_err();
    assert!(matches!(error, CommandError::CapExceeded(_)), "{error}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(texts(&s, sheet).len(), 256);
}

/// Move to New Sheet carries selected notes to the new child sheet with their identities.
#[test]
fn move_to_new_sheet_carries_selected_text() {
    let mut s = session();
    let main = s.project().unwrap().sheet_target();
    apply(&mut s, PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let symbol = s.project().unwrap().symbols()[0].id();
    let moved = place(&mut s, main, "Goes along", 0, 4 * G);
    place(&mut s, main, "Stays", 0, 8 * G);
    apply(&mut s, "schematic.split_sheet", json!({"items":{"symbols":[symbol],"wires":[],"texts":[moved]},"name":"Child"}));
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "Child").unwrap().target;
    assert_eq!(texts(&s, child).iter().map(|t| t["id"].clone()).collect::<Vec<_>>(), vec![json!(moved)]);
    assert_eq!(texts(&s, main).iter().map(|t| t["text"].clone()).collect::<Vec<_>>(), vec![json!("Stays")]);
    // The command moves circuitry; notes alone are refused with a reason that names them.
    let stays = texts(&s, main)[0]["id"].clone();
    let revision = s.revision();
    let refused = s
        .apply(
            "schematic.split_sheet",
            &json!({"items":{"symbols":[],"wires":[],"texts":[stays]},"name":"Notes","sheet":main.id(),"expected_revision":revision}),
        )
        .unwrap_err()
        .to_string();
    assert!(refused.contains("Text notes move to a new sheet only with a symbol or net label"), "{refused}");
    assert_eq!(s.revision(), revision);
}
