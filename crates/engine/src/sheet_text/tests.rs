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
        json!({"text":"Two\nlines"}),
        json!({"text":"x".repeat(129)}),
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
    // The longest accepted text is the library limit, 128 characters.
    add["text"] = json!("x".repeat(128));
    s.apply("schematic.place_text", &add).unwrap();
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
/// keeps the format and restores the sheet's earlier bytes.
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
/// and checks every record with the same rules as the commands before adopting anything.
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
    assert!(edit(&|v| v["format"] = json!("pcbcraft-sheet/12")).unwrap_err().contains("saved by a newer PCBCraft"));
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
