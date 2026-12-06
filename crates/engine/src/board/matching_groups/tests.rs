use super::{CREATE, INSPECT, REMOVE, UPDATE};
use crate::persistence::{Documents, decode_documents, encode_documents, test_board_path};
use crate::{CommandError, Session, net_labels, nets::AnchorKind};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

/// Author fixture objects through the revision-checked command path.
fn apply(session: &mut Session, command: &str, mut args: Value) {
    args["expected_revision"] = json!(session.revision());
    session.apply(command, &args).unwrap();
}

/// Add a named singleton label on the board project and return its persistent net UUID and label ID.
fn named_net(session: &mut Session, name: &str, x_nm: i64) -> (Uuid, String) {
    apply(session, net_labels::ADD, json!({"name":name,"style":"local","x_nm":x_nm,"y_nm":0}));
    let project = session.project().unwrap();
    let label = project.net_labels().iter().find(|label| label.name == name).unwrap();
    let net = project.net_registry.records.iter().find(|r| r.primary.kind == AnchorKind::Label && r.primary.object == label.id).unwrap().id;
    (net, format!("net-label-{}", label.id))
}

/// A board project with `count` named nets.
fn board_with_nets(count: usize) -> (Session, Vec<Uuid>, Vec<String>) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let (mut nets, mut labels) = (Vec::new(), Vec::new());
    for index in 0..count {
        let (net, label) = named_net(&mut session, &format!("RX_D{index}"), i64::try_from(index).unwrap() * 2_540_000);
        nets.push(net);
        labels.push(label);
    }
    (session, nets, labels)
}

fn member(net: Uuid) -> Value {
    json!({"kind":"net","net":net})
}

/// Parameters of a valid group relative to its first member.
fn group(session: &Session, nets: &[Uuid]) -> Value {
    json!({
        "expected_revision":session.revision(),
        "name":"RGMII RX",
        "members":nets.iter().rev().map(|net| member(*net)).collect::<Vec<_>>(),
        "reference":member(nets[0]),
        "tolerance":{"kind":"relative_to_reference","length_nm":1_000_000},
    })
}

fn save(session: &Session) -> Documents {
    encode_documents(session.snapshot().unwrap()).unwrap()
}

fn board_text(documents: &Documents) -> String {
    String::from_utf8(documents[&test_board_path(documents)].clone()).unwrap()
}

/// Create, inspect, save, reopen, update, Undo and Redo keep one exact group record; a dry run
/// publishes nothing and board inspection lists the group.
#[test]
fn matching_group_round_trips_through_save_reopen_inspect_and_history() {
    let (mut session, nets, _) = board_with_nets(3);
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let undo = session.undo.len();
    let mut preview = group(&session, &nets);
    preview["dry_run"] = json!(true);
    let report = session.execute(CREATE, &preview).unwrap();
    assert_eq!(report["dry_run"], json!(true));
    assert_eq!(report["revision"], json!(revision));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.undo.len(), undo);

    let report = session.execute(CREATE, &group(&session, &nets)).unwrap();
    assert_eq!(report["revision"], json!(revision + 1));
    assert_eq!(session.undo.len(), undo + 1);
    let created = report["matching_group"].clone();
    let id = created["id"].as_str().unwrap().to_owned();
    let mut sorted = nets.clone();
    sorted.sort();
    assert_eq!(created["members"], json!(sorted.iter().map(|net| member(*net)).collect::<Vec<_>>()));
    assert_eq!(created["reference"], member(nets[0]));
    assert_eq!(created["historical_members"], json!([]));

    let listed = session.execute(INSPECT, &json!({})).unwrap();
    assert_eq!(listed["matching_groups"], json!([created.clone()]));
    assert_eq!(session.execute(INSPECT, &json!({"group":id})).unwrap()["matching_group"], created);
    assert_eq!(session.inspect()["project"]["boards"][0]["matching_groups"], json!([created.clone()]));

    let saved = save(&session);
    let text = board_text(&saved);
    assert!(text.contains("\"matching_groups\": [\n"), "{text}");
    assert!(text.starts_with("{\n  \"format\": \"pcbcraft-board/59\""), "groups keep the board header");
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(reopened.execute(INSPECT, &json!({})).unwrap()["matching_groups"], json!([created.clone()]));
    assert_eq!(save(&reopened), saved, "an unchanged reopened project saves the same bytes");

    let mut update = group(&session, &nets[..2]);
    update["group"] = json!(id);
    update["name"] = json!("RGMII RX lane");
    update["tolerance"] = json!({"kind":"absolute","length_nm":500_000});
    let updated = session.execute(UPDATE, &update).unwrap()["matching_group"].clone();
    assert_eq!(updated["id"], json!(id));
    assert_eq!(updated["tolerance"], json!({"kind":"absolute","length_nm":500_000}));
    let unchanged = session.snapshot().unwrap();
    update["expected_revision"] = json!(session.revision());
    session.execute(UPDATE, &update).unwrap();
    assert!(Arc::ptr_eq(&unchanged, &session.snapshot().unwrap()), "an equal update publishes nothing");

    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(save(&session), saved);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert!(session.execute(INSPECT, &json!({})).unwrap()["matching_groups"].as_array().unwrap().is_empty());
    assert!(session.inspect()["project"]["boards"][0].get("matching_groups").is_none());
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(save(&session), saved);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(session.execute(INSPECT, &json!({})).unwrap()["matching_groups"], json!([updated]));
}

/// A board without groups writes no group field, and creating then removing a group restores
/// every document's exact bytes.
#[test]
fn boards_without_groups_keep_their_bytes() {
    let (mut session, nets, _) = board_with_nets(2);
    let original = save(&session);
    assert!(!board_text(&original).contains("matching_groups"));
    let report = session.execute(CREATE, &group(&session, &nets)).unwrap();
    assert_ne!(save(&session), original);
    let id = report["matching_group"]["id"].clone();
    let removed = session.execute(REMOVE, &json!({"expected_revision":session.revision(),"group":id})).unwrap();
    assert_eq!(removed["matching_group"]["id"], id);
    assert_eq!(save(&session), original);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(session.execute(INSPECT, &json!({})).unwrap()["matching_groups"].as_array().unwrap().len(), 1);
}

/// Each refusal is named in `details.reason` (or uses its own code) and leaves the snapshot,
/// revision and history unchanged.
#[test]
fn invalid_matching_groups_are_refused_by_name_without_changes() {
    let (mut session, nets, _) = board_with_nets(3);
    session.execute(CREATE, &group(&session, &nets)).unwrap();
    let existing = session.execute(INSPECT, &json!({})).unwrap()["matching_groups"][0]["id"].clone();
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    let unknown = Uuid::from_u128(0x5eed);
    let reason = |error: CommandError| error.details()["reason"].as_str().map(str::to_owned);
    let cases: Vec<(&str, Value, &str)> = vec![
        ("name", json!(""), "invalid_name"),
        ("name", json!(" padded"), "invalid_name"),
        ("name", json!("x".repeat(201)), "invalid_name"),
        ("members", json!([member(nets[0])]), "too_few_members"),
        ("members", json!([member(nets[0]), member(nets[0])]), "duplicate_member"),
        ("members", json!([member(nets[0]), member(unknown)]), "unknown_net"),
        ("reference", member(nets[2]), "reference_not_member"),
        ("reference", Value::Null, "reference_required"),
        ("tolerance", json!({"kind":"absolute","length_nm":0}), "non_positive_tolerance"),
        ("tolerance", json!({"kind":"absolute","length_nm":-1}), "non_positive_tolerance"),
        ("tolerance", json!({"kind":"absolute","length_nm":1_000_000_001}), "tolerance_too_large"),
    ];
    for (field, value, expected) in cases {
        let mut args = group(&session, &nets);
        args["members"] = json!([member(nets[0]), member(nets[1])]);
        args[field] = value.clone();
        for command in [CREATE, UPDATE] {
            let mut args = args.clone();
            if command == UPDATE {
                args["group"] = existing.clone();
            }
            let error = session.execute(command, &args).unwrap_err();
            assert_eq!(error.code().as_str(), "invalid_params", "{field}={value}");
            assert_eq!(reason(error).as_deref(), Some(expected), "{command} {field}={value}");
            let mut dry = args.clone();
            dry["dry_run"] = json!(true);
            assert_eq!(reason(session.execute(command, &dry).unwrap_err()).as_deref(), Some(expected));
        }
    }
    let mut too_many = group(&session, &nets);
    too_many["members"] = json!((0..129).map(|_| member(nets[0])).collect::<Vec<_>>());
    assert_eq!(reason(session.execute(CREATE, &too_many).unwrap_err()).as_deref(), Some("too_many_members"));
    let mut positional = group(&session, &nets);
    positional["tolerance"] = json!(["absolute", 5]);
    assert!(matches!(session.execute(CREATE, &positional), Err(CommandError::InvalidParams(_))));
    let mut missing = group(&session, &nets);
    missing["group"] = json!(unknown);
    assert!(matches!(session.execute(UPDATE, &missing), Err(CommandError::NotFound(_))));
    assert!(matches!(session.execute(REMOVE, &json!({"expected_revision":revision,"group":unknown})), Err(CommandError::NotFound(_))));
    let mut stale = group(&session, &nets);
    stale["expected_revision"] = json!(revision - 1);
    assert_eq!(session.execute(CREATE, &stale), Err(CommandError::StaleRevision { current: revision }));
    let mut foreign = group(&session, &nets);
    foreign["board"] = json!(unknown);
    assert!(matches!(session.execute(CREATE, &foreign), Err(CommandError::NotFound(_))));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!((session.undo.len(), session.redo.len()), history);
}

/// A net may belong to several groups. A retired member keeps its UUID and is reported as
/// historical; an edit can keep it but cannot add a retired net.
#[test]
fn shared_and_retired_members() {
    let (mut session, nets, labels) = board_with_nets(3);
    session.execute(CREATE, &group(&session, &nets)).unwrap();
    let mut second = group(&session, &nets[..2]);
    second["name"] = json!("Clock pair");
    session.execute(CREATE, &second).unwrap();
    assert_eq!(session.execute(INSPECT, &json!({})).unwrap()["matching_groups"].as_array().unwrap().len(), 2);

    apply(&mut session, net_labels::DELETE, json!({"id":labels[1]}));
    let retired = nets[1];
    assert!(!matches!(session.project().unwrap().net_registry.record(retired).unwrap().state, crate::nets::State::Active {}));
    let groups = session.execute(INSPECT, &json!({})).unwrap()["matching_groups"].clone();
    for group in groups.as_array().unwrap() {
        assert_eq!(group["historical_members"], json!([member(retired)]));
    }
    let saved = save(&session);
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(save(&reopened), saved);

    let mut rename = group(&session, &nets);
    rename["group"] = groups[0]["id"].clone();
    rename["name"] = json!("Renamed");
    session.execute(UPDATE, &rename).unwrap();
    let error = session.execute(CREATE, &group(&session, &nets)).unwrap_err();
    assert_eq!(error.details()["reason"], json!("inactive_net"));
}

/// Groups need a current board header, and the reader refuses malformed saved records.
#[test]
fn reader_refuses_groups_under_older_headers_and_malformed_records() {
    let (mut session, nets, _) = board_with_nets(2);
    let plain = save(&session);
    let path = test_board_path(&plain);
    let with_header = |documents: &Documents, header: &str| {
        let mut documents = documents.clone();
        let text = String::from_utf8(documents[&path].clone()).unwrap().replacen("pcbcraft-board/59", header, 1);
        documents.insert(path.clone(), text.into_bytes());
        documents
    };
    decode_documents(&with_header(&plain, "pcbcraft-board/43")).unwrap();
    session.execute(CREATE, &group(&session, &nets)).unwrap();
    let grouped = save(&session);
    for header in ["pcbcraft-board/43", "pcbcraft-board/42"] {
        let error = decode_documents(&with_header(&grouped, header)).err().unwrap();
        assert!(error.contains("matching_groups require board format pcbcraft-board/59"), "{header}: {error}");
    }
    let edit = |find: &str, replace: &str| {
        let mut documents = grouped.clone();
        let text = String::from_utf8(documents[&path].clone()).unwrap();
        assert!(text.contains(find), "{find}");
        documents.insert(path.clone(), text.replacen(find, replace, 1).into_bytes());
        decode_documents(&documents).err().unwrap()
    };
    let (low, high) = if nets[0] < nets[1] { (nets[0], nets[1]) } else { (nets[1], nets[0]) };
    let unknown = Uuid::from_u128(0x5eed);
    let low_member = format!("{{\"kind\":\"net\",\"net\":\"{low}\"}}");
    let high_member = format!("{{\"kind\":\"net\",\"net\":\"{high}\"}}");
    assert!(edit(&low_member, &format!("{{\"kind\":\"net\",\"net\":\"{unknown}\"}}")).contains("not a persistent net"));
    assert!(edit(&format!("{low_member},{high_member}"), &format!("{high_member},{low_member}")).contains("canonical order"));
    assert!(edit(&format!("{low_member},{high_member}"), &format!("{low_member},{low_member}")).contains("same member twice"));
    assert!(edit("\"length_nm\":1000000", "\"length_nm\":0").contains("greater than zero"));
    assert!(edit("\"kind\":\"relative_to_reference\"", "\"kind\":\"absolute\",\"extra\":1").contains("unknown field"));
    edit("\"tolerance\":{\"kind\":\"relative_to_reference\",\"length_nm\":1000000}", "\"tolerance\":[\"relative_to_reference\",1000000]");
    let reference = format!("\"reference\":{{\"kind\":\"net\",\"net\":\"{}\"}}", nets[0]);
    edit(&reference, "\"reference\":null");
    assert!(edit(&reference, &format!("\"reference\":{{\"kind\":\"net\",\"net\":\"{unknown}\"}}")).contains("reference"));
}

/// A schematic-only project does not offer the commands, and refuses them as unavailable
/// with a board message rather than a missing-project one.
#[test]
fn schematic_only_projects_do_not_offer_matching_groups() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    for command in [CREATE, UPDATE, REMOVE, INSPECT] {
        assert!(!session.available(command), "{command}");
    }
    let error = session.execute(INSPECT, &json!({})).unwrap_err();
    assert_eq!(error, CommandError::Unavailable("no physical board exists; create a board first".into()));
    let (session, _, _) = board_with_nets(0);
    for command in [CREATE, UPDATE, REMOVE, INSPECT] {
        assert!(session.available(command), "{command}");
    }
}

/// The stepped board size check writes at most one group record per budget unit, reports
/// exact progress and counts the same bytes Save writes.
#[test]
fn the_board_size_check_writes_one_group_per_unit() {
    use crate::persistence::{BoardSizeCheck, take_board_record_writes};
    let (mut session, nets, _) = board_with_nets(4);
    let first = group(&session, &nets[..2]);
    apply(&mut session, CREATE, first);
    let mut second = group(&session, &nets[2..]);
    second["name"] = json!("RGMII TX");
    apply(&mut session, CREATE, second);
    let project = session.snapshot().unwrap();
    assert_eq!(project.board.matching_groups.len(), 2);
    let saved = save(&session);
    let saved = &saved[&test_board_path(&saved)];
    let mut whole = BoardSizeCheck::new(true);
    assert!(whole.step(&project, usize::MAX).unwrap());
    assert_eq!(whole.byte_count(), saved.len());
    let mut check = BoardSizeCheck::new(true);
    let (_, total) = check.progress(&project);
    let mut steps = 0;
    loop {
        take_board_record_writes();
        let done = check.step(&project, 1).unwrap();
        assert!(take_board_record_writes() <= 1);
        if done {
            break;
        }
        steps += 1;
    }
    assert_eq!(check.byte_count(), saved.len());
    assert_eq!(check.progress(&project), (steps, steps));
    assert!(steps >= total, "the lower-bound total never overshoots the finished count");
}
