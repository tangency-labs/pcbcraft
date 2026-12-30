use super::*;
use crate::{
    DRAW_WIRE, PLACE_SYMBOL,
    erc::{self, Report, RuleResult},
    persistence::{ENTRY_POINT, decode_documents, encode_documents},
};

fn apply(session: &mut Session, command: &str, mut params: Value) -> Result<u64, CommandError> {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params)
}

/// A resistor with one open pin and one pin wired to an open end.
fn stub() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    resistor(&mut session, 0);
    let pin = session.project().unwrap().symbols()[0].terminals()[0];
    apply(&mut session, DRAW_WIRE, json!({"from":pin.inspect(),"to":{"x_nm":-25_400_000,"y_nm":0},"bends":[]})).unwrap();
    session
}

fn resistor(session: &mut Session, y_nm: i64) {
    apply(session, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":0,"y_nm":y_nm})).unwrap();
}

fn report(session: &Session) -> Report {
    erc::run(session.project().unwrap(), session.revision())
}

fn waive(session: &mut Session, key: &str, reason: &str) -> Result<u64, CommandError> {
    apply(session, WAIVE, json!({"finding":{"key":key},"reason":reason}))
}

/// The keys of the open pin and the open wire end of [`stub`].
fn keys(session: &Session) -> [String; 2] {
    let report = report(session);
    let check = report.no_connect().unwrap();
    [check.findings[0].key.clone(), check.wire_findings[0].key.clone()]
}

/// A waived finding leaves the list and the counts and stays in the report with its reason. Undo
/// and removing the waiver both count it again.
#[test]
fn a_waived_finding_is_listed_apart_until_the_waiver_goes() {
    let mut session = stub();
    let [pin, wire] = keys(&session);
    waive(&mut session, &wire, "  Reserved for the next revision ").unwrap();
    let after = report(&session);
    assert_eq!((after.total_findings, after.waived.len(), after.stale_waivers.len()), (2, 1, 0));
    assert_eq!(after.no_connect().unwrap().wire_findings.len(), 0);
    let waived = &after.waived[0];
    assert_eq!((waived.id.key.as_str(), waived.reason.as_str()), (wire.as_str(), "Reserved for the next revision"));
    assert!(matches!(&waived.finding, Finding::WireEnd(finding) if finding.key == wire));
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!((report(&session).total_findings, report(&session).waived.len()), (3, 0));
    session.apply("edit.redo", &Value::Null).unwrap();

    waive(&mut session, &pin, "Not used").unwrap();
    let clean = report(&session);
    assert_eq!((clean.total_findings, clean.total_errors(), clean.waived.len()), (1, 0, 2));
    // The focused check of one rule knows nothing about waivers.
    let RuleResult::NoConnectCheck(focused) = erc::NO_CONNECT.evaluate(session.project().unwrap(), 0) else { panic!("another rule") };
    assert_eq!(focused.total_findings, 2);

    apply(&mut session, REMOVE, json!({"finding":{"key":pin}})).unwrap();
    assert_eq!(report(&session).total_findings, 2);
    assert!(matches!(apply(&mut session, REMOVE, json!({"finding":{"key":pin}})), Err(CommandError::NotFound(_))));
}

/// Connecting another pin to the net of a waived wire end counts the finding again. Waiving it
/// anew accepts the changed circuit, and a finding that is gone leaves a stale waiver.
#[test]
fn a_changed_circuit_brings_the_finding_back() {
    let mut session = stub();
    let [pin, wire] = keys(&session);
    waive(&mut session, &wire, "Open on purpose").unwrap();
    waive(&mut session, &pin, "Not used").unwrap();
    let (first, open) = {
        let terminals = session.project().unwrap().symbols()[0].terminals().to_vec();
        (terminals[0], terminals[1])
    };
    resistor(&mut session, 25_400_000);
    assert_eq!(report(&session).waived.len(), 2, "an unrelated part changes nothing");
    let other = session.project().unwrap().symbols()[1].terminals().to_vec();
    apply(&mut session, DRAW_WIRE, json!({"from":other[0].inspect(),"to":first.inspect(),"bends":[]})).unwrap();
    let changed = report(&session);
    assert_eq!(changed.no_connect().unwrap().wire_findings[0].key, wire);
    let stale: Vec<_> = changed.stale_waivers.iter().map(|stale| (stale.status, stale.waiver.finding.key.as_str())).collect();
    assert_eq!(stale, [(Stale::Changed, wire.as_str())]);

    waive(&mut session, &wire, "Still open on purpose").unwrap();
    let again = report(&session);
    assert_eq!((again.waived.len(), again.stale_waivers.len()), (2, 0));
    assert_eq!(session.project().unwrap().erc_waivers().len(), 2, "a finding has one waiver");

    apply(&mut session, DRAW_WIRE, json!({"from":other[1].inspect(),"to":open.inspect(),"bends":[]})).unwrap();
    let gone = report(&session);
    let stale: Vec<_> = gone.stale_waivers.iter().map(|stale| (stale.status, stale.waiver.finding.key.as_str())).collect();
    assert_eq!(stale, [(Stale::NotFound, pin.as_str())]);
}

/// A waiver also works for a finding that the report counts but does not list.
#[test]
fn waivers_reach_findings_beyond_the_list() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    for index in 0..130 {
        resistor(&mut session, (index - 65) * 7_620_000);
    }
    let before = report(&session);
    assert_eq!((before.total_findings, before.no_connect().unwrap().findings.len()), (260, 256));
    let last = session.project().unwrap().components().last().unwrap().id();
    let key = format!("unconnected_pin/{last}/2");
    assert!(before.no_connect().unwrap().findings.iter().all(|finding| finding.key != key));
    waive(&mut session, &key, "Not used").unwrap();
    let after = report(&session);
    assert_eq!((after.total_findings, after.waived.len()), (259, 1));
    assert!(matches!(&after.waived[0].finding, Finding::Pin(finding) if finding.appearances.len() == 1));
}

/// A pin conflict can be waived until another pin joins its net. The driver rule reports the same
/// two outputs under its own key, so its finding still counts.
#[test]
fn a_pin_conflict_can_be_waived_until_its_net_changes() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    for x_nm in [0, 50_800_000] {
        apply(&mut session, PLACE_SYMBOL, json!({"definition":"op-amp","x_nm":x_nm,"y_nm":0})).unwrap();
    }
    let output = |session: &Session, symbol: usize| {
        let terminals = session.project().unwrap().symbols()[symbol].terminals().to_vec();
        terminals.into_iter().find(|terminal| terminal.number() == "OUT").unwrap()
    };
    let (first, second) = (output(&session, 0), output(&session, 1));
    apply(&mut session, crate::CONNECT_PINS, json!({"from":first.inspect(),"to":second.inspect()})).unwrap();
    let before = report(&session);
    let conflicts = before.pin_conflict().unwrap();
    assert_eq!((conflicts.total_findings, conflicts.error_count), (1, 1));
    let key = conflicts.findings[0].key.clone();

    waive(&mut session, &key, "Outputs share the load").unwrap();
    let waived = report(&session);
    let conflicts = waived.pin_conflict().unwrap();
    assert_eq!((conflicts.total_findings, conflicts.error_count, conflicts.findings.len()), (0, 0, 0));
    assert!(matches!(&waived.waived[0].finding, Finding::PinConflict(finding) if finding.key == key && finding.members.len() == 2));
    assert_eq!(waived.multiply_driven().unwrap().total_findings, 1);
    assert_eq!(session.project().unwrap().check_pin_conflicts(0).total_findings, 1, "the focused check ignores waivers");

    resistor(&mut session, 50_800_000);
    let other = session.project().unwrap().symbols()[2].terminals()[0];
    apply(&mut session, crate::CONNECT_PINS, json!({"from":first.inspect(),"to":other.inspect()})).unwrap();
    let changed = report(&session);
    assert!(changed.pin_conflict().unwrap().findings.iter().any(|finding| finding.key == key));
    assert_eq!(changed.stale_waivers[0].status, Stale::Changed);
}

/// A report too large for one reply drops waived findings last and says so.
#[test]
fn a_report_too_large_for_a_reply_shortens_the_waived_list() {
    let mut session = stub();
    let [_, wire] = keys(&session);
    waive(&mut session, &wire, "Open on purpose").unwrap();
    let mut large = report(&session);
    let total = large.total_findings;
    let Finding::WireEnd(finding) = &mut large.waived[0].finding else { panic!("another finding") };
    finding.key = "\n".repeat(erc::budget::MAX_FRAME_BYTES / 2);
    erc::budget::fit(&mut large, erc::budget::MAX_FRAME_BYTES);
    assert!(large.waived_truncated && large.waived.is_empty());
    assert_eq!(large.total_findings, total);
    let frame = json!({"result": erc::budget::current(&large)});
    assert!(serde_json::to_vec(&frame).unwrap().len() <= erc::budget::MAX_FRAME_BYTES);
}

/// Refused edits leave the project as it was.
#[test]
fn invalid_waivers_are_refused() {
    let mut session = stub();
    let [pin, _] = keys(&session);
    let revision = session.revision();
    assert!(matches!(waive(&mut session, "unconnected_pin/component-99/1", "Why"), Err(CommandError::NotFound(_))));
    for reason in ["", "  ", "two\nlines", &"x".repeat(MAX_REASON + 1)] {
        assert!(matches!(waive(&mut session, &pin, reason), Err(CommandError::InvalidParams(_))), "{reason:?}");
    }
    let stale = json!({"finding":{"key":pin},"reason":"Why","expected_revision":revision - 1});
    assert!(session.apply(WAIVE, &stale).is_err());
    assert_eq!(session.revision(), revision);
    waive(&mut session, &pin, &"å".repeat(MAX_REASON)).unwrap();
    let accepted = session.revision();
    waive(&mut session, &pin, &"å".repeat(MAX_REASON)).unwrap();
    assert_eq!(session.revision(), accepted, "an unchanged waiver adds no history");
}

/// Waivers survive save and reopen on one line each. Without any, the project keeps its format.
#[test]
fn waivers_are_saved_with_the_project() {
    let mut session = stub();
    let encoded = |session: &Session| encode_documents(session.snapshot().unwrap()).unwrap();
    let before = encoded(&session);
    let [pin, wire] = keys(&session);
    waive(&mut session, &pin, "Not used").unwrap();
    waive(&mut session, &wire, "Open on purpose").unwrap();
    let saved = encoded(&session);
    let entry = String::from_utf8(saved[ENTRY_POINT].to_vec()).unwrap();
    assert!(entry.contains("\"format\": \"pcbcraft-project/82\""), "{entry}");
    assert_eq!(entry.lines().filter(|line| line.contains("\"circuit\"")).count(), 2);
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.erc_waivers(), session.project().unwrap().erc_waivers());
    assert_eq!(erc::run(&reopened, 0).waived.len(), 2);
    assert_eq!(encode_documents(reopened).unwrap(), saved);

    let altered = |change: &dyn Fn(&mut Value)| {
        let mut documents = saved.clone();
        let mut header: Value = serde_json::from_slice(&documents[ENTRY_POINT]).unwrap();
        change(&mut header);
        *documents.get_mut(ENTRY_POINT).unwrap() = serde_json::to_vec(&header).unwrap();
        decode_documents(&documents).err()
    };
    assert!(altered(&|_| ()).is_none());
    assert!(altered(&|header| header["erc_waivers"] = json!([])).unwrap().contains("at least one waiver"));
    assert!(altered(&|header| header["erc_waivers"].as_array_mut().unwrap().reverse()).unwrap().contains("finding order"));
    assert!(altered(&|header| header["erc_waivers"][0]["circuit"] = json!("XY")).unwrap().contains("fingerprint"));
    assert!(altered(&|header| header["format"] = json!("pcbcraft-project/81")).is_some());

    for key in [pin, wire] {
        apply(&mut session, REMOVE, json!({"finding":{"key":key}})).unwrap();
    }
    assert_eq!(encoded(&session), before);
}

/// Text moved between two parts of a circuit is another circuit.
#[test]
fn fingerprints_keep_the_parts_apart() {
    let of = |parts: &[&str]| fingerprint(&parts.iter().map(|part| part.to_string()).collect::<Vec<_>>());
    assert_ne!(of(&["ab", "c"]), of(&["a", "bc"]));
    assert_ne!(of(&["a"]), of(&["a", ""]));
    assert_eq!(of(&["a", "b"]), of(&["a", "b"]));
    assert_eq!(of(&[]).len(), FINGERPRINT_LEN);
}

/// Review comments beside ERC waivers are owned through the `comments` field of the entry point, which
/// stays after the last comment is deleted. `false` is refused, and so are comments without the
/// field. Once the ERC waivers are gone, the comment format owns them without it.
#[test]
fn waivers_and_review_comments_are_saved_together() {
    use crate::{
        persistence::{Documents, ENTRY_POINT, decode_documents, encode_documents, has_current_write_formats, project_owns_comments},
        review_comments::{ADD, DELETE},
    };
    let save = |session: &Session| encode_documents(session.snapshot().unwrap()).unwrap();
    let header = |documents: &Documents| serde_json::from_slice::<Value>(&documents[ENTRY_POINT]).unwrap();
    let mut session = stub();
    let [pin, _] = keys(&session);
    waive(&mut session, &pin, "Not used").unwrap();
    let alone = save(&session);
    assert!(header(&alone).get("comments").is_none() && !project_owns_comments(&alone[ENTRY_POINT]));

    let params = json!({"at":{"x_nm":0,"y_nm":0},"text":"Check","author":"Ada","expected_revision":session.revision()});
    let id = session.execute(ADD, &params).unwrap()["comment"].as_str().unwrap().to_owned();
    let path = format!("comments/{id}.json");
    let saved = save(&session);
    assert_eq!((&header(&saved)["format"], &header(&saved)["comments"]), (&json!("pcbcraft-project/82"), &json!(true)));
    assert!(saved.contains_key(&path) && project_owns_comments(&saved[ENTRY_POINT]));
    let opened = decode_documents(&saved).unwrap();
    assert!(has_current_write_formats(&saved, &opened));
    crate::assert_same_content(&session.snapshot().unwrap(), &opened);
    assert_eq!(encode_documents(opened).unwrap(), saved);

    let refused = |change: &dyn Fn(&mut Value)| {
        let mut documents = saved.clone();
        let mut entry = header(&saved);
        change(&mut entry);
        documents.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
        (project_owns_comments(&documents[ENTRY_POINT]), decode_documents(&documents).unwrap_err())
    };
    let remove = |entry: &mut Value, field: &str| {
        entry.as_object_mut().unwrap().remove(field);
    };
    let (owned, error) = refused(&|entry| entry["comments"] = json!(false));
    assert!(!owned && error.contains("comments is true or omitted"), "{error}");
    let (owned, error) = refused(&|entry| remove(entry, "comments"));
    assert!(!owned && error.contains("review comments require"), "{error}");
    for earlier in ["pcbcraft-project/78", "pcbcraft-project/79"] {
        let (_, error) = refused(&|entry| {
            entry["format"] = json!(earlier);
            remove(entry, "erc_waivers");
        });
        assert!(error.contains("comments not allowed"), "{earlier}: {error}");
    }

    let params = json!({"comment":id,"expected_revision":session.revision()});
    session.execute(DELETE, &params).unwrap();
    let emptied = save(&session);
    assert!(!emptied.contains_key(&path) && project_owns_comments(&emptied[ENTRY_POINT]));
    assert_eq!(emptied[ENTRY_POINT], saved[ENTRY_POINT]);
    assert_eq!(encode_documents(decode_documents(&emptied).unwrap()).unwrap(), emptied);

    apply(&mut session, REMOVE, json!({"finding":{"key":pin}})).unwrap();
    let left = save(&session);
    assert_eq!((&header(&left)["format"], header(&left).get("comments")), (&json!("pcbcraft-project/79"), None));
    assert!(project_owns_comments(&left[ENTRY_POINT]));
}

/// Single-pin and strict passive-only findings can be waived and turn stale when the net changes.
#[test]
fn net_population_findings_can_be_waived_including_strict_passive_only() {
    let mut session = stub();
    let single_key = report(&session).single_pin_net().unwrap().findings[0].key.clone();
    waive(&mut session, &single_key, "Test point stub").unwrap();
    let waived = report(&session);
    assert_eq!((waived.single_pin_net().unwrap().total_findings, waived.waived.len()), (0, 1));
    assert!(matches!(&waived.waived[0].finding, Finding::NetPopulation(f) if f.key == single_key));

    resistor(&mut session, 25_400_000);
    let first = session.project().unwrap().symbols()[0].terminals()[0];
    let second = session.project().unwrap().symbols()[1].terminals()[0];
    apply(&mut session, DRAW_WIRE, json!({"from":second.inspect(),"to":first.inspect(),"bends":[]})).unwrap();

    let strict = erc::run_with_strict(session.project().unwrap(), session.revision(), true);
    assert_eq!(strict.single_pin_net().unwrap().total_findings, 0);
    assert_eq!(strict.stale_waivers.len(), 1);
    let passive_key = strict.passive_only_net().unwrap().findings[0].key.clone();
    waive(&mut session, &passive_key, "Intentional passive divider").unwrap();
    let strict_after = erc::run_with_strict(session.project().unwrap(), session.revision(), true);
    assert_eq!((strict_after.passive_only_net().unwrap().total_findings, strict_after.waived.len()), (0, 1));
    assert!(matches!(&strict_after.waived[0].finding, Finding::NetPopulation(f) if f.key == passive_key));

    let non_strict = report(&session);
    assert!(non_strict.waived.is_empty());
    let stale: Vec<_> = non_strict.stale_waivers.iter().map(|s| s.waiver.finding.key.as_str()).collect();
    assert_eq!(stale, [single_key.as_str()]);

    apply(&mut session, REMOVE, json!({"finding":{"key":single_key}})).unwrap();
    let default_after = erc::run(session.project().unwrap(), session.revision());
    assert!(default_after.waived.is_empty());
    assert!(default_after.stale_waivers.is_empty());
    let strict_rerun = erc::run_with_strict(session.project().unwrap(), session.revision(), true);
    assert_eq!((strict_rerun.passive_only_net().unwrap().total_findings, strict_rerun.waived.len()), (0, 1));
    assert!(strict_rerun.stale_waivers.is_empty());
    assert!(matches!(&strict_rerun.waived[0].finding, Finding::NetPopulation(f) if f.key == passive_key));
}

/// Attaching an excluded `no_connect` terminal to a waived single-pin net changes the net's
/// circuit fingerprint even though the net key, names, and physical pin count stay the same.
#[test]
fn attaching_excluded_terminal_invalidates_single_pin_waiver() {
    let mut session = stub();
    let pin_at = session.project().unwrap().symbols()[0].pins()[0];
    apply(&mut session, crate::net_labels::ADD, json!({"name":"STUB","style":"local","x_nm":pin_at.x_nm,"y_nm":pin_at.y_nm})).unwrap();
    let before = report(&session);
    let before_finding = &before.single_pin_net().unwrap().findings[0];
    let single_key = before_finding.key.clone();
    let before_names = before_finding.net_names.clone();
    assert!(single_key.starts_with("single_pin_net/net/"), "{single_key}");
    waive(&mut session, &single_key, "Test point stub").unwrap();
    let waived = report(&session);
    assert_eq!((waived.single_pin_net().unwrap().total_findings, waived.waived.len()), (0, 1));

    let nc_symbol = json!({
        "format": "pcbcraft-symbol/1",
        "id": "nc-pin",
        "revision": 1,
        "name": "nc-pin",
        "reference_prefix": "U",
        "default_value": "nc-pin",
        "terminals": [{"id": "NC", "electrical_type": "no_connect"}],
        "units": [{
            "id": "main",
            "drawing": [{"type": "rect", "min_nm": [-2_540_000, -1_270_000], "max_nm": [2_540_000, 1_270_000]}],
            "pins": [{"terminal": "NC", "at_nm": [0, 0]}],
        }],
    });
    session
        .execute(
            crate::library::sources::LOAD,
            &json!({
                "source": "erc-waiver-test-nc-pin",
                "documents": {
                    "library.json": r#"{"format":"pcbcraft-library/1","id":"erc-waiver-test","name":"ERC waiver test symbols","license":"MIT OR Apache-2.0"}"#,
                    "symbols/nc-pin.json": nc_symbol.to_string(),
                }
            }),
        )
        .unwrap();
    let definition = session.libraries().symbol("erc-waiver-test", "nc-pin", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    apply(
        &mut session,
        PLACE_SYMBOL,
        json!({
            "library": "erc-waiver-test",
            "definition": "nc-pin",
            "definition_revision": 1,
            "definition_digest": digest,
            "x_nm": 0,
            "y_nm": 25_400_000,
        }),
    )
    .unwrap();
    let first = session.project().unwrap().symbols()[0].terminals()[0];
    let nc = session.project().unwrap().symbols()[1].terminals()[0];
    apply(&mut session, crate::CONNECT_PINS, json!({"from":nc.inspect(),"to":first.inspect()})).unwrap();

    let changed = report(&session);
    let single = changed.single_pin_net().unwrap();
    assert_eq!(single.total_findings, 1);
    assert_eq!(single.findings[0].key, single_key);
    assert_eq!(single.findings[0].net_names, before_names);
    assert_eq!(single.findings[0].total_pins, 1);
    assert!(changed.waived.is_empty());
    let stale: Vec<_> = changed.stale_waivers.iter().map(|s| (s.status, s.waiver.finding.key.as_str())).collect();
    assert_eq!(stale, [(Stale::Changed, single_key.as_str())]);
}
