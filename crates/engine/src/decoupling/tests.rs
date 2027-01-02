use super::*;
use crate::{
    board::track::tests::{routed_fixture, view},
    persistence,
};

fn apply(session: &mut Session, command: &str, mut params: Value) -> Result<u64, CommandError> {
    params["expected_revision"] = json!(session.revision());
    session.apply(command, &params)
}

/// The component IDs of the fixture's three resistors. Their terminals 1 share a net, and so do
/// the terminals 2 of the last two. The footprint mapping swaps the pads.
fn parts(session: &Session) -> Vec<String> {
    session.project().unwrap().symbols().iter().map(|symbol| format!("component-{}", symbol.component)).collect()
}

fn rows(session: &mut Session) -> Vec<Value> {
    session.execute(INSPECT, &json!({})).unwrap()["decoupling"]["ties"].as_array().unwrap().clone()
}

/// The decoupling findings of a design check job run to completion, as kind and message. Each one
/// must also be in the synchronous check's report; this does not check the other way round.
fn findings(session: &Session) -> Vec<(Kind, String)> {
    let params = json!({});
    let mut job = session.design_check_job(&params).unwrap();
    while !job.step(64) {}
    let wanted = |kind: &Kind| matches!(kind, Kind::DecouplingDistance | Kind::DecouplingUnavailable);
    let found: Vec<_> = job.take_report().unwrap().violations.into_iter().filter(|finding| wanted(&finding.kind)).collect();
    let whole = session.check_design(&params).unwrap();
    let listed = whole["violations"].as_array().unwrap();
    for finding in &found {
        assert!(listed.contains(&json!(finding)), "both checkers report the same finding");
    }
    found.into_iter().map(|finding| (finding.kind, finding.message)).collect()
}

/// The distance runs from pad edge to pad edge between pads on the same net, the tie's own limit
/// beats the default, and the nearest of several pins counts.
#[test]
fn the_distance_is_measured_between_pads_on_the_same_net() {
    let mut session = routed_fixture();
    let ids = parts(&session);
    apply(&mut session, EDIT, json!({"ties":[{"capacitor":ids[1],"part":ids[2],"pins":["2"]}]})).unwrap();
    let row = rows(&mut session).remove(0);
    // The pads of terminal 2 carry number 1 and are 8 mm apart from centre to centre.
    let footprint = view(&session).footprints().next().unwrap();
    let pad = footprint.pads.iter().find(|pad| *pad.number == *"1").unwrap();
    let width = pad.default_copper_land().unwrap().size_nm.0;
    assert_eq!((&row["state"], &row["distance_nm"]), (&json!("measured"), &json!(8_000_000 - width)));
    assert_eq!((&row["capacitor_pad"]["pad"], &row["pin_pad"]["pin"]), (&json!("1"), &json!("2")));
    assert_eq!((&row["capacitor"], &row["part"]), (&json!(ids[1]), &json!(ids[2])), "a measured tie still names its parts");
    assert!(findings(&session).is_empty(), "no limit, no finding");

    let least = 8_000_000 - width;
    apply(&mut session, EDIT, json!({"default_max_distance_nm":least})).unwrap();
    assert!(findings(&session).is_empty(), "the limit itself is allowed");
    apply(&mut session, EDIT, json!({"default_max_distance_nm":least - 1})).unwrap();
    let found = findings(&session);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0, Kind::DecouplingDistance);
    let live = session.check_design(&json!({"live_checks":{"courtyards":true}})).unwrap();
    assert!(live["counts"].get("decoupling_distance").is_none());
    apply(&mut session, EDIT, json!({"ties":[{"capacitor":ids[1],"part":ids[2],"pins":["2"],"max_distance_nm":9_000_000}]})).unwrap();
    assert!(findings(&session).is_empty(), "the tie's own limit applies");
}

/// A tie whose pin is on another net, and one whose part is gone, are reported. Ties of a deleted
/// capacitor go with it.
#[test]
fn unusable_ties_are_reported() {
    let mut session = routed_fixture();
    let ids = parts(&session);
    let symbols: Vec<_> = session.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    // Terminal 2 of the first part is on no net.
    let ties = json!([{"capacitor":ids[1],"part":ids[0],"pins":["2"]},{"capacitor":ids[2],"part":ids[1],"pins":["1"]}]);
    apply(&mut session, EDIT, json!({"ties":ties})).unwrap();
    let found = findings(&session);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].0 == Kind::DecouplingUnavailable && found[0].1.contains("no pad on the net"), "{found:?}");

    apply(&mut session, crate::DELETE_SYMBOL, json!({"symbol":symbols[0]})).unwrap();
    assert_eq!(rows(&mut session)[0]["state"], json!("part_missing"));
    let found = findings(&session);
    assert!(found.len() == 1 && found[0].1.contains("deleted"), "{found:?}");
    apply(&mut session, crate::DELETE_SYMBOL, json!({"symbol":symbols[1]})).unwrap();
    let ties = &session.project().unwrap().decoupling().ties;
    assert_eq!(ties.iter().map(|tie| format!("component-{}", tie.capacitor)).collect::<Vec<_>>(), [ids[2].clone()]);
}

/// An edit is one undo step. A dry run, an unchanged request and a refused one leave the project alone.
#[test]
fn edits_are_atomic() {
    let mut session = routed_fixture();
    let ids = parts(&session);
    let before = session.snapshot().unwrap();
    let tie = json!({"capacitor":ids[0],"part":ids[1],"pins":["2","1"],"max_distance_nm":2_000_000});
    let revision = session.revision();
    let preview = session.execute(EDIT, &json!({"ties":[tie],"dry_run":true,"expected_revision":revision})).unwrap();
    assert_eq!((&preview["decoupling"]["changed"], &preview["decoupling"]["ties"][0]["pins"]), (&json!(true), &json!(["1", "2"])));
    for (params, message) in [
        (json!({"ties":[tie, tie]}), "listed twice"),
        (json!({"ties":[{"capacitor":ids[0],"part":ids[1],"pins":["9"]}]}), "no pin 9"),
        (json!({"ties":[{"capacitor":ids[0],"part":ids[0],"pins":["1"]}]}), "another part"),
        (json!({"ties":[tie, {"capacitor":"component-99","part":ids[1],"pins":["1"]}]}), "unknown component"),
        (json!({"remove":[ids[0]]}), "no decoupling tie"),
        (json!({}), "give ties"),
        (json!({"ties":[tie, {"capacitor":ids[2],"part":ids[1],"pins":["1","1"]}]}), "ties[1]: pin 1 is listed twice"),
        (json!({"ties":[tie, {"capacitor":ids[2],"part":ids[1],"pins":["1"],"max_distance_nm":0}]}), "ties[1]: a decoupling distance"),
        (json!({"ties":[tie, {"capacitor":ids[2],"part":ids[1],"pins":[7]}]}), "ties[1]: "),
        (json!({"ties":[tie, null]}), "ties[1]: give a tie object"),
        (json!({"ties":[tie, [ids[2], ids[1], ["1"], null]]}), "ties[1]: give a tie object"),
    ] {
        let error = apply(&mut session, EDIT, params).unwrap_err().to_string();
        assert!(error.contains(message), "{error}");
    }
    assert_eq!(session.revision(), revision);
    crate::assert_same_content(&before, &session.snapshot().unwrap());

    apply(&mut session, EDIT, json!({"ties":[tie],"default_max_distance_nm":3_000_000})).unwrap();
    let edited = session.revision();
    apply(&mut session, EDIT, json!({"ties":[tie]})).unwrap();
    assert_eq!(session.revision(), edited, "an unchanged request adds no history");
    session.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before, &session.snapshot().unwrap());
    session.apply("edit.redo", &Value::Null).unwrap();
    apply(&mut session, EDIT, json!({"remove":[ids[0]],"default_max_distance_nm":null})).unwrap();
    assert!(session.project().unwrap().decoupling().is_empty());
}

/// A project opened from older storage adopts current storage with its first tie, in the same
/// undo step, so the tie can be saved.
#[test]
fn a_tie_adopts_current_storage() {
    let mut project = Project::clone(routed_fixture().project().unwrap());
    project.layout = None;
    let mut session = Session::default();
    session.open_snapshot(Arc::new(project));
    let before = session.snapshot().unwrap();
    assert!(!before.supports_pin_function_storage());
    let ids = parts(&session);
    apply(&mut session, EDIT, json!({"ties":[{"capacitor":ids[1],"part":ids[2],"pins":["2"]}]})).unwrap();
    assert!(session.project().unwrap().supports_pin_function_storage());
    persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    session.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before, &session.snapshot().unwrap());
}

/// Ties survive a save with one line each, need their own project format, and are refused when
/// malformed. Without ties the project keeps its earlier format.
#[test]
fn ties_are_stored_one_per_line() {
    let mut session = routed_fixture();
    let ids = parts(&session);
    let save = |session: &Session| persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    let entry = |documents: &persistence::Documents| String::from_utf8(documents[persistence::ENTRY_POINT].to_vec()).unwrap();
    let plain = entry(&save(&session));
    assert!(!plain.contains("decoupling"));
    let ties = json!([{"capacitor":ids[0],"part":ids[1],"pins":["1"]},{"capacitor":ids[2],"part":ids[1],"pins":["1","2"]}]);
    apply(&mut session, EDIT, json!({"ties":ties,"default_max_distance_nm":3_000_000})).unwrap();
    let saved = save(&session);
    let text = entry(&saved);
    assert!(text.contains("pcbcraft-project/80"));
    let added = text.lines().filter(|line| line.contains("\"capacitor\":")).count();
    assert_eq!(added, 2, "{text}");
    let opened = persistence::decode_documents(&saved).unwrap();
    crate::assert_same_content(&session.snapshot().unwrap(), &opened);
    assert_eq!(persistence::encode_documents(opened).unwrap(), saved);

    let edited = |edit: &dyn Fn(&mut Value)| {
        let mut documents = saved.clone();
        let mut value: Value = serde_json::from_str(&text).unwrap();
        edit(&mut value);
        documents.insert(persistence::ENTRY_POINT.into(), serde_json::to_vec(&value).unwrap());
        persistence::decode_documents(&documents).unwrap_err()
    };
    assert!(edited(&|entry| entry["format"] = json!("pcbcraft-project/78")).contains("decoupling not allowed"));
    assert!(edited(&|entry| entry["decoupling"] = json!({})).contains("must hold a tie"));
    assert!(edited(&|entry| entry["decoupling"]["ties"][0]["pins"] = json!([])).contains("pin numbers"));
    assert!(edited(&|entry| entry["decoupling"]["max_distance_nm"] = json!(0)).contains("distance"));
    assert!(edited(&|entry| entry["decoupling"]["ties"][0]["capacitor"] = json!(0)).contains("must name its capacitor"));
    assert!(edited(&|entry| entry["decoupling"]["ties"][1]["capacitor"] = json!(1_000_000)).contains("no existing capacitor"));
    assert!(edited(&|entry| entry["decoupling"]["ties"][1]["part"] = json!(1_000_000)).contains("above the numeric ID watermark"));
    apply(&mut session, EDIT, json!({"remove":[ids[0],ids[2]],"default_max_distance_nm":null})).unwrap();
    let header = |text: &str| text.lines().nth(1).map(str::to_owned);
    assert_eq!(header(&entry(&save(&session))), header(&plain));
}

/// The save writes one tie per record step and gives the same bytes at any step budget.
#[test]
fn ties_are_saved_one_step_each() {
    let mut session = routed_fixture();
    let ids = parts(&session);
    // The steps a budget of one record takes to save the project, and the saved documents.
    let steps = |session: &Session| {
        let mut encoder = persistence::DocumentsEncoder::new(session.snapshot().unwrap());
        let mut count = 0;
        loop {
            count += 1;
            if let Some(documents) = encoder.step(1).unwrap() {
                return (count, documents);
            }
        }
    };
    apply(&mut session, EDIT, json!({"ties":[{"capacitor":ids[0],"part":ids[1],"pins":["1"]}]})).unwrap();
    let (one, documents) = steps(&session);
    assert_eq!(documents, persistence::encode_documents(session.snapshot().unwrap()).unwrap());
    let ties = json!([{"capacitor":ids[1],"part":ids[0],"pins":["1"]},{"capacitor":ids[2],"part":ids[1],"pins":["1"]}]);
    apply(&mut session, EDIT, json!({"ties":ties})).unwrap();
    let (three, documents) = steps(&session);
    assert_eq!(documents, persistence::encode_documents(session.snapshot().unwrap()).unwrap());
    assert!(three >= one + 2, "each tie takes a step: {one} then {three}");
}

/// A pad-stack override that replaces the capacitor pad's shared land is measured instead of it.
#[test]
fn the_distance_uses_pad_stack_overrides() {
    use crate::board::{
        definition::PadShape,
        padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack, SET_PAD_PROPERTIES},
    };
    let mut session = routed_fixture();
    let ids = parts(&session);
    apply(&mut session, EDIT, json!({"ties":[{"capacitor":ids[1],"part":ids[2],"pins":["2"]}]})).unwrap();
    let (footprint, width) = {
        let board = view(&session);
        let footprint = board.footprints().find(|footprint| footprint.component == ids[1]).unwrap();
        let pad = footprint.pads.iter().find(|pad| *pad.number == *"1").unwrap();
        let size = pad.default_copper_land().unwrap().size_nm;
        (footprint.id.clone(), size)
    };
    // 0.2 mm wider than the shared land and centred on it, still clear of the part's other pad.
    let (width, height) = width;
    let wider = width + 200_000;
    let mut pad = view(&session).pad_properties(&footprint, "1").unwrap().effective.clone();
    let geometry = LandGeometry { width_nm: wider, height_nm: height, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 };
    let land = OffsetLand { geometry, offset: Point { x_nm: 0, y_nm: 0 } };
    pad.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Shape { land } }],
        ..PadStack::default()
    }));
    apply(&mut session, SET_PAD_PROPERTIES, json!({"footprint":footprint,"pad":"1","properties":pad})).unwrap();
    let row = rows(&mut session).remove(0);
    assert_eq!(row["distance_nm"], json!(8_000_000 - width / 2 - wider / 2), "{row}");
}

/// A pad whose only copper is left out, keeping its solder mask opening, is not measured as if it
/// were a centre marker; with no other pad on the net the tie cannot be measured.
#[test]
fn a_pad_without_copper_is_not_measured() {
    use crate::board::{
        definition::PadShape,
        padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack, SET_PAD_PROPERTIES},
    };
    let mut session = routed_fixture();
    let ids = parts(&session);
    apply(&mut session, EDIT, json!({"ties":[{"capacitor":ids[1],"part":ids[2],"pins":["2"]}]})).unwrap();
    let footprint = view(&session).footprints().find(|footprint| footprint.component == ids[1]).unwrap().id.clone();
    let mut pad = view(&session).pad_properties(&footprint, "1").unwrap().effective.clone();
    let geometry = LandGeometry { width_nm: 500_000, height_nm: 500_000, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 };
    let opening = LayerFeature::Shape { land: OffsetLand { geometry, offset: Point { x_nm: 0, y_nm: 0 } } };
    pad.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Omitted }],
        mounting_mask: Some(opening),
        ..PadStack::default()
    }));
    apply(&mut session, SET_PAD_PROPERTIES, json!({"footprint":footprint,"pad":"1","properties":pad})).unwrap();
    let row = rows(&mut session).remove(0);
    assert_eq!(row["state"], json!("no_shared_net"), "{row}");
    assert!(row.get("distance_nm").is_none(), "{row}");
}

/// Copying a capacitor together with its part copies the tie between the copies; a capacitor
/// copied alone loses it.
#[test]
fn copied_pairs_keep_their_tie() {
    let mut session = routed_fixture();
    let ids = parts(&session);
    apply(&mut session, EDIT, json!({"ties":[{"capacitor":ids[0],"part":ids[1],"pins":["1"]}]})).unwrap();
    let symbols: Vec<_> = session.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    for (count, expected) in [(1, 1), (2, 2)] {
        let items = crate::selection::Selection { symbols: symbols[..count].iter().cloned().collect(), ..Default::default() };
        let copied = session.execute(crate::clipboard::COPY, &json!({"items":items,"expected_revision":session.revision()})).unwrap();
        let text = copied["clipboard"].as_str().unwrap();
        apply(&mut session, crate::clipboard::PASTE, json!({"text":text,"x_nm":0,"y_nm":40 * crate::schematic::GRID_NM * count as i64})).unwrap();
        assert_eq!(session.project().unwrap().decoupling().ties.len(), expected);
    }
    let now = parts(&session);
    let tie = &session.project().unwrap().decoupling().ties[1];
    assert_eq!([tie.capacitor, tie.part].map(|id| format!("component-{id}")), [now[4].clone(), now[5].clone()]);
}

/// A capacitor is offered the parts on its nets, with the pins off its ground net first.
#[test]
fn parts_on_the_capacitors_nets_are_offered() {
    let session = routed_fixture();
    let ids = parts(&session);
    let project = session.project().unwrap();
    let offered = choices(project, &ids[1..]);
    // Terminals 1 join all three parts and terminals 2 only the last two.
    let listed: Vec<_> = offered[0].iter().map(|choice| choice.part.clone()).collect();
    assert_eq!(listed, ids[2..], "the first part is only on the ground net");
    assert_eq!(offered[0][0].pins.iter().map(|pin| (pin.number.as_str(), pin.ground)).collect::<Vec<_>>(), [("1", true), ("2", false)]);
    assert_eq!(offered[0][0].suggested(), ["2"]);
    assert!(!is_capacitor(project, &ids[0]));
    assert!(choices(project, &["component-99".into()])[0].is_empty());
}

/// A net named as a ground is the ground, also when the supply net has more pins.
#[test]
fn a_named_ground_beats_the_larger_net() {
    let mut session = routed_fixture();
    let ids = parts(&session);
    let at = session.project().unwrap().symbols()[2].pins()[1];
    let label = json!({"name":"GND","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm});
    apply(&mut session, crate::net_labels::ADD, label).unwrap();
    let offered = choices(session.project().unwrap(), &ids[1..2]).remove(0);
    assert_eq!(offered.iter().map(|choice| choice.part.clone()).collect::<Vec<_>>(), [ids[0].clone(), ids[2].clone()]);
    assert_eq!(offered[1].suggested(), ["1"]);
    // With both of its nets named as grounds, the capacitor serves no part.
    let at = session.project().unwrap().symbols()[0].pins()[0];
    let label = json!({"name":"AGND","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm});
    apply(&mut session, crate::net_labels::ADD, label).unwrap();
    assert!(choices(session.project().unwrap(), &ids[1..2])[0].is_empty());
    for (name, ground) in [("AGND", true), ("gnd_usb", true), ("VSSA", true), ("0V", true), ("+3V3", false), ("VDD", false), ("10V", false)] {
        assert_eq!(is_ground_name(name), ground, "{name}");
    }
}

/// Review comments beside decoupling ties are owned through the `comments` field of the entry point, which
/// stays after the last comment is deleted. `false` is refused, and so are comments without the
/// field. Once the decoupling ties are gone, the comment format owns them without it.
#[test]
fn ties_and_review_comments_are_saved_together() {
    use crate::{
        persistence::{Documents, ENTRY_POINT, decode_documents, encode_documents, has_current_write_formats, project_owns_comments},
        review_comments::{ADD, DELETE},
    };
    let save = |session: &Session| encode_documents(session.snapshot().unwrap()).unwrap();
    let header = |documents: &Documents| serde_json::from_slice::<Value>(&documents[ENTRY_POINT]).unwrap();
    let mut session = routed_fixture();
    let ids = parts(&session);
    apply(&mut session, EDIT, json!({"ties":[{"capacitor":ids[0],"part":ids[1],"pins":["1"]}],"default_max_distance_nm":3_000_000})).unwrap();
    let alone = save(&session);
    assert!(header(&alone).get("comments").is_none() && !project_owns_comments(&alone[ENTRY_POINT]));

    let params = json!({"at":{"x_nm":0,"y_nm":0},"text":"Check","author":"Ada","expected_revision":session.revision()});
    let id = session.execute(ADD, &params).unwrap()["comment"].as_str().unwrap().to_owned();
    let path = format!("comments/{id}.json");
    let saved = save(&session);
    assert_eq!((&header(&saved)["format"], &header(&saved)["comments"]), (&json!("pcbcraft-project/80"), &json!(true)));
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
            remove(entry, "decoupling");
        });
        assert!(error.contains("comments not allowed"), "{earlier}: {error}");
    }

    let params = json!({"comment":id,"expected_revision":session.revision()});
    session.execute(DELETE, &params).unwrap();
    let emptied = save(&session);
    assert!(!emptied.contains_key(&path) && project_owns_comments(&emptied[ENTRY_POINT]));
    assert_eq!(emptied[ENTRY_POINT], saved[ENTRY_POINT]);
    assert_eq!(encode_documents(decode_documents(&emptied).unwrap()).unwrap(), emptied);

    apply(&mut session, EDIT, json!({"remove":[ids[0]],"default_max_distance_nm":null})).unwrap();
    let left = save(&session);
    assert_eq!((&header(&left)["format"], header(&left).get("comments")), (&json!("pcbcraft-project/79"), None));
    assert!(project_owns_comments(&left[ENTRY_POINT]));
}

/// A capacitor accepted as too far can be waived. The waiver keeps the measured distance, and the
/// finding counts again when the limit changes. A tie that cannot be checked cannot be waived.
#[test]
fn a_distance_can_be_waived_until_its_limit_changes() {
    use crate::board::drc::waivers::WAIVE_FINDING;
    let mut session = routed_fixture();
    let ids = parts(&session);
    let tie = json!({"capacitor":ids[1],"part":ids[2],"pins":["2"]});
    apply(&mut session, EDIT, json!({"ties":[tie],"default_max_distance_nm":1_000_000})).unwrap();
    let finding = |session: &Session, kind: &str| {
        let report = session.check_design(&json!({})).unwrap();
        report["violations"].as_array().unwrap().iter().find(|finding| finding["kind"] == kind).cloned()
    };
    let far = finding(&session, "decoupling_distance").unwrap();
    assert_eq!(far["measure"], json!({"value":rows(&mut session)[0]["distance_nm"],"limit":1_000_000}));
    let board = view(&session).target.board;
    apply(&mut session, WAIVE_FINDING, json!({"board":board,"finding":far,"reason":"No room closer"})).unwrap();
    assert!(finding(&session, "decoupling_distance").is_none());

    apply(&mut session, EDIT, json!({"default_max_distance_nm":900_000})).unwrap();
    assert!(finding(&session, "decoupling_distance").is_some());
    let report = session.check_design(&json!({})).unwrap();
    assert_eq!(report["stale_waivers"][0]["status"], "limit_changed");

    let unusable = json!({"capacitor":ids[1],"part":ids[0],"pins":["2"]});
    apply(&mut session, EDIT, json!({"ties":[unusable]})).unwrap();
    let unavailable = finding(&session, "decoupling_unavailable").unwrap();
    assert!(apply(&mut session, WAIVE_FINDING, json!({"board":board,"finding":unavailable,"reason":"No"})).is_err());
}
