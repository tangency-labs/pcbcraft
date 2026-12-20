//! Ranked alternate manufacturer parts: one bulk edit over components, kept in order with their
//! notes through save and reopen, under the project format that requires them.
use super::fields::{fixture, run};
use crate::{
    CommandError, Session,
    persistence::{Documents, ENTRY_POINT, decode_documents, encode_documents},
};
use serde_json::{Value, json};

/// The project format that holds alternates.
const FORMAT: &str = "pcbcraft-project/76";

fn vishay() -> Value {
    json!({"manufacturer":"Vishay","mpn":"CRCW040210K0FKED","note":"same size, 1% only"})
}

fn panasonic() -> Value {
    json!({"manufacturer":"Panasonic","mpn":"ERJ-2RKF1002X"})
}

/// The `component-N` IDs of the fixture's first two resistors.
fn resistors(s: &Session) -> [String; 2] {
    let rows = s.inspect()["project"]["components"].as_array().unwrap().clone();
    [rows[0]["id"].as_str().unwrap().to_owned(), rows[1]["id"].as_str().unwrap().to_owned()]
}

/// One component's alternates as `part.inspect_fields` lists them; absent when it has none.
fn listed(s: &mut Session, component: &str) -> Value {
    let rows = s.execute("part.inspect_fields", &json!({})).unwrap()["components"].clone();
    rows.as_array().unwrap().iter().find(|row| row["component"] == component).unwrap()["alternates"].clone()
}

fn entry(docs: &Documents) -> Value {
    serde_json::from_slice(&docs[ENTRY_POINT]).unwrap()
}

/// Change the saved entry point and check the named refusal, not merely that decoding failed.
fn refused(docs: &Documents, change: impl FnOnce(&mut Value), reason: &str) {
    let mut value = entry(docs);
    change(&mut value);
    let mut altered = docs.clone();
    altered.insert(ENTRY_POINT.into(), serde_json::to_vec_pretty(&value).unwrap());
    let error = decode_documents(&altered).unwrap_err();
    assert!(error.contains(reason), "expected {reason:?}, got {error:?}");
}

/// Two components get the same ranked list in one row each: a dry run lists the change and edits
/// nothing, the edit is one undo step, and save and reopen keep the order and the notes.
#[test]
fn alternates_on_a_group_are_one_undo_step_and_reopen_in_order() {
    let mut s = fixture();
    let [r1, r2] = resistors(&s);
    let plain = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let edits = json!([{"component":r1,"alternates":[vishay(),panasonic()]},{"component":r2,"alternates":[vishay(),panasonic()]}]);

    let preview = run(&mut s, edits.clone(), true).unwrap();
    assert_eq!(s.revision(), revision, "a dry run edits nothing");
    assert_eq!(listed(&mut s, &r1), Value::Null);
    let applied = run(&mut s, edits, false).unwrap();
    assert_eq!(applied["changes"], preview["changes"]);
    assert_eq!(applied["changes"][0]["field"], "alternates");
    assert_eq!(applied["changes"][0]["old"], json!([]));
    assert_eq!(applied["changes"][0]["new"], json!([vishay(), panasonic()]));
    assert_eq!(applied["changes"].as_array().unwrap().len(), 2);
    assert_eq!(s.revision(), revision + 1);
    for component in [&r1, &r2] {
        assert_eq!(listed(&mut s, component), json!([vishay(), panasonic()]));
    }
    assert_eq!(s.inspect()["project"]["components"][0]["alternates"], json!([vishay(), panasonic()]));

    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(entry(&saved)["format"], FORMAT);
    assert_eq!(entry(&saved)["components"][0]["alternates"], json!([vishay(), panasonic()]));
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(listed(&mut reopened, &r1), json!([vishay(), panasonic()]));
    assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), saved, "a save after reopening changes nothing");

    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), plain, "undo restores the earlier files");
    s.apply("edit.redo", &Value::Null).unwrap();
    run(&mut s, json!([{"component":r1,"alternates":[]},{"component":r2,"alternates":[]}]), false).unwrap();
    assert_eq!(listed(&mut s, &r1), Value::Null);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), plain, "clearing the last list returns to the earlier format");
}

/// Text is trimmed and an empty note is no note. A blank or missing part number or manufacturer,
/// a repeated part, too many alternates, null and unknown members are refused, and nothing changes.
#[test]
fn bad_alternate_lists_are_refused_and_nothing_changes() {
    let mut s = fixture();
    let [r1, _] = resistors(&s);
    run(&mut s, json!([{"component":r1,"alternates":[{"manufacturer":" Vishay ","mpn":" CRCW040210K0FKED ","note":" "}]}]), false).unwrap();
    assert_eq!(listed(&mut s, &r1), json!([{"manufacturer":"Vishay","mpn":"CRCW040210K0FKED"}]));
    let revision = s.revision();
    let too_many: Vec<_> = (0..17).map(|n| json!({"manufacturer":"Yageo","mpn":format!("RC{n}")})).collect();
    for (alternates, reason) in [
        (json!([{"manufacturer":"Vishay","mpn":" "}]), "part number"),
        (json!([{"manufacturer":"","mpn":"CRCW040210K0FKED"}]), "manufacturer"),
        (json!([{"mpn":"CRCW040210K0FKED"}]), "rows take"),
        (json!([vishay(), {"manufacturer":"VISHAY","mpn":"crcw040210k0fked"}]), "more than once"),
        (json!(too_many), "at most 16"),
        (json!([{"manufacturer":"Vishay","mpn":"CRCW040210K0FKED","stock":3}]), "rows take"),
        (json!([{"manufacturer":"Vishay","mpn":"CRCW\u{7}"}]), "single-line"),
        (Value::Null, "no null members"),
    ] {
        let error = run(&mut s, json!([{"component":r1,"alternates":alternates}]), false).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)), "{error}");
        assert!(error.to_string().contains(reason), "expected {reason:?}: {error}");
        assert_eq!(s.revision(), revision);
    }
}

/// Alternates are read only under their format, and that format requires them; a saved list is
/// nonempty, valid and in the shape the writer uses.
#[test]
fn saved_alternates_need_their_project_format() {
    let mut s = fixture();
    let [r1, _] = resistors(&s);
    run(&mut s, json!([{"component":r1,"alternates":[vishay()]}]), false).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    for earlier in ["pcbcraft-project/68", "pcbcraft-project/75"] {
        refused(&saved, |v| v["format"] = json!(earlier), &format!("Alternate parts require {FORMAT}"));
    }
    let unlisted = |v: &mut Value| {
        v["components"][0].as_object_mut().unwrap().remove("alternates");
    };
    refused(&saved, unlisted, "that format requires them");
    refused(&saved, |v| v["components"][0]["alternates"] = json!([]), "Alternate parts");
    refused(&saved, |v| v["components"][0]["alternates"][0]["mpn"] = json!(" padded "), "part number");
    refused(&saved, |v| v["components"][0]["alternates"][0]["note"] = json!(""), "note");
    refused(&saved, |v| v["components"][0]["alternates"][0]["price"] = json!(1), "unknown field");
    // How this version reports a later file that adds a member to an alternate.
    let later = |v: &mut Value| {
        v["format"] = json!("pcbcraft-project/86");
        v["components"][0]["alternates"][0]["stock"] = json!(3);
    };
    refused(&saved, later, "saved by a newer PCBCraft in format pcbcraft-project/86; this version reads formats up to pcbcraft-project/85");
}

/// Alternates on a project with a saved Simulation setup and no class thermal settings select
/// their format, and save and reopen keep the setup.
#[test]
fn alternates_keep_a_saved_simulation_setup() {
    let mut s = fixture();
    let [r1, _] = resistors(&s);
    let sheet = s.project().unwrap().sheet_target().id();
    let params = json!({"sheet":sheet,"configuration":{"playback_speed":2.0},"expected_revision":s.revision()});
    s.execute(crate::simulation_setup::SET_SETUP, &params).unwrap();
    run(&mut s, json!([{"component":r1,"alternates":[vishay()]}]), false).unwrap();

    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(entry(&saved)["format"], FORMAT);
    assert_eq!(entry(&saved)["simulation_setup"], true);
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(listed(&mut reopened, &r1), json!([vishay()]));
    assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), saved, "a save after reopening changes nothing");

    let mut missing = saved;
    missing.remove(crate::persistence::SIMULATION_SETUP_PATH).unwrap();
    let error = decode_documents(&missing).unwrap_err();
    assert!(error.contains("simulation.json") && error.contains(FORMAT), "{error}");
}

/// Alternates, page references and both at once each reopen with what they hold and save the same
/// bytes. Turning one off returns to the format of the other.
#[test]
fn alternates_and_page_references_reopen_alone_and_together() {
    let page_references = "pcbcraft-project/78";
    for (alternates, shown, format) in [(true, false, FORMAT), (false, true, page_references), (true, true, page_references)] {
        let mut s = fixture();
        let [r1, _] = resistors(&s);
        let show = |s: &mut Session, show: bool| {
            let revision = s.revision();
            s.apply(crate::page_references::SET, &json!({"show":show,"expected_revision":revision})).unwrap();
        };
        if alternates {
            run(&mut s, json!([{"component":r1,"alternates":[vishay(),panasonic()]}]), false).unwrap();
        }
        if shown {
            show(&mut s, true);
        }
        let saved = encode_documents(s.snapshot().unwrap()).unwrap();
        assert_eq!(entry(&saved)["format"], format, "alternates {alternates}, page references {shown}");
        let mut reopened = Session::default();
        reopened.open_snapshot(decode_documents(&saved).unwrap());
        assert_eq!(listed(&mut reopened, &r1), if alternates { json!([vishay(), panasonic()]) } else { Value::Null });
        assert_eq!(reopened.project().unwrap().page_reference_settings().is_some(), shown);
        assert_eq!(encode_documents(reopened.snapshot().unwrap()).unwrap(), saved);
        if alternates && shown {
            show(&mut reopened, false);
            assert_eq!(entry(&encode_documents(reopened.snapshot().unwrap()).unwrap())["format"], FORMAT);
            assert_eq!(listed(&mut reopened, &r1), json!([vishay(), panasonic()]));
        }
    }
}
