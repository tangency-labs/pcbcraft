use super::{CREATE, INSPECT, REMOVE, UPDATE, report::REPORT};
use crate::persistence::{Documents, ENTRY_POINT, decode_documents, encode_documents, test_board_path};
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

fn save_project(project: Arc<crate::Project>) -> Documents {
    encode_documents(project).unwrap()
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
    assert!(text.starts_with("{\n  \"format\": \"pcbcraft-board/71\""), "groups require the new board header");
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
        ("max_pair_skew_nm", json!(0), "non_positive_pair_skew"),
        ("max_pair_skew_nm", json!(-1), "non_positive_pair_skew"),
        ("max_pair_skew_nm", json!(1_000_000_001), "pair_skew_too_large"),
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
    for shape in [json!(1.5), json!("5"), json!({"length_nm":5})] {
        let mut args = group(&session, &nets);
        args["max_pair_skew_nm"] = shape.clone();
        assert!(matches!(session.execute(CREATE, &args), Err(CommandError::InvalidParams(_))), "{shape}");
    }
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

/// The matching-group header also carries via protection. Removing the last group returns
/// the board to its via-protection format and preserves the protected board's bytes.
#[test]
fn matching_groups_and_via_protection_share_the_newest_header() {
    let (mut session, nets, _) = board_with_nets(2);
    apply(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let board = session.project().unwrap().board_target().unwrap().board;
    apply(&mut session, crate::board::via_protection::SET_VIA_PROTECTION, json!({"board":board,"board_default":true,"protection":"filled"}));
    let protected = save(&session);
    assert!(board_text(&protected).contains("pcbcraft-board/68"));

    let created = session.execute(CREATE, &group(&session, &nets)).unwrap();
    let saved = save(&session);
    let board: Value = serde_json::from_str(&board_text(&saved)).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/71");
    assert_eq!(board["via_protection"], "filled");
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);

    let id = &created["matching_group"]["id"];
    apply(&mut session, REMOVE, json!({"group":id}));
    assert_eq!(save(&session), protected);
}

/// Groups alone save as format 71, a zone minimum width alone as format 69, and both as format
/// 75. Each round-trips; removing either feature returns the board to the other's format with
/// its earlier bytes, and the reader refuses a minimum width under 71 and groups under 69.
#[test]
fn matching_groups_and_zone_minimum_width_select_their_board_formats() {
    use crate::board::zones::{ADD_ZONE, Connection, Options, SET_ZONE};
    let (mut session, nets, _) = board_with_nets(2);
    apply(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let layer = crate::board::track::tests::copper_layers(&session)[0];
    let points = json!([{"x_nm":0,"y_nm":0},{"x_nm":5_000_000,"y_nm":0},{"x_nm":5_000_000,"y_nm":5_000_000},{"x_nm":0,"y_nm":5_000_000}]);
    let solid = Options { connection: Connection::Solid, ..Options::default() };
    apply(&mut session, ADD_ZONE, json!({"layer":layer,"net":nets[0],"points":points,"options":solid}));
    let zone = session.project().unwrap().board.zones[0].id;
    let format = |documents: &Documents| serde_json::from_str::<Value>(&board_text(documents)).unwrap()["format"].clone();
    let width = |session: &mut Session, min_width_nm: i64| {
        let options = Options { min_width_nm, ..solid.clone() };
        apply(session, SET_ZONE, json!({"zone":zone,"options":options}));
    };

    let created = session.execute(CREATE, &group(&session, &nets)).unwrap();
    let grouped = save(&session);
    assert_eq!(format(&grouped), "pcbcraft-board/71");
    assert_eq!(encode_documents(decode_documents(&grouped).unwrap()).unwrap(), grouped);

    width(&mut session, 150_000);
    let both = save(&session);
    let board: Value = serde_json::from_str(&board_text(&both)).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/75");
    assert_eq!(board["zones"][0]["options"]["min_width_nm"], 150_000);
    let reopened = decode_documents(&both).unwrap();
    assert_eq!(reopened.board.zones[0].options.min_width_nm, 150_000);
    assert_eq!(reopened.board.matching_groups.len(), 1);
    assert_eq!(encode_documents(reopened).unwrap(), both);
    let path = test_board_path(&both);
    let header = |documents: &Documents, old: &str, new: &str| {
        let mut documents = documents.clone();
        let text = board_text(&documents).replacen(old, new, 1);
        documents.insert(path.clone(), text.into_bytes());
        documents
    };
    assert!(
        decode_documents(&header(&both, "pcbcraft-board/75", "pcbcraft-board/71"))
            .err()
            .unwrap()
            .contains("minimum width requires board format 69, 75, 80 or 82–101")
    );
    assert!(decode_documents(&header(&both, "pcbcraft-board/75", "pcbcraft-board/69")).err().unwrap().contains(
        "matching_groups require board format 71, 72, 73, 75, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100 or 101"
    ));
    assert!(
        decode_documents(&header(&grouped, "pcbcraft-board/71", "pcbcraft-board/75"))
            .err()
            .unwrap()
            .contains("format 75 requires a zone minimum width")
    );

    let id = &created["matching_group"]["id"];
    apply(&mut session, REMOVE, json!({"group":id}));
    let narrowed = save(&session);
    assert_eq!(format(&narrowed), "pcbcraft-board/69");
    assert_eq!(encode_documents(decode_documents(&narrowed).unwrap()).unwrap(), narrowed);
    assert!(
        decode_documents(&header(&narrowed, "pcbcraft-board/69", "pcbcraft-board/75"))
            .err()
            .unwrap()
            .contains("format 75 requires matching_groups, a solder mask entry or a zone on several copper layers")
    );

    session.execute(CREATE, &group(&session, &nets)).unwrap();
    width(&mut session, 0);
    assert_eq!(format(&save(&session)), "pcbcraft-board/71");
}
/// Matching groups alone keep format 71 and multi-layer zones alone format 70; a board with
/// both writes format 79 and round-trips. The reader refuses that board under 70 or 71, refuses
/// format 79 without a multi-layer zone partner (matching groups or a solder mask entry), and
/// refuses a multi-layer zone under format 71, which keeps single-layer zone records. Returning
/// the last multi-layer zone to one layer writes format 71 and back again restores the format 79
/// bytes; removing the last group returns the board to format 70 with its earlier bytes.
#[test]
fn matching_groups_and_multi_layer_zones_share_the_newest_header() {
    let (mut session, nets, _) = board_with_nets(2);
    apply(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let mut layers = crate::board::track::tests::copper_layers(&session);
    layers.sort();
    let points = json!([{"x_nm":0,"y_nm":0},{"x_nm":5_000_000,"y_nm":0},{"x_nm":5_000_000,"y_nm":5_000_000},{"x_nm":0,"y_nm":5_000_000}]);
    apply(
        &mut session,
        crate::board::zones::ADD_ZONE,
        json!({"layers":layers,"net":nets[0],"points":points,"options":crate::board::zones::Options::default()}),
    );
    let layered = save(&session);
    assert!(board_text(&layered).contains("pcbcraft-board/70"));

    let created = session.execute(CREATE, &group(&session, &nets)).unwrap();
    let saved = save(&session);
    let board: Value = serde_json::from_str(&board_text(&saved)).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/79");
    assert_eq!(board["zones"][0]["layers"], json!(layers));
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.board.zones[0].layers, layers);
    assert_eq!(reopened.board.matching_groups.len(), 1);
    assert_eq!(encode_documents(reopened).unwrap(), saved);
    let path = test_board_path(&saved);
    let with_header = |documents: &Documents, old: &str, header: &str| {
        let text = board_text(documents).replacen(old, header, 1);
        let mut documents = documents.clone();
        documents.insert(path.clone(), text.into_bytes());
        documents
    };
    let older = with_header(&saved, "pcbcraft-board/79", "pcbcraft-board/70");
    assert!(decode_documents(&older).err().unwrap().contains("matching_groups require board format 71"));
    let grouped_only = with_header(&saved, "pcbcraft-board/79", "pcbcraft-board/71");
    assert!(decode_documents(&grouped_only).err().unwrap().contains("layers"), "format 71 zones keep one layer");
    let without_groups = with_header(&layered, "pcbcraft-board/70", "pcbcraft-board/79");
    assert!(decode_documents(&without_groups).err().unwrap().contains("format 79 requires matching_groups or a front or back solder mask entry"));

    // The last multi-layer zone returning to one layer downgrades to format 71, and back.
    let zone = crate::board::track::tests::view(&session).zones()[0].id;
    apply(&mut session, crate::board::zones::SET_ZONE, json!({"zone":zone,"layers":[layers[0]]}));
    let single: Value = serde_json::from_str(&board_text(&save(&session))).unwrap();
    assert_eq!(single["format"], "pcbcraft-board/71");
    assert_eq!(single["zones"][0]["layer"], json!(layers[0]));
    assert!(single["zones"][0].get("layers").is_none(), "format 71 keeps main's single-layer zone record");
    apply(&mut session, crate::board::zones::SET_ZONE, json!({"zone":zone,"layers":layers}));
    assert_eq!(save(&session), saved);

    let id = &created["matching_group"]["id"];
    apply(&mut session, REMOVE, json!({"group":id}));
    assert_eq!(save(&session), layered);
}

/// A multi-layer zone with a solder mask entry and no matching groups writes format 79 and
/// round-trips; clearing the mask returns the board to format 70 with its earlier bytes.
#[test]
fn multi_layer_zone_and_solder_mask_entry_write_format_79() {
    let (mut session, nets, _) = board_with_nets(2);
    apply(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let unmasked = session.inspect()["project"]["board"]["setup"].clone();
    let mut masked = unmasked.clone();
    masked["stackup"]["front_solder_mask"] = json!({"thickness_nm":20_000,"dk_millionths":3_800_000});
    let mut layers = crate::board::track::tests::copper_layers(&session);
    layers.sort();
    let points = json!([{"x_nm":0,"y_nm":0},{"x_nm":5_000_000,"y_nm":0},{"x_nm":5_000_000,"y_nm":5_000_000},{"x_nm":0,"y_nm":5_000_000}]);
    apply(
        &mut session,
        crate::board::zones::ADD_ZONE,
        json!({"layers":layers,"net":nets[0],"points":points,"options":crate::board::zones::Options::default()}),
    );
    let layered = save(&session);
    assert!(board_text(&layered).contains("pcbcraft-board/70"));

    apply(&mut session, crate::SET_BOARD_SETUP, json!({"setup":masked}));
    let saved = save(&session);
    let board: Value = serde_json::from_str(&board_text(&saved)).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/79");
    assert_eq!(board["setup"]["stackup"]["front_solder_mask"]["thickness_nm"], 20_000);
    assert_eq!(board["zones"][0]["layers"], json!(layers));
    assert!(board.get("matching_groups").is_none());
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.board.zones[0].layers, layers);
    assert_eq!(encode_documents(reopened).unwrap(), saved);

    apply(&mut session, crate::SET_BOARD_SETUP, json!({"setup":unmasked}));
    assert_eq!(save(&session), layered);
}

/// Solder mask entries (format 72) carry matching groups too. A board with both writes format
/// 72 and round-trips both; the same board saved under format 71 still opens and saves as 72.
/// Removing the last group keeps format 72 for the masks, and clearing the masks with a group
/// present returns the board to format 71.
#[test]
fn matching_groups_and_solder_mask_entries_write_format_72() {
    let (mut session, nets, _) = board_with_nets(2);
    apply(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let unmasked = session.inspect()["project"]["board"]["setup"].clone();
    let mut masked = unmasked.clone();
    masked["stackup"]["front_solder_mask"] = json!({"thickness_nm":20_000,"dk_millionths":3_800_000});
    let created = session.execute(CREATE, &group(&session, &nets)).unwrap();
    let grouped = save(&session);
    assert!(board_text(&grouped).contains("pcbcraft-board/71"));

    apply(&mut session, crate::SET_BOARD_SETUP, json!({"setup":masked}));
    let saved = save(&session);
    let board: Value = serde_json::from_str(&board_text(&saved)).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/72");
    assert_eq!(board["setup"]["stackup"]["front_solder_mask"]["thickness_nm"], 20_000);
    assert_eq!(board["matching_groups"].as_array().map(Vec::len), Some(1));
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.board.matching_groups.len(), 1);
    assert_eq!(encode_documents(reopened).unwrap(), saved);
    let mut earlier = saved.clone();
    let path = test_board_path(&saved);
    earlier.insert(path.clone(), board_text(&saved).replacen("pcbcraft-board/72", "pcbcraft-board/71", 1).into_bytes());
    assert_eq!(encode_documents(decode_documents(&earlier).unwrap()).unwrap(), saved);

    apply(&mut session, crate::SET_BOARD_SETUP, json!({"setup":unmasked}));
    assert_eq!(save(&session), grouped);
    apply(&mut session, crate::SET_BOARD_SETUP, json!({"setup":masked}));
    let id = &created["matching_group"]["id"];
    apply(&mut session, REMOVE, json!({"group":id}));
    let ungrouped: Value = serde_json::from_str(&board_text(&save(&session))).unwrap();
    assert_eq!(ungrouped["format"], "pcbcraft-board/72");
    assert!(ungrouped.get("matching_groups").is_none());
}

/// A zone minimum width with a solder mask entry and no groups writes format 75, which
/// round-trips; clearing the width returns the board to format 72 with its earlier bytes, and
/// format 72 refuses the width.
#[test]
fn zone_minimum_width_with_solder_mask_entries_writes_format_75() {
    use crate::board::zones::{ADD_ZONE, Connection, Options, SET_ZONE};
    let (mut session, nets, _) = board_with_nets(2);
    apply(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let mut masked = session.inspect()["project"]["board"]["setup"].clone();
    masked["stackup"]["front_solder_mask"] = json!({"thickness_nm":20_000,"dk_millionths":3_800_000});
    apply(&mut session, crate::SET_BOARD_SETUP, json!({"setup":masked}));
    let layer = crate::board::track::tests::copper_layers(&session)[0];
    let points = json!([{"x_nm":0,"y_nm":0},{"x_nm":5_000_000,"y_nm":0},{"x_nm":5_000_000,"y_nm":5_000_000},{"x_nm":0,"y_nm":5_000_000}]);
    let solid = Options { connection: Connection::Solid, ..Options::default() };
    apply(&mut session, ADD_ZONE, json!({"layer":layer,"net":nets[0],"points":points,"options":solid}));
    let zone = session.project().unwrap().board.zones[0].id;
    let masked_only = save(&session);
    assert!(board_text(&masked_only).contains("pcbcraft-board/72"));

    let options = Options { min_width_nm: 150_000, ..solid.clone() };
    apply(&mut session, SET_ZONE, json!({"zone":zone,"options":options}));
    let saved = save(&session);
    let board: Value = serde_json::from_str(&board_text(&saved)).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/75");
    assert!(board.get("matching_groups").is_none());
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    let mut earlier = saved.clone();
    let path = test_board_path(&saved);
    earlier.insert(path, board_text(&saved).replacen("pcbcraft-board/75", "pcbcraft-board/72", 1).into_bytes());
    assert!(decode_documents(&earlier).err().unwrap().contains("minimum width requires board format 69, 75, 80 or 82–101"));

    apply(&mut session, SET_ZONE, json!({"zone":zone,"options":solid}));
    assert_eq!(save(&session), masked_only);
}

/// A zone on three of four copper layers (front, one inner and back) with a minimum width saves
/// as format 75 with the width and every selected layer, and reopens to the same zone and
/// bytes. Formats 69 and 70 refuse that board, and format 75 refuses a minimum width with
/// nothing that needs it. Clearing the width writes format 70 and returning the zone to one
/// layer writes format 69, each with the bytes of the board that only had that feature;
/// restoring both brings back the format 75 bytes. A matching group keeps format 75, which
/// format 79 then refuses for its width, and clearing the width writes format 79.
#[test]
fn zone_minimum_width_on_a_multi_layer_zone_saves_as_format_75() {
    use crate::board::zones::{ADD_ZONE, Connection, Options, SET_ZONE};
    let (mut session, nets, _) = board_with_nets(2);
    apply(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":4}));
    let copper: Vec<Uuid> = crate::board::track::tests::view(&session)
        .setup()
        .unwrap()
        .layers()
        .iter()
        .filter(|layer| layer.purpose == crate::board::setup::LayerPurpose::Copper)
        .map(|layer| layer.id)
        .collect();
    assert_eq!(copper.len(), 4);
    let [front, back] = crate::board::track::tests::copper_layers(&session)[..] else { panic!("front and back copper") };
    let inner = copper.iter().copied().find(|layer| ![front, back].contains(layer)).unwrap();
    let mut layers = vec![front, inner, back];
    layers.sort();
    let points = json!([{"x_nm":0,"y_nm":0},{"x_nm":5_000_000,"y_nm":0},{"x_nm":5_000_000,"y_nm":5_000_000},{"x_nm":0,"y_nm":5_000_000}]);
    let solid = Options { connection: Connection::Solid, ..Options::default() };
    let narrowed = Options { min_width_nm: 150_000, ..solid.clone() };
    let format = |documents: &Documents| serde_json::from_str::<Value>(&board_text(documents)).unwrap()["format"].clone();
    apply(&mut session, ADD_ZONE, json!({"layer":front,"net":nets[0],"points":points,"options":narrowed}));
    let zone = session.project().unwrap().board.zones[0].id;
    let single = save(&session);
    assert_eq!(format(&single), "pcbcraft-board/69");
    apply(&mut session, SET_ZONE, json!({"zone":zone,"layers":layers,"options":solid}));
    let layered = save(&session);
    assert_eq!(format(&layered), "pcbcraft-board/70");

    apply(&mut session, SET_ZONE, json!({"zone":zone,"options":narrowed}));
    let saved = save(&session);
    let board: Value = serde_json::from_str(&board_text(&saved)).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/75");
    assert_eq!(board["zones"][0]["layers"], json!(layers));
    assert!(board["zones"][0].get("layer").is_none());
    assert_eq!(board["zones"][0]["options"]["min_width_nm"], 150_000);
    assert!(board.get("matching_groups").is_none());
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.board.zones[0].layers, layers);
    assert_eq!(reopened.board.zones[0].options.min_width_nm, 150_000);
    let mut reopened_session = Session::default();
    reopened_session.open_snapshot(reopened);
    assert_eq!(save(&reopened_session), saved);

    let path = test_board_path(&saved);
    let header = |documents: &Documents, old: &str, new: &str| {
        let mut documents = documents.clone();
        let text = board_text(&documents).replacen(old, new, 1);
        documents.insert(path.clone(), text.into_bytes());
        decode_documents(&documents).err().unwrap()
    };
    assert!(header(&saved, "pcbcraft-board/75", "pcbcraft-board/69").contains("layers list requires board format 70, 75 or 79–101"));
    assert!(header(&saved, "pcbcraft-board/75", "pcbcraft-board/70").contains("minimum width requires board format 69, 75, 80 or 82–101"));
    assert!(
        header(&single, "pcbcraft-board/69", "pcbcraft-board/75")
            .contains("format 75 requires matching_groups, a solder mask entry or a zone on several copper layers")
    );

    apply(&mut session, SET_ZONE, json!({"zone":zone,"options":solid}));
    assert_eq!(save(&session), layered);
    apply(&mut session, SET_ZONE, json!({"zone":zone,"layer":front,"options":narrowed}));
    assert_eq!(save(&session), single);
    apply(&mut session, SET_ZONE, json!({"zone":zone,"layers":layers}));
    assert_eq!(save(&session), saved);

    session.execute(CREATE, &group(&session, &nets)).unwrap();
    let grouped = save(&session);
    let board: Value = serde_json::from_str(&board_text(&grouped)).unwrap();
    assert_eq!(board["format"], "pcbcraft-board/75");
    assert_eq!(board["zones"][0]["layers"], json!(layers));
    assert_eq!(board["zones"][0]["options"]["min_width_nm"], 150_000);
    assert_eq!(board["matching_groups"].as_array().unwrap().len(), 1);
    assert_eq!(encode_documents(decode_documents(&grouped).unwrap()).unwrap(), grouped);
    assert!(header(&grouped, "pcbcraft-board/75", "pcbcraft-board/79").contains("minimum width requires board format 69, 75, 80 or 82–101"));
    apply(&mut session, SET_ZONE, json!({"zone":zone,"options":solid}));
    assert_eq!(format(&save(&session)), "pcbcraft-board/79");
}

/// Groups require their introduced board header, and the reader refuses malformed saved records.
#[test]
fn reader_refuses_groups_under_older_headers_and_malformed_records() {
    let (mut session, nets, _) = board_with_nets(2);
    let plain = save(&session);
    let path = test_board_path(&plain);
    let with_header = |documents: &Documents, old: &str, header: &str| {
        let mut documents = documents.clone();
        let text = String::from_utf8(documents[&path].clone()).unwrap().replacen(old, header, 1);
        documents.insert(path.clone(), text.into_bytes());
        documents
    };
    decode_documents(&with_header(&plain, "pcbcraft-board/59", "pcbcraft-board/43")).unwrap();
    let missing = with_header(&plain, "pcbcraft-board/59", "pcbcraft-board/71");
    assert!(decode_documents(&missing).err().unwrap().contains("format 71 requires matching_groups"));
    session.execute(CREATE, &group(&session, &nets)).unwrap();
    let grouped = save(&session);
    for header in ["pcbcraft-board/43", "pcbcraft-board/59", "pcbcraft-board/68", "pcbcraft-board/69", "pcbcraft-board/70"] {
        let error = decode_documents(&with_header(&grouped, "pcbcraft-board/71", header)).err().unwrap();
        assert!(
            error.contains(
                "matching_groups require board format 71, 72, 73, 75, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100 or 101"
            ),
            "{header}: {error}"
        );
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

/// A project without a board offers the group commands but not the routed-length report. The
/// commands need an open project, and a board ID names no board there.
#[test]
fn schematic_only_projects_offer_matching_groups_without_lengths() {
    let commands = [CREATE, UPDATE, REMOVE, INSPECT];
    assert!(commands.iter().all(|command| !Session::default().available(command)));
    let (mut session, nets) = schematic_with_nets(2);
    assert!(commands.iter().all(|command| session.available(command)));
    assert!(!session.available(REPORT));
    let error = session.execute(REPORT, &json!({})).unwrap_err();
    assert_eq!(error, CommandError::Unavailable("no physical board exists; create a board first".into()));

    let before = session.snapshot().unwrap();
    let mut addressed = group(&session, &nets);
    addressed["board"] = json!(Uuid::from_u128(7));
    assert!(matches!(session.execute(CREATE, &addressed), Err(CommandError::Unavailable(_))));
    let mut path = group(&session, &nets);
    path["members"] =
        json!([member(nets[0]), {"kind":"path","from":{"footprint":"footprint-1","pad":"1"},"to":{"footprint":"footprint-2","pad":"1"}}]);
    let error = session.execute(CREATE, &path).unwrap_err();
    assert!(matches!(error, CommandError::InvalidValue { reason: "path_needs_board", .. }), "{error:?}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// A project without a board and `count` named nets.
fn schematic_with_nets(count: usize) -> (Session, Vec<Uuid>) {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    let nets = (0..count).map(|index| named_net(&mut session, &format!("RX_D{index}"), i64::try_from(index).unwrap() * 2_540_000).0).collect();
    (session, nets)
}

/// A group that would push the saved project past the native limit is refused, dry runs included,
/// and one that fits is accepted. Nothing changes on refusal.
#[test]
fn schematic_groups_keep_the_project_document_within_its_limit() {
    use crate::{persistence::MAX_DOCUMENT_BYTES, schematic::fields::Field};
    for (slack, fits) in [(32, false), (4096, true)] {
        let (mut session, nets) = schematic_with_nets(2);
        for index in 0..36 {
            apply(&mut session, crate::PLACE_RESISTOR, json!({"x_nm":index % 6 * 25_400_000,"y_nm":25_400_000 + index / 6 * 25_400_000}));
        }
        let mut project = session.project().unwrap().clone();
        for component in Arc::make_mut(&mut project.components).values_mut() {
            component.metadata.fields =
                (1..=64).map(|i| (Uuid::from_u128(i).to_string(), Field { name: format!("Test field {i}"), value: String::new() })).collect();
        }
        let base = encode_documents(Arc::new(project.clone())).unwrap()[ENTRY_POINT].len();
        let mut padding = MAX_DOCUMENT_BYTES - base - slack;
        for field in Arc::make_mut(&mut project.components).values_mut().flat_map(|component| component.metadata.fields.values_mut()) {
            let chunk = padding.min(2048 * 4);
            field.value = "😀".repeat(chunk / 4) + ["", "x", "λ", "界"][chunk % 4];
            padding -= chunk;
        }
        assert_eq!(padding, 0);
        let documents = encode_documents(Arc::new(project)).unwrap();
        assert_eq!(documents[ENTRY_POINT].len(), MAX_DOCUMENT_BYTES - slack);
        session.open_snapshot(decode_documents(&documents).unwrap());

        let before = session.snapshot().unwrap();
        let create = group(&session, &nets);
        let mut preview = create.clone();
        preview["dry_run"] = json!(true);
        let previewed = session.execute(CREATE, &preview);
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        let created = session.execute(CREATE, &create);
        if fits {
            assert!(previewed.is_ok() && created.is_ok(), "{previewed:?} {created:?}");
            assert!(encode_documents(session.snapshot().unwrap()).is_ok());
        } else {
            let error = created.unwrap_err();
            assert!(matches!(&error, CommandError::InvalidParams(message) if message.contains("size limit")), "{error:?}");
            assert_eq!(previewed.unwrap_err(), error);
            assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        }
    }
}

/// Groups authored before there is a board are saved with the project, one per line, and go over
/// to the first board with the same IDs, members and tolerances. Undoing the board returns them.
#[test]
fn schematic_groups_move_to_the_first_board() {
    let (mut session, nets) = schematic_with_nets(3);
    let plain = save(&session);
    let mut preview = group(&session, &nets);
    preview["dry_run"] = json!(true);
    let reply = session.execute(CREATE, &preview).unwrap();
    assert_eq!((&reply["board"], &reply["dry_run"]), (&Value::Null, &json!(true)));
    assert_eq!(save(&session), plain);
    let created = session.execute(CREATE, &group(&session, &nets)).unwrap()["matching_group"].clone();

    let authored = save(&session);
    let entry = String::from_utf8(authored[ENTRY_POINT].clone()).unwrap();
    assert!(entry.contains("\"format\": \"pcbcraft-project/85\""), "{entry}");
    assert_eq!(entry.lines().filter(|line| line.contains("RGMII RX")).count(), 1);
    let reopened = decode_documents(&authored).unwrap();
    assert_eq!(reopened.matching_groups(), session.project().unwrap().matching_groups());
    assert_eq!(save_project(reopened), authored);
    assert_eq!(session.inspect()["project"]["matching_groups"], json!([created.clone()]));

    apply(&mut session, crate::board::identity::CREATE_BOARD, json!({}));
    let listed = session.execute(INSPECT, &json!({})).unwrap();
    assert_eq!(listed["matching_groups"], json!([created.clone()]));
    assert!(listed["board"].is_string());
    let with_board = save(&session);
    assert!(!String::from_utf8(with_board[ENTRY_POINT].clone()).unwrap().contains("matching_groups"));
    assert!(board_text(&with_board).contains("RGMII RX"));
    let reopened = decode_documents(&with_board).unwrap();
    assert_eq!(reopened.matching_groups(), session.project().unwrap().matching_groups());

    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(save(&session), authored);
    let remove = json!({"group":created["id"],"expected_revision":session.revision()});
    session.execute(REMOVE, &remove).unwrap();
    assert_eq!(save(&session), plain);
}

/// A project with both review comments and groups but no board keeps its claim on the comments
/// folder, so the comments are read again after a save.
#[test]
fn schematic_groups_keep_the_review_comments() {
    let (mut session, nets) = schematic_with_nets(2);
    let comment = json!({"expected_revision":session.revision(),"at":{"x_nm":0,"y_nm":0},"text":"Match these","author":"Ada"});
    session.execute(crate::review_comments::ADD, &comment).unwrap();
    session.execute(CREATE, &group(&session, &nets)).unwrap();
    let saved = save(&session);
    let entry: Value = serde_json::from_slice(&saved[ENTRY_POINT]).unwrap();
    assert_eq!((&entry["format"], &entry["comments"]), (&json!("pcbcraft-project/85"), &json!(true)));
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.review_comments().len(), 1);
    assert_eq!(save_project(reopened), saved);
}

/// A net class with a plated drill limit saves beside the groups, and stays when they are removed.
#[test]
fn schematic_groups_keep_class_drill_limits() {
    let (mut session, nets) = schematic_with_nets(2);
    let class = json!({"expected_revision":session.revision(),"name":"Power","rules":{"min_plated_drill_nm":300_000}});
    session.execute(crate::net_classes::CREATE, &class).unwrap();
    let limited = save(&session);
    let created = session.execute(CREATE, &group(&session, &nets)).unwrap()["matching_group"].clone();
    let saved = save(&session);
    assert!(String::from_utf8(saved[ENTRY_POINT].clone()).unwrap().contains("pcbcraft-project/85"));
    let reopened = decode_documents(&saved).unwrap();
    assert!(reopened.net_classes.has_hole_limits());
    assert_eq!(save_project(reopened), saved);
    let remove = json!({"group":created["id"],"expected_revision":session.revision()});
    session.execute(REMOVE, &remove).unwrap();
    assert_eq!(save(&session), limited);
}

/// The project file refuses groups that are empty, unknown to the registry, in an earlier format,
/// or beside a board, whose own document holds them.
#[test]
fn saved_schematic_groups_are_checked() {
    let (mut session, nets) = schematic_with_nets(2);
    session.execute(CREATE, &group(&session, &nets)).unwrap();
    let saved = save(&session);
    let header: Value = serde_json::from_slice(&saved[ENTRY_POINT]).unwrap();
    let refused = |documents: &Documents, change: &dyn Fn(&mut Value)| {
        let mut documents = documents.clone();
        let mut entry: Value = serde_json::from_slice(&documents[ENTRY_POINT]).unwrap();
        change(&mut entry);
        documents.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
        decode_documents(&documents).err()
    };
    assert_eq!(refused(&saved, &|_| ()), None);
    assert!(refused(&saved, &|entry| entry["matching_groups"] = json!([])).unwrap().contains("1 to 256 groups"));
    let unknown = Uuid::from_u128(9);
    let error = refused(&saved, &|entry| entry["matching_groups"][0]["members"][1]["net"] = json!(unknown)).unwrap();
    assert!(error.starts_with(ENTRY_POINT), "{error}");
    let error = refused(&saved, &|entry| entry["format"] = json!("pcbcraft-project/82")).unwrap();
    assert!(error.contains("matching_groups not allowed"), "{error}");
    let error = refused(&saved, &|entry| {
        entry.as_object_mut().unwrap().remove("matching_groups");
    });
    assert!(error.unwrap().contains("requires matching_groups"));

    apply(&mut session, crate::board::identity::CREATE_BOARD, json!({}));
    let error = refused(&save(&session), &|entry| {
        entry["format"] = header["format"].clone();
        entry["matching_groups"] = header["matching_groups"].clone();
    });
    assert!(error.unwrap().contains("board document"));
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

/// Inspection classifies members by canonical UUID lookup, so the reviewer's worst case (256
/// groups sharing the last 128 members of a 4,096-record registry) needs about
/// 256 x 128 x 13 comparisons rather than a registry scan per member. The classification must
/// match the linear lookup exactly: retired and unknown members are historical, active ones are not.
#[test]
fn historical_members_use_canonical_lookup_on_a_large_registry() {
    use super::{MAX_GROUPS, MAX_MEMBERS, MatchingGroup, Member, Tolerance, inspect};
    use crate::nets::{Registry, State};
    let (mut session, nets, labels) = board_with_nets(2);
    apply(&mut session, net_labels::DELETE, json!({"id":labels[1]}));
    let registry = &session.project().unwrap().net_registry;
    let active = registry.record(nets[0]).unwrap().clone();
    let retired = registry.record(nets[1]).unwrap().clone();
    assert!(matches!(active.state, State::Active {}));
    assert!(!matches!(retired.state, State::Active {}));

    const RECORDS: u128 = 4096;
    let records = (1..=RECORDS)
        .map(|index| {
            let mut record = if index % 3 == 0 { retired.clone() } else { active.clone() };
            record.id = Uuid::from_u128(index);
            record
        })
        .collect();
    let registry = Registry { records: Arc::new(records), ..Registry::default() };
    for index in 0..=RECORDS + 1 {
        let id = Uuid::from_u128(index);
        assert_eq!(registry.canonical_record(id), registry.record(id), "{index}");
    }

    let unknown = Member::Net { net: Uuid::from_u128(RECORDS + 1) };
    let mut members: Vec<Member> =
        (RECORDS - MAX_MEMBERS as u128 + 2..=RECORDS).map(|index| Member::Net { net: Uuid::from_u128(index) }).chain([unknown]).collect();
    members.sort();
    assert_eq!(members.len(), MAX_MEMBERS);
    let linear: Vec<Member> = members
        .iter()
        .copied()
        .filter(|member| member.net().is_some_and(|net| !registry.record(net).is_some_and(|record| matches!(record.state, State::Active {}))))
        .collect();
    assert!(linear.contains(&unknown) && linear.len() > 1 && linear.len() < members.len(), "the fixture mixes all three states");
    for index in 0..MAX_GROUPS {
        let group = MatchingGroup {
            id: Uuid::from_u128(0x1000_0000 + index as u128),
            name: format!("Group {index}"),
            members: members.clone(),
            reference: None,
            tolerance: Tolerance::Absolute { length_nm: 1_000 },
            max_pair_skew_nm: None,
        };
        assert_eq!(inspect(&group, &registry)["historical_members"], json!(linear), "group {index}");
    }
}

/// Grow the board document to exactly `MAX_DOCUMENT_BYTES - slack` bytes with accepted-history
/// display names, without patching any production limit. The session needs an accepted baseline.
pub(in crate::board) fn fill_board(session: &Session, slack: usize) -> Arc<crate::Project> {
    use crate::{board::update, persistence::MAX_DOCUMENT_BYTES};
    let mut project = session.project().unwrap().clone();
    let target = MAX_DOCUMENT_BYTES - slack;
    let baseline_budget = if target > update::MAX_BASELINE_BYTES - 2 * 1024 * 1024 {
        crate::board::track::capacity_tests::add_unrouted_board_padding(&mut project, 36);
        let path = project.board_document_path().unwrap();
        let base_bytes = encode_documents(Arc::new(project.clone())).unwrap()[&path].len();
        target - base_bytes
    } else {
        target
    };
    let board = Arc::make_mut(&mut project.board);
    let mut baseline = board.baseline.as_deref().cloned().expect("an accepted baseline");
    baseline.format = update::DISPLAY_FORMAT.into();
    for net in &mut baseline.nets {
        if net.names.is_empty() && net.terminals.len() == 1 {
            net.names.push("saved".into());
        }
        net.display_name.get_or_insert_with(|| "saved".into());
    }
    let start = 1000;
    let entries = (baseline_budget / 62_000) as u64;
    for index in start..start + entries {
        baseline.components.insert(
            index,
            update::PartInstanceState {
                library: "history".into(),
                definition: "retired".into(),
                revision: 1,
                reference: format!("R{index}"),
                value: "retired".into(),
                primary_quantity: None,
                terminals: vec!["1".into(), "2".into()],
                package: None,
            },
        );
        baseline.nets.push(update::NetState {
            terminals: vec![update::TerminalKey { component: index, terminal: "1".into() }],
            names: vec![format!("saved-{index}")],
            display_name: Some("x".repeat(60_000)),
            origin: None,
        });
    }
    baseline.nets.sort_by(|a, b| a.terminals.cmp(&b.terminals));
    baseline.validate().unwrap();
    board.baseline = Some(Arc::new(baseline));
    let path = project.board_document_path().unwrap();
    let current = encode_documents(Arc::new(project.clone())).unwrap()[&path].len();
    let mut remaining = MAX_DOCUMENT_BYTES - slack - current;
    for net in &mut Arc::make_mut(Arc::make_mut(&mut project.board).baseline.as_mut().unwrap()).nets {
        let text = net.display_name.as_mut().unwrap();
        if text.len() != 60_000 {
            continue;
        }
        let added = remaining.min(65_536 - text.len());
        text.push_str(&"x".repeat(added));
        remaining -= added;
        if remaining == 0 {
            break;
        }
    }
    assert_eq!(remaining, 0);
    let project = Arc::new(project);
    assert_eq!(encode_documents(project.clone()).unwrap()[&path].len(), MAX_DOCUMENT_BYTES - slack);
    project
}

/// The job keeps the native board limit exact: a create that brings the board document to one
/// byte under or exactly to 18 MiB is accepted, one byte over is refused. A dry run reports the
/// same refusal as the real call, and refusals change nothing.
#[test]
fn the_board_size_limit_stays_exact_for_group_edits() {
    use crate::{board::update::INITIALIZE_BASELINE, persistence::MAX_DOCUMENT_BYTES};
    let (mut session, nets, _) = board_with_nets(2);
    apply(&mut session, INITIALIZE_BASELINE, json!({}));
    let without = save(&session);
    let path = test_board_path(&without);
    session.execute(CREATE, &group(&session, &nets)).unwrap();
    let growth = save(&session)[&path].len() - without[&path].len();
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(save(&session), without);

    let limit_mib = format!("{} MiB limit", MAX_DOCUMENT_BYTES >> 20);
    for (slack, fits) in [(growth + 1, true), (growth, true), (growth - 1, false)] {
        let padded = fill_board(&session, slack);
        let mut board = Session::default();
        board.open_snapshot(padded);
        // Opening adopts the allocation watermark into a new snapshot, so compare against that.
        let opened = board.snapshot().unwrap();
        let revision = board.revision();
        let mut dry = group(&board, &nets);
        dry["dry_run"] = json!(true);
        let preview = board.execute(CREATE, &dry);
        let real = board.execute(CREATE, &group(&board, &nets));
        if fits {
            assert_eq!(preview.unwrap()["dry_run"], json!(true));
            assert_eq!(real.unwrap()["revision"], json!(revision + 1));
            assert_eq!(save(&board)[&path].len(), MAX_DOCUMENT_BYTES - slack + growth, "slack {slack}");
        } else {
            let error = real.unwrap_err();
            assert!(matches!(&error, CommandError::InvalidParams(message) if message.contains(&limit_mib)), "{error:?}");
            assert_eq!(preview.unwrap_err(), error, "a dry run reports the same refusal");
            assert!(Arc::ptr_eq(&opened, &board.snapshot().unwrap()));
            assert_eq!(board.revision(), revision);
            assert!(board.undo.is_empty());
        }
    }
}

/// A prepared job is bounded and owns no session state: dropping it mid-check changes nothing,
/// and an edit or dry run whose project changed after capture is refused as stale at commit
/// without publishing. A current prepared edit commits once with the synchronous reply shape.
#[test]
fn prepared_group_edits_are_bounded_and_refused_when_stale() {
    let (mut session, nets, _) = board_with_nets(3);
    let before = session.snapshot().unwrap();
    let mut job = session.prepare_matching_group_edit(CREATE, &group(&session, &nets)).unwrap();
    assert!(!job.step(1), "the first step only validates and builds the candidate");
    assert!(!job.step(1), "the size check runs in later bounded steps");
    drop(job);
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));

    for dry_run in [false, true] {
        let mut args = group(&session, &nets);
        args["dry_run"] = json!(dry_run);
        let mut job = session.prepare_matching_group_edit(CREATE, &args).unwrap();
        while !job.step(1) {}
        let prepared = job.take_result().unwrap().unwrap();
        assert_eq!(prepared.is_effectful(), !dry_run);
        let x_nm: i64 = if dry_run { 60_000_000 } else { 50_000_000 };
        apply(&mut session, net_labels::ADD, json!({"name":format!("LATE_{dry_run}"),"style":"local","x_nm":x_nm,"y_nm":0}));
        let changed = session.snapshot().unwrap();
        let revision = session.revision();
        let undo = session.undo.len();
        assert_eq!(session.commit_matching_group_edit(prepared).unwrap_err(), CommandError::StaleRevision { current: revision });
        assert!(Arc::ptr_eq(&changed, &session.snapshot().unwrap()));
        assert_eq!(session.undo.len(), undo);
    }

    let args = group(&session, &nets);
    let mut job = session.prepare_matching_group_edit(CREATE, &args).unwrap();
    while !job.step(1) {}
    let (revision, reply) = session.commit_matching_group_edit(job.take_result().unwrap().unwrap()).unwrap();
    assert_eq!(revision, session.revision());
    let reply = reply.unwrap();
    assert_eq!((reply["revision"].clone(), reply["dry_run"].clone()), (json!(revision), json!(false)));
    assert_eq!(session.execute(INSPECT, &json!({})).unwrap()["matching_groups"][0]["id"], reply["matching_group"]["id"]);
    assert_eq!(session.prepare_matching_group_edit(CREATE, &args).err(), Some(CommandError::StaleRevision { current: revision }));
}

/// Make a differential pair of two nets through `nets.create_pair` and return its UUID.
fn make_pair(session: &mut Session, positive: Uuid, negative: Uuid) -> Uuid {
    let pair = crate::nets::new_pair_id().unwrap();
    apply(session, crate::nets::CREATE_PAIR, json!({"pair":pair,"name":"ETH_TX","positive":positive,"negative":negative}));
    pair
}

fn pair_member(pair: Uuid) -> Value {
    json!({"kind":"pair","pair":pair})
}

/// A group mixing a pair and a net saves the pair by its UUID, reopens byte for byte, and is
/// one Undo step; saving again without a change writes the same bytes.
#[test]
fn pair_members_round_trip_by_uuid() {
    let (mut session, nets, _) = board_with_nets(3);
    let pair = make_pair(&mut session, nets[0], nets[1]);
    let before = save(&session);
    let mut args = group(&session, &nets[2..]);
    args["members"] = json!([pair_member(pair), member(nets[2])]);
    let created = session.execute(CREATE, &args).unwrap()["matching_group"].clone();
    assert_eq!(created["members"], json!([member(nets[2]), pair_member(pair)]), "nets sort before pairs");
    assert_eq!(created["historical_members"], json!([]));

    let saved = save(&session);
    assert!(board_text(&saved).contains(&pair.to_string()));
    assert!(!board_text(&saved).contains("ETH_TX"), "the group stores the pair's UUID, not its name");
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(reopened.project().unwrap().board.matching_groups, session.project().unwrap().board.matching_groups);
    assert_eq!(save(&reopened), saved, "a reopened pair member saves byte for byte");
    assert_eq!(save(&session), saved, "an unchanged save is identical");

    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(save(&session), before);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(save(&session), saved);
}

/// Pair members are refused when the pair is unknown to this board (including a pair UUID
/// from another project's registry), listed twice, listed with one of its own nets, or awaiting
/// review. Each refusal is named and leaves the revision and history unchanged.
#[test]
fn pair_members_are_refused_by_name() {
    let (mut session, nets, labels) = board_with_nets(5);
    let pair = make_pair(&mut session, nets[0], nets[1]);
    let review = make_pair(&mut session, nets[3], nets[4]);
    let (mut elsewhere, other_nets, _) = board_with_nets(2);
    let foreign = make_pair(&mut elsewhere, other_nets[0], other_nets[1]);
    apply(&mut session, net_labels::DELETE, json!({"id":labels[4]}));
    let stored = session.project().unwrap().differential_pairs().iter().find(|stored| stored.id == review).unwrap().clone();
    assert!(matches!(stored.state, crate::nets::PairState::NeedsReview { .. }), "retiring a side asks for review");

    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    let cases = [
        (json!([pair_member(Uuid::from_u128(0x5eed)), member(nets[2])]), "unknown_pair"),
        (json!([pair_member(foreign), member(nets[2])]), "unknown_pair"),
        (json!([pair_member(pair), pair_member(pair)]), "duplicate_member"),
        (json!([pair_member(pair), member(nets[0])]), "pair_net_in_group"),
        (json!([pair_member(pair), member(nets[1])]), "pair_net_in_group"),
        (json!([pair_member(review), member(nets[2])]), "pair_needs_review"),
    ];
    for (members, expected) in cases {
        let mut args = group(&session, &nets[2..3]);
        args["members"] = members.clone();
        args["reference"] = Value::Null;
        args["tolerance"] = json!({"kind":"absolute","length_nm":1_000});
        let error = session.execute(CREATE, &args).unwrap_err();
        assert_eq!(error.code().as_str(), "invalid_params", "{members}");
        assert_eq!(error.details()["reason"], json!(expected), "{members}: {error}");
    }
    assert_eq!(session.revision(), revision);
    assert_eq!((session.undo.len(), session.redo.len()), history);

    // An update that adds a pair's own net to a group holding the pair is refused too.
    let mut args = group(&session, &nets[2..3]);
    args["members"] = json!([pair_member(pair), member(nets[2])]);
    args["reference"] = Value::Null;
    args["tolerance"] = json!({"kind":"absolute","length_nm":1_000});
    let id = session.execute(CREATE, &args).unwrap()["matching_group"]["id"].clone();
    args["expected_revision"] = json!(session.revision());
    args["group"] = id;
    args["members"] = json!([pair_member(pair), member(nets[2]), member(nets[0])]);
    assert_eq!(session.execute(UPDATE, &args).unwrap_err().details()["reason"], json!("pair_net_in_group"));
}

/// A group's optional pair skew limit saves after its tolerance, reopens byte for byte and is
/// one Undo step; clearing it with null writes the group without the field. The reader refuses
/// a saved limit that is null, zero or not an integer.
#[test]
fn pair_skew_limit_round_trips_and_is_omitted_when_unset() {
    let (mut session, nets, _) = board_with_nets(3);
    let pair = make_pair(&mut session, nets[0], nets[1]);
    let mut args = group(&session, &nets[2..]);
    args["members"] = json!([pair_member(pair), member(nets[2])]);
    let plain = session.execute(CREATE, &args).unwrap()["matching_group"].clone();
    assert!(plain.get("max_pair_skew_nm").is_none(), "an unset limit is omitted: {plain}");
    let unlimited = save(&session);
    assert!(!board_text(&unlimited).contains("max_pair_skew_nm"));

    let mut update = args.clone();
    update["expected_revision"] = json!(session.revision());
    update["group"] = plain["id"].clone();
    update["max_pair_skew_nm"] = json!(150_000);
    let updated = session.execute(UPDATE, &update).unwrap()["matching_group"].clone();
    assert_eq!(updated["max_pair_skew_nm"], 150_000);
    let saved = save(&session);
    assert!(board_text(&saved).contains("\"length_nm\":1000000},\"max_pair_skew_nm\":150000}"), "{}", board_text(&saved));
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&saved).unwrap());
    assert_eq!(reopened.project().unwrap().board.matching_groups, session.project().unwrap().board.matching_groups);
    assert_eq!(save(&reopened), saved, "a reopened limit saves byte for byte");
    assert_eq!(save(&session), saved, "an unchanged save is identical");

    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(save(&session), unlimited);
    session.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(save(&session), saved);

    update["expected_revision"] = json!(session.revision());
    update["max_pair_skew_nm"] = Value::Null;
    session.execute(UPDATE, &update).unwrap();
    assert_eq!(save(&session), unlimited, "clearing the limit restores the bytes without it");

    let path = test_board_path(&saved);
    for replacement in ["null", "0", "1.5", "\"150000\""] {
        let mut documents = saved.clone();
        let text = board_text(&saved).replacen("\"max_pair_skew_nm\":150000", &format!("\"max_pair_skew_nm\":{replacement}"), 1);
        documents.insert(path.clone(), text.into_bytes());
        assert!(decode_documents(&documents).is_err(), "{replacement}");
    }
}

/// A board with authored matching groups and ordinary reference intent saves under format 83,
/// whose vocabulary carries both feature kinds, and reopens byte-identically; clearing the
/// intent restores the exact groups-only format-71 bytes. Format 71 itself stays as #978
/// shipped it, so a groups-only board never references the new records.
#[test]
fn groups_plus_reference_intent_round_trip_on_one_header() {
    let (mut session, nets, _) = board_with_nets(2);
    session.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4, "expected_revision":session.revision()})).unwrap();
    let params = group(&session, &nets);
    apply(&mut session, "matching_groups.create", params);
    let groups_only = save(&session);
    assert_eq!(serde_json::from_str::<serde_json::Value>(&board_text(&groups_only)).unwrap()["format"], "pcbcraft-board/71");

    // Reference intent rides the same header once authored.
    let before = session.snapshot().unwrap();
    let setup = json!(before.board_setup().expect("setup"));
    session
        .apply(
            crate::SET_BOARD_SETUP,
            &json!({"setup":setup,"reference_intent":{"plane_defaults":[{"layer":layer(&session),"net":nets[0]}]},
                "expected_revision":session.revision()}),
        )
        .unwrap();
    let both = save(&session);
    let shared: serde_json::Value = serde_json::from_str(&board_text(&both)).unwrap();
    assert_eq!(shared["format"], "pcbcraft-board/83", "one header carries groups and intent");
    assert!(shared["matching_groups"].is_array() && shared["reference_intent"].is_object());
    assert_eq!(encode_documents(decode_documents(&both).unwrap()).unwrap(), both, "its own output reopens and resaves byte-identically");

    // Clearing only the intent restores the exact groups-only bytes.
    let before = session.snapshot().unwrap();
    let setup = json!(before.board_setup().expect("setup"));
    session.apply(crate::SET_BOARD_SETUP, &json!({"setup":setup,"reference_intent":{},"expected_revision":session.revision()})).unwrap();
    assert_eq!(save(&session), groups_only, "clearing intent restores the groups-only bytes");
}

/// A board whose reference intent carries an exact lineage review and authored matching groups
/// saves under format 84 and reopens with both records intact; format 71 still refuses the
/// reference fields outright.
#[test]
fn groups_plus_exact_lineage_round_trip_on_one_header() {
    let (mut session, nets, _) = board_with_nets(2);
    session.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4, "expected_revision":session.revision()})).unwrap();
    let params = group(&session, &nets);
    apply(&mut session, "matching_groups.create", params);
    let copper = layer(&session);
    let before = session.snapshot().unwrap();
    let setup = json!(before.board_setup().expect("setup"));
    session
        .apply(
            crate::SET_BOARD_SETUP,
            &json!({"setup":setup,
                "reference_intent":{"plane_defaults":[{"layer":copper,"net":nets[0]}]},
                "expected_revision":session.revision()}),
        )
        .unwrap();
    // An exact-lineage review is written by the Board Setup confirm flow, not authored as
    // input; stage one at the storage level the way the review flow's saved board looks.
    let intent_board = save(&session);
    let path = test_board_path(&intent_board);
    let mut board: serde_json::Value = serde_json::from_slice(&intent_board[&path]).unwrap();
    board["format"] = json!("pcbcraft-board/84");
    board["reference_intent"]["reviewed_lineage"] = json!([{"binding":{"kind":"plane_default","layer":copper},"branch_fingerprint":"42f4f1e5d2c34b6a8907d1e3f5a9c2b4d6e8f0a1c3b5d7e9f1a3c5b7d9e0f2a4"}]);
    let mut both = intent_board.clone();
    both.insert(path.clone(), serde_json::to_vec(&board).unwrap());
    let shared: serde_json::Value = serde_json::from_str(&board_text(&both)).unwrap();
    assert_eq!(shared["format"], "pcbcraft-board/84", "one header carries groups and exact lineage");
    assert!(shared["matching_groups"].is_array() && shared["reference_intent"].is_object());
    let once = encode_documents(decode_documents(&both).unwrap()).unwrap();
    // Canonical stability alone cannot show the first decode preserved both feature kinds:
    // a decoder that dropped either record would also produce stable resaves. Compare the
    // first resave against the staged document, then check stability separately.
    let once_board: serde_json::Value = serde_json::from_slice(&once[&path]).unwrap();
    assert_eq!(once_board["format"], shared["format"]);
    assert_eq!(once_board["matching_groups"], shared["matching_groups"], "the first decode keeps the groups");
    assert_eq!(once_board["reference_intent"], shared["reference_intent"], "the first decode keeps the intent");
    let twice = encode_documents(decode_documents(&once).unwrap()).unwrap();
    assert_eq!(once, twice, "the decoded board resaves to stable canonical bytes");

    // A hand-written 71 with the same records is refused by name, not silently reinterpreted.
    let path = test_board_path(&both);
    let mut refused = both.clone();
    let mut board: serde_json::Value = serde_json::from_slice(&both[&path]).unwrap();
    board["format"] = json!("pcbcraft-board/71");
    refused.insert(path.clone(), serde_json::to_vec(&board).unwrap());
    assert!(
        decode_documents(&refused)
            .unwrap_err()
            .contains("reference_intent requires board format 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 97, 98, 99, 100 or 101"),
        "format 71 accepts no reference records"
    );
}

/// The addressed board's first copper layer.
fn layer(session: &Session) -> Uuid {
    session
        .project()
        .unwrap()
        .board_view(session.project().unwrap().board_target().unwrap())
        .unwrap()
        .layers()
        .into_iter()
        .find(|l| l.purpose == crate::board::setup::LayerPurpose::Copper)
        .unwrap()
        .id
}

/// Matching groups with a zone's unconnected-island area limit keep the shipped headers: 73 on
/// one layer, 82 with a zone minimum width and 81 on a multi-layer zone. Each saves and reopens
/// byte for byte. A via stitch group on that board saves as format 86; clearing the group
/// restores the exact format 81 bytes, and removing it leaves a board that saves as 81 again
/// and reopens byte for byte.
#[test]
fn groups_with_island_area_limits_keep_formats_73_81_and_82() {
    use crate::board::stitch::{REMOVE_STITCH_GROUP, SET_VIA_STITCH_GROUP};
    use crate::board::zones::{ADD_ZONE, Connection, Options, SET_ZONE};
    let (mut session, nets, _) = board_with_nets(2);
    apply(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    let layers = crate::board::track::tests::copper_layers(&session);
    let points = json!([{"x_nm":0,"y_nm":0},{"x_nm":5_000_000,"y_nm":0},{"x_nm":5_000_000,"y_nm":5_000_000},{"x_nm":0,"y_nm":5_000_000}]);
    let limited = Options {
        connection: Connection::Solid,
        remove_unconnected_islands: false,
        min_unconnected_island_area_nm2: 2_000_000_000_000,
        ..Options::default()
    };
    apply(&mut session, ADD_ZONE, json!({"layer":layers[0],"net":nets[0],"points":points,"options":limited}));
    let zone = session.project().unwrap().board.zones[0].id;
    session.execute(CREATE, &group(&session, &nets)).unwrap();
    let format = |documents: &Documents| serde_json::from_str::<Value>(&board_text(documents)).unwrap()["format"].clone();
    let round_trips = |documents: &Documents| encode_documents(decode_documents(documents).unwrap()).unwrap() == *documents;

    // One-layer zone with the limit and a group: format 73.
    let single = save(&session);
    assert_eq!(format(&single), "pcbcraft-board/73");
    assert!(board_text(&single).contains("\"matching_groups\"") && board_text(&single).contains("min_unconnected_island_area_nm2"));
    assert!(round_trips(&single));

    // The limit with a zone minimum width: format 82.
    let narrowed_limited = Options { min_width_nm: 150_000, ..limited.clone() };
    apply(&mut session, SET_ZONE, json!({"zone":zone,"options":narrowed_limited}));
    let narrowed = save(&session);
    assert_eq!(format(&narrowed), "pcbcraft-board/82");
    assert!(round_trips(&narrowed));

    // The limit on a multi-layer zone: format 81.
    apply(&mut session, SET_ZONE, json!({"zone":zone,"layers":layers,"options":limited}));
    let layered = save(&session);
    assert_eq!(format(&layered), "pcbcraft-board/81");
    assert!(round_trips(&layered));

    // A via stitch group on the same board saves as 86; clearing it restores the 81 bytes.
    let board = session.project().unwrap().board_target().unwrap().board;
    for x_nm in [-20_000_000, -18_000_000] {
        apply(&mut session, crate::ADD_VIA, json!({"board":board,"at":{"x_nm":x_nm,"y_nm":-20_000_000}}));
    }
    let vias: Vec<Uuid> = session.project().unwrap().board.vias.iter().map(|via| via.id).collect();
    assert_eq!(vias.len(), 2);
    let ungrouped = save(&session);
    assert_eq!(format(&ungrouped), "pcbcraft-board/81");
    let stitch = Uuid::from_u128(0x7381_8200);
    apply(&mut session, SET_VIA_STITCH_GROUP, json!({"board":board,"vias":vias,"group":stitch}));
    let grouped = save(&session);
    assert_eq!(format(&grouped), crate::persistence::STITCH_GROUP_BOARD_FORMAT);
    assert!(round_trips(&grouped));
    apply(&mut session, SET_VIA_STITCH_GROUP, json!({"board":board,"vias":vias,"clear":true}));
    assert_eq!(save(&session), ungrouped);

    // Removing the group deletes its vias; the rest saves as 81 and reopens byte for byte.
    apply(&mut session, SET_VIA_STITCH_GROUP, json!({"board":board,"vias":vias,"group":stitch}));
    apply(&mut session, REMOVE_STITCH_GROUP, json!({"board":board,"group":stitch}));
    let removed = save(&session);
    assert_eq!(format(&removed), "pcbcraft-board/81");
    assert!(board_text(&removed).contains("\"matching_groups\""));
    assert!(round_trips(&removed));
}

/// A pair member or a pair skew limit alone saves the board as format 93, which older builds
/// report as newer. Earlier headers refuse both, format 93 requires one, and a group without
/// either returns to its earlier format and bytes.
#[test]
fn pair_matching_saves_under_its_own_board_format() {
    let relabel = |documents: &Documents, from: &str, to: &str| {
        let text = board_text(documents);
        assert!(text.contains(&format!("\"format\": \"{from}\"")), "{text}");
        let mut changed = documents.clone();
        changed.insert(test_board_path(documents), text.replacen(from, to, 1).into_bytes());
        decode_documents(&changed).unwrap_err()
    };
    let (mut session, nets, _) = board_with_nets(4);
    let pair = make_pair(&mut session, nets[0], nets[1]);
    // A board whose pad overrides were all reset keeps that marker through a pair member's save.
    let mut project = (*session.snapshot().unwrap()).clone();
    Arc::make_mut(&mut project.board).pad_override_format = true;
    let mut marked = Session::default();
    marked.open_snapshot(Arc::new(project));
    let mut paired = group(&marked, &nets[2..]);
    paired["members"] = json!([pair_member(pair), member(nets[2]), member(nets[3])]);
    marked.execute(CREATE, &paired).unwrap();
    assert!(decode_documents(&save(&marked)).unwrap().board.pad_override_format);

    let mut args = group(&session, &nets[2..]);
    let id = session.execute(CREATE, &args).unwrap()["matching_group"]["id"].clone();
    let plain = save(&session);
    assert!(relabel(&plain, "pcbcraft-board/71", "pcbcraft-board/93").contains("that format requires one"));

    args["group"] = id;
    for (field, value) in [("members", json!([pair_member(pair), member(nets[2]), member(nets[3])])), ("max_pair_skew_nm", json!(150_000))] {
        let mut changed = args.clone();
        changed[field] = value;
        changed["expected_revision"] = json!(session.revision());
        session.execute(UPDATE, &changed).unwrap();
        let saved = save(&session);
        assert!(
            relabel(&saved, "pcbcraft-board/93", "pcbcraft-board/87").contains("pair skew limits require board format pcbcraft-board/93"),
            "{field}"
        );
        let mut readable = (*session.snapshot().unwrap()).clone();
        Arc::make_mut(&mut readable.board).silkscreen = Some(crate::board::silkscreen::Settings {
            text_readability: crate::board::silkscreen::TextReadability::BottomOrRight,
            ..Default::default()
        });
        let combined = crate::persistence::encode_documents(Arc::new(readable)).unwrap();
        assert!(board_text(&combined).contains("pcbcraft-board/94"));
        let mut reopened = decode_documents(&combined).unwrap();
        Arc::make_mut(&mut Arc::make_mut(&mut reopened).board).silkscreen = None;
        assert_eq!(crate::persistence::encode_documents(reopened).unwrap(), saved);
        args["expected_revision"] = json!(session.revision());
        session.execute(UPDATE, &args).unwrap();
        assert_eq!(save(&session), plain, "{field}");
    }

    // A parallel run limit is kept with a pair member, and is what remains when the pair is removed.
    let limit = json!([{"classes":[null,null],"layers":"same","gap_nm":300_000,"length_nm":20_000_000}]);
    let board = session.project().unwrap().board_target().unwrap().board;
    let rules = json!({"board":board,"rules":crate::board::rules::Values::default(),"parallel_runs":limit,"expected_revision":session.revision()});
    session.execute(crate::board::rules::SET_RULES, &rules).unwrap();
    let limited = save(&session);
    let mut both = args.clone();
    both["members"] = json!([pair_member(pair), member(nets[2]), member(nets[3])]);
    both["expected_revision"] = json!(session.revision());
    session.execute(UPDATE, &both).unwrap();
    let saved = save(&session);
    assert!(relabel(&saved, "pcbcraft-board/93", "pcbcraft-board/92").contains("require board format pcbcraft-board/93"));
    assert_eq!(decode_documents(&saved).unwrap().board.rules.as_ref().unwrap().parallel_runs.len(), 1);
    args["expected_revision"] = json!(session.revision());
    session.execute(UPDATE, &args).unwrap();
    assert_eq!(save(&session), limited);
    assert!(relabel(&limited, "pcbcraft-board/92", "pcbcraft-board/71").contains("parallel run limits require board format"));
}

#[test]
fn pairs_can_be_grouped_and_referenced_but_not_tuned_as_single_tracks() {
    let pair = serde_json::json!({"kind":"pair","pair":"55555555-1111-4111-8111-111111111111"});
    assert!(super::validate_reference_param(&pair).is_ok());
    assert!(super::validate_member_param(&pair).is_err());
    assert_eq!(super::member_schema()["oneOf"].as_array().unwrap().len(), 2);
    assert_eq!(super::members_schema()["items"]["oneOf"].as_array().unwrap().len(), 3);
}

/// Schematic matching groups are written one per encoder step, so a browser save can yield between
/// them. The bytes are those of a one-step save, and the project reopens with every group.
#[test]
fn schematic_groups_are_saved_one_per_step() {
    let (mut session, nets) = schematic_with_nets(6);
    for (name, nets) in ["RGMII RX", "RGMII TX", "MDIO"].into_iter().zip(nets.chunks(2)) {
        let mut params = group(&session, nets);
        params["name"] = json!(name);
        session.execute(CREATE, &params).unwrap();
    }
    let snapshot = session.snapshot().unwrap();
    assert_eq!(snapshot.schematic_matching_groups().len(), 3);
    let mut encoder = crate::persistence::DocumentsEncoder::new(snapshot.clone());
    let mut progress = Vec::new();
    let stepped = loop {
        let saved = encoder.step(1).unwrap();
        if let Some(index) = encoder.schematic_group_progress() {
            progress.push(index);
        }
        if let Some(saved) = saved {
            break saved;
        }
    };
    assert_eq!(progress, [0, 1, 2, 3], "one group per step, then the end of the list");
    assert_eq!(stepped, save_project(snapshot));
    let reopened = decode_documents(&stepped).unwrap();
    let names: Vec<_> = reopened.schematic_matching_groups().iter().map(|group| group.name.clone()).collect();
    assert_eq!(names.len(), 3);
    for name in ["RGMII RX", "RGMII TX", "MDIO"] {
        assert!(names.iter().any(|saved| saved == name), "{names:?}");
    }
}

/// A class via limit saves beside the groups of a project without a board, in a folder and in a
/// `.pc` archive. Clearing the limit keeps the groups, and removing the groups keeps the limit.
#[test]
fn schematic_groups_keep_a_class_via_limit() {
    use crate::persistence::{decode_packed, encode_packed};
    let (mut session, nets) = schematic_with_nets(2);
    let created = session.execute(CREATE, &group(&session, &nets)).unwrap()["matching_group"].clone();
    let grouped = save(&session);
    let class = json!({"expected_revision":session.revision(),"name":"Clock","rules":{},"max_via_count":2});
    session.execute(crate::net_classes::CREATE, &class).unwrap();
    let saved = save(&session);
    let entry = String::from_utf8(saved[ENTRY_POINT].clone()).unwrap();
    assert!(entry.contains("\"format\": \"pcbcraft-project/88\""), "{entry}");
    assert_eq!(entry.lines().filter(|line| line.contains("RGMII RX")).count(), 1);
    let archive = decode_packed(&encode_packed(session.snapshot().unwrap()).unwrap()).unwrap();
    assert_eq!(archive.documents, saved);
    for documents in [&saved, &archive.documents] {
        let reopened = decode_documents(documents).unwrap();
        assert_eq!(reopened.matching_groups(), session.project().unwrap().matching_groups());
        assert!(reopened.net_classes.has_max_via_count());
        assert_eq!(save_project(reopened), saved);
    }

    let remove = json!({"group":created["id"],"expected_revision":session.revision()});
    session.execute(REMOVE, &remove).unwrap();
    let limited = save(&session);
    let entry = String::from_utf8(limited[ENTRY_POINT].clone()).unwrap();
    assert!(entry.contains("\"format\": \"pcbcraft-project/88\"") && !entry.contains("matching_groups"), "{entry}");
    assert_eq!(save_project(decode_documents(&limited).unwrap()), limited);
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(save(&session), saved);

    let id = session.project().unwrap().net_classes().definitions[0].id;
    apply(&mut session, crate::net_classes::UPDATE, json!({"class":id,"name":"Clock","rules":{},"max_via_count":null}));
    let cleared = save(&session);
    let entry = String::from_utf8(cleared[ENTRY_POINT].clone()).unwrap();
    assert!(entry.contains("\"format\": \"pcbcraft-project/85\""), "{entry}");
    let reopened = decode_documents(&cleared).unwrap();
    assert_eq!(reopened.matching_groups(), session.project().unwrap().matching_groups());
    assert_eq!(save_project(reopened), cleared);
    session.apply("edit.undo", &Value::Null).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(save(&session), grouped);
}
