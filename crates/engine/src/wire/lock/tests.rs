use std::sync::Arc;

use serde_json::{Value, json};

use super::*;
use crate::{CommandError, DRAW_WIRE, persistence, schematic::GRID_NM, schematic::Point};

/// Build a model point in schematic grid units.
fn p(x: i64, y: i64) -> Point {
    Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM }
}

/// Open an empty project through the production command path.
fn session() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Locks"})).unwrap();
    s
}

/// Draw a free-ended wire as authored and return its ID.
fn draw(s: &mut Session, from: Point, bends: &[Point], to: Point) -> String {
    s.apply(DRAW_WIRE, &json!({"from":from,"to":to,"bends":bends,"auto_heal":false,"expected_revision":s.revision()})).unwrap();
    s.project().unwrap().wires().last().unwrap().id()
}

/// Lock or unlock the named wires at the current revision.
fn set_locked(s: &mut Session, ids: &[&str], locked: bool) -> Result<u64, CommandError> {
    s.apply(SET_WIRES_LOCKED, &json!({"items":{"symbols":[],"wires":ids},"locked":locked,"expected_revision":s.revision()}))
}

/// Whether the named wire is locked in the current snapshot.
fn is_locked(s: &Session, id: &str) -> bool {
    s.project().unwrap().wires().iter().find(|wire| wire.id() == id).unwrap().locked()
}

/// Locking is one undo step that inspection reports, repeating it is a no-op, and unlocking
/// clears it again.
#[test]
fn lock_and_unlock_are_single_undo_steps() {
    let mut s = session();
    let first = draw(&mut s, p(0, 0), &[], p(10, 0));
    let second = draw(&mut s, p(0, 4), &[], p(10, 4));
    let before = s.snapshot().unwrap();
    let revision = s.revision();

    set_locked(&mut s, &[&first, &second], true).unwrap();
    assert_eq!(s.revision(), revision + 1);
    assert!(is_locked(&s, &first) && is_locked(&s, &second));
    let wires = s.inspect()["project"]["schematic"]["wires"].clone();
    assert_eq!(wires[0]["locked"], true);
    assert_eq!(s.project().unwrap().connectivity().nets, before.connectivity().nets);

    set_locked(&mut s, &[&first], true).unwrap();
    assert_eq!(s.revision(), revision + 1, "locking a locked wire changes nothing");

    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    s.apply("edit.redo", &Value::Null).unwrap();
    set_locked(&mut s, &[&first], false).unwrap();
    assert!(!is_locked(&s, &first) && is_locked(&s, &second));
    assert!(s.inspect()["project"]["schematic"]["wires"][0].get("locked").is_none(), "an unlocked wire omits the field");
}

/// Unknown IDs, an empty or mixed selection and a stale revision are refused without a change.
#[test]
fn unknown_or_mixed_selections_are_refused() {
    let mut s = session();
    let wire = draw(&mut s, p(0, 0), &[], p(10, 0));
    let before = s.snapshot().unwrap();
    let revision = s.revision();

    assert!(matches!(set_locked(&mut s, &[&wire, "wire-999"], true), Err(CommandError::NotFound(_))));
    assert!(set_locked(&mut s, &[], true).is_err());
    let mixed = json!({"items":{"symbols":["symbol-1"],"wires":[wire]},"locked":true,"expected_revision":revision});
    assert!(s.apply(SET_WIRES_LOCKED, &mixed).is_err());
    let stale = json!({"items":{"symbols":[],"wires":[wire]},"locked":true,"expected_revision":revision + 7});
    assert!(matches!(s.apply(SET_WIRES_LOCKED, &stale), Err(CommandError::StaleRevision { .. })));
    let missing = json!({"items":{"symbols":[],"wires":[wire]},"expected_revision":revision});
    assert!(s.apply(SET_WIRES_LOCKED, &missing).is_err(), "locked is required");
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// The lock survives save and reopen, a lock-only edit changes just that wire's line, and
/// unlocking restores the earlier bytes exactly.
#[test]
fn lock_round_trips_and_unlocked_saves_keep_their_bytes() {
    let mut s = session();
    let first = draw(&mut s, p(0, 0), &[p(4, 0), p(4, 2)], p(10, 2));
    draw(&mut s, p(0, 6), &[], p(10, 6));
    let sheet = s.project().unwrap().sheet_target();
    let path = format!("sheets/{}.json", sheet.id());
    let unlocked = persistence::encode_documents(s.snapshot().unwrap()).unwrap();

    set_locked(&mut s, &[&first], true).unwrap();
    let locked = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(locked.iter().filter(|(k, v)| unlocked.get(*k) != Some(*v)).map(|(k, _)| k.as_str()).collect::<Vec<_>>(), vec![path.as_str()]);
    let (before, after) = (String::from_utf8(unlocked[&path].clone()).unwrap(), String::from_utf8(locked[&path].clone()).unwrap());
    assert_eq!(before.lines().count(), after.lines().count());
    let changed: Vec<_> = before.lines().zip(after.lines()).filter(|(a, b)| a != b).map(|(_, b)| b).collect();
    let wire_line = |line: &&str| line.contains("\"locked\":true") && line.contains(&format!("\"id\":{}", &first["wire-".len()..]));
    assert_eq!(changed.len(), 2, "only the format and the locked wire's line change: {changed:?}");
    assert!(changed.iter().any(|line| line.contains("\"pcbcraft-sheet/12\"")), "{changed:?}");
    assert!(changed.iter().any(wire_line), "{changed:?}");

    let reopened = persistence::decode_documents(&locked).unwrap();
    assert!(reopened.wires().iter().find(|wire| wire.id() == first).unwrap().locked());
    assert_eq!(persistence::encode_documents(reopened.clone()).unwrap(), locked, "a no-op save keeps every byte");
    let packed = persistence::encode_packed(reopened).unwrap();
    assert_eq!(persistence::encode_documents(persistence::decode_packed(&packed).unwrap().project).unwrap(), locked);

    set_locked(&mut s, &[&first], false).unwrap();
    assert_eq!(persistence::encode_documents(s.snapshot().unwrap()).unwrap(), unlocked, "unlocking restores the earlier bytes");
}

/// The reader accepts a lock only in sheet/12, sheet/16, sheet/17 or sheet/20, which require one, and never an explicit false, so older builds refuse a
/// locked sheet by its format; the legacy single document cannot save one.
#[test]
fn older_formats_refuse_wire_locks() {
    let mut s = session();
    let wire = draw(&mut s, p(0, 0), &[], p(10, 0));
    set_locked(&mut s, &[&wire], true).unwrap();
    let docs = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let path = format!("sheets/{}.json", s.project().unwrap().sheet_target().id());
    let edit = |change: &dyn Fn(&mut Value)| {
        let mut bad = docs.clone();
        let mut value: Value = serde_json::from_slice(&bad[&path]).unwrap();
        change(&mut value);
        bad.insert(path.clone(), serde_json::to_vec(&value).unwrap());
        persistence::decode_documents(&bad)
    };
    assert!(edit(&|_| {}).is_ok());
    for older in ["pcbcraft-sheet/9", "pcbcraft-sheet/10"] {
        assert!(edit(&|v| v["format"] = json!(older)).unwrap_err().contains("wire locks"), "{older}");
    }
    // Format 11 needs a parent pin position, which this sheet lacks; that refusal comes first.
    assert!(edit(&|v| v["format"] = json!("pcbcraft-sheet/11")).unwrap_err().contains("format 11 requires a position"));
    assert!(edit(&|v| v["wires"][0].as_object_mut().unwrap().remove("locked").map(|_| ()).unwrap()).unwrap_err().contains("wire locks"));
    assert!(edit(&|v| v["wires"][0]["locked"] = json!("yes")).is_err());
    assert!(edit(&|v| v["wires"][0]["locked"] = json!(null)).is_err());
    // An explicit false is refused, in sheet/12 and in a format that predates locks.
    assert!(edit(&|v| v["wires"][0]["locked"] = json!(false)).unwrap_err().contains("omitted"));
    assert!(
        edit(&|v| {
            v["format"] = json!("pcbcraft-sheet/10");
            v["wires"][0]["locked"] = json!(false);
        })
        .unwrap_err()
        .contains("omitted")
    );
    assert!(persistence::encode_file(s.snapshot().unwrap(), persistence::Encoding::Json).unwrap_err().contains("wire locks"));
}

/// The writer picks the oldest sheet format that expresses the sheet: a locked wire beside a
/// multi-line note saves as sheet/16 and reopens to the same bytes, while locks alone keep
/// sheet/12 and multi-line notes alone keep sheet/14. Removing the last line break returns a
/// locked sheet to sheet/12, and unlocking writes sheet/14 again with the bytes saved before
/// the lock. The reader requires both features in sheet/16 and refuses either one in the other
/// single-feature format, so every sheet has one canonical header.
#[test]
fn locks_and_multi_line_notes_save_as_sheet_format_16() {
    let mut s = session();
    let wire = draw(&mut s, p(0, 0), &[], p(10, 0));
    let sheet = s.project().unwrap().sheet_target();
    let path = format!("sheets/{}.json", sheet.id());
    let header = |docs: &persistence::Documents| {
        let value: Value = serde_json::from_slice(&docs[&path]).unwrap();
        value["format"].as_str().unwrap().to_owned()
    };
    let at = p(0, 4);
    s.apply(
        crate::sheet_text::ADD,
        &json!({"sheet":sheet.id(),"text":"First\nsecond","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":s.revision()}),
    )
    .unwrap();
    let note = s.project().unwrap().for_sheet(sheet).unwrap().inspect_schematic()["texts"][0]["id"].as_str().unwrap().to_owned();
    let multi_line = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(header(&multi_line), "pcbcraft-sheet/14", "multi-line notes alone keep sheet/14");

    set_locked(&mut s, &[&wire], true).unwrap();
    let both = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let saved = String::from_utf8(both[&path].clone()).unwrap();
    assert_eq!(header(&both), "pcbcraft-sheet/16", "a lock beside a line break selects sheet/16: {saved}");
    assert!(saved.contains(r#""text":"First\nsecond""#) && saved.contains(r#""locked":true"#), "{saved}");
    let reopened = persistence::decode_documents(&both).unwrap();
    assert!(reopened.wires().iter().find(|w| w.id() == wire).unwrap().locked());
    assert_eq!(persistence::encode_documents(reopened.clone()).unwrap(), both, "a no-op save keeps every byte");
    let packed = persistence::encode_packed(reopened).unwrap();
    assert_eq!(persistence::encode_documents(persistence::decode_packed(&packed).unwrap().project).unwrap(), both);

    // Neither single-feature format may carry both features.
    for single in ["pcbcraft-sheet/12", "pcbcraft-sheet/14"] {
        let mut relabelled = both.clone();
        relabelled.insert(path.clone(), saved.replace("pcbcraft-sheet/16", single).into_bytes());
        let error = persistence::decode_documents(&relabelled).unwrap_err();
        let expected = if single.ends_with("/12") { "multi-line text notes" } else { "wire locks" };
        assert!(error.contains(expected), "{single} refuses the other feature: {error}");
    }
    // Sheet/16 requires both features.
    let edit = |change: &dyn Fn(&mut Value)| {
        let mut bad = both.clone();
        let mut value: Value = serde_json::from_slice(&bad[&path]).unwrap();
        change(&mut value);
        bad.insert(path.clone(), serde_json::to_vec(&value).unwrap());
        persistence::decode_documents(&bad)
    };
    let unlocked = |v: &mut Value| {
        for wire in v["wires"].as_array_mut().unwrap() {
            wire.as_object_mut().unwrap().remove("locked");
        }
    };
    assert!(edit(&unlocked).unwrap_err().contains("wire locks"), "sheet/16 requires a locked wire");
    assert!(edit(&|v| v["texts"][0]["text"] = json!("First")).unwrap_err().contains("multi-line text notes"), "sheet/16 requires a line break");
    assert!(edit(&|v| v["format"] = json!("pcbcraft-sheet/21")).unwrap_err().contains("saved by a newer PCBCraft"));

    s.apply(
        crate::sheet_text::SET,
        &json!({"sheet":sheet.id(),"id":note,"text":"First","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":s.revision()}),
    )
    .unwrap();
    let single = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(header(&single), "pcbcraft-sheet/12", "locks alone keep sheet/12");
    assert_eq!(persistence::encode_documents(persistence::decode_documents(&single).unwrap()).unwrap(), single);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(persistence::encode_documents(s.snapshot().unwrap()).unwrap(), both, "restoring the line break writes sheet/16 again");

    set_locked(&mut s, &[&wire], false).unwrap();
    assert_eq!(persistence::encode_documents(s.snapshot().unwrap()).unwrap(), multi_line, "unlocking writes sheet/14 and its earlier bytes");
}

/// A locked wire beside a bus saves as sheet/17 and reopens to the same bytes, while a bus alone
/// keeps sheet/15 and unlocking restores its earlier bytes. The reader refuses a lock in sheet/15,
/// a bus in sheet/12 or sheet/16, sheet/17 without either feature and a newer format, so every
/// sheet has one canonical header.
#[test]
fn locks_beside_buses_save_as_sheet_format_17() {
    let mut s = session();
    let wire = draw(&mut s, p(0, 0), &[], p(10, 0));
    let sheet = s.project().unwrap().sheet_target();
    let path = format!("sheets/{}.json", sheet.id());
    let header = |docs: &persistence::Documents| {
        let value: Value = serde_json::from_slice(&docs[&path]).unwrap();
        value["format"].as_str().unwrap().to_owned()
    };
    s.apply(crate::buses::DRAW, &json!({"points":[p(0, 20), p(20, 20)],"expected_revision":s.revision()})).unwrap();
    let bus_only = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(header(&bus_only), "pcbcraft-sheet/15", "a bus alone keeps sheet/15");

    set_locked(&mut s, &[&wire], true).unwrap();
    let both = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let saved = String::from_utf8(both[&path].clone()).unwrap();
    assert_eq!(header(&both), "pcbcraft-sheet/17", "a lock beside a bus selects sheet/17: {saved}");
    assert!(saved.contains(r#""locked":true"#) && saved.contains("\"buses\": [\n"), "{saved}");
    let reopened = persistence::decode_documents(&both).unwrap();
    assert!(reopened.wires().iter().find(|w| w.id() == wire).unwrap().locked());
    assert_eq!(persistence::encode_documents(reopened).unwrap(), both, "a no-op save keeps every byte");

    let edit = |docs: &persistence::Documents, change: &dyn Fn(&mut Value)| {
        let mut bad = docs.clone();
        let mut value: Value = serde_json::from_slice(&bad[&path]).unwrap();
        change(&mut value);
        bad.insert(path.clone(), serde_json::to_vec(&value).unwrap());
        persistence::decode_documents(&bad)
    };
    let relabel = |format: &'static str| move |v: &mut Value| v["format"] = json!(format);
    assert!(edit(&both, &relabel("pcbcraft-sheet/15")).unwrap_err().contains("wire locks"), "sheet/15 refuses a lock");
    for format in ["pcbcraft-sheet/12", "pcbcraft-sheet/16"] {
        assert!(edit(&both, &relabel(format)).unwrap_err().contains("require sheet format 15"), "{format} refuses a bus");
    }
    let unlocked = |v: &mut Value| {
        for wire in v["wires"].as_array_mut().unwrap() {
            wire.as_object_mut().unwrap().remove("locked");
        }
    };
    assert!(edit(&both, &unlocked).unwrap_err().contains("wire locks"), "sheet/17 requires a locked wire");
    let without_bus = |v: &mut Value| {
        v.as_object_mut().unwrap().remove("buses");
    };
    assert!(edit(&both, &without_bus).unwrap_err().contains("requires a bus or bus entry"), "sheet/17 requires a bus record");
    assert!(edit(&both, &relabel("pcbcraft-sheet/21")).unwrap_err().contains("saved by a newer PCBCraft"));

    set_locked(&mut s, &[&wire], false).unwrap();
    assert_eq!(persistence::encode_documents(s.snapshot().unwrap()).unwrap(), bus_only, "unlocking writes sheet/15 and its earlier bytes");
}

/// Copy and paste carry the lock to the pasted wire, which gets a new ID.
#[test]
fn pasted_copies_keep_the_lock() {
    let mut s = session();
    let wire = draw(&mut s, p(0, 0), &[p(4, 0), p(4, 2)], p(10, 2));
    set_locked(&mut s, &[&wire], true).unwrap();
    let items = json!({"symbols":[],"wires":[wire]});
    let copied = s.execute("schematic.copy", &json!({"items":items,"expected_revision":s.revision()})).unwrap();
    let text = copied["clipboard"].as_str().unwrap().to_owned();
    s.apply("schematic.paste", &json!({"text":text,"x_nm":p(0, 10).x_nm,"y_nm":p(0, 10).y_nm,"expected_revision":s.revision()})).unwrap();
    let pasted = s.project().unwrap().wires().last().unwrap().clone();
    assert_ne!(pasted.id(), wire);
    assert!(pasted.locked());
}
