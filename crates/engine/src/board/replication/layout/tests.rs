//! Copied layouts on boards with equal channels: geometry, nets, repeats, refusals and Undo.
use super::*;
use crate::board::{
    replication::tests::{fixture, footprints},
    track::tests::{copper_layers, view},
};

const MM: i64 = 1_000_000;

fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

fn run(session: &mut Session, command: &str, mut params: Value) -> Result<Value, CommandError> {
    params["expected_revision"] = json!(session.revision());
    session.execute(command, &params)
}

fn pad(session: &Session, footprint: &str, number: &str) -> Point {
    let placed = view(session).footprints().find(|placed| placed.id == footprint).unwrap();
    placed.pads.iter().find(|pad| pad.number == number).unwrap().center
}

fn pose(session: &Session, footprint: &str) -> (i64, i64, u16, bool) {
    let placed = session.project().unwrap().board.placement(parse_id(footprint, "footprint-").unwrap()).unwrap();
    (placed.x_nm, placed.y_nm, placed.rotation, placed.bottom)
}

/// `count` channels of three resistors each, where the first two join a channel's node to ground
/// and the third, of another value, hangs on the node. The first channel is arranged and its
/// node routed: a track with a corner on the front, and a via with a track on the back.
fn channels(count: usize) -> (Session, Vec<String>, Value) {
    let mut session = fixture(count, false, false);
    run(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true})).unwrap();
    run(&mut session, crate::INITIALIZE_UPDATE_BASELINE, json!({})).unwrap();
    let ids = footprints(&session);
    for (id, at, rotation) in [(&ids[0], p(0, 0), 0), (&ids[1], p(0, 3 * MM), 90), (&ids[2], p(-5 * MM, MM), 180)] {
        let params = json!({"footprint":id,"x_nm":at.x_nm,"y_nm":at.y_nm,"rotation":rotation});
        run(&mut session, crate::SET_FOOTPRINT_TRANSFORM, params).unwrap();
    }
    let layers = copper_layers(&session);
    let (a, b, c) = (pad(&session, &ids[0], "1"), pad(&session, &ids[1], "1"), pad(&session, &ids[2], "2"));
    let west = p(a.x_nm - 2 * MM, a.y_nm);
    for (layer, points) in [
        (layers[0], vec![a, west, p(west.x_nm, b.y_nm), b]),
        (layers[1], vec![west, p(west.x_nm, c.y_nm)]),
        (layers[0], vec![p(west.x_nm, c.y_nm), c]),
    ] {
        run(&mut session, crate::ADD_TRACKS, json!({"layer":layer,"points":points,"width_nm":200_000})).unwrap();
    }
    for at in [west, p(west.x_nm, c.y_nm)] {
        run(&mut session, crate::ADD_VIA, json!({"at":at})).unwrap();
    }
    let board = &session.project().unwrap().board;
    let items = json!({"footprints":ids[..3],"tracks":board.tracks.iter().map(|track| track.id).collect::<Vec<_>>(),
        "vias":board.vias.iter().map(|via| via.id).collect::<Vec<_>>()});
    (session, ids, items)
}

/// Pair the first channel's parts with those of channel `index`, in order.
fn pairs(ids: &[String], index: usize) -> Value {
    json!((0..3).map(|part| json!({"source":ids[part],"target":ids[index * 3 + part]})).collect::<Vec<_>>())
}

/// How many separate copper groups the pads of a channel's node form.
fn node_groups(session: &Session, ids: &[String], index: usize) -> usize {
    let view = view(session);
    let copper = view.routed_copper_presentation().unwrap().copper;
    let pads = [(0, "1"), (1, "1"), (2, "2")].map(|(part, number)| copper.pads[&(ids[index * 3 + part].clone(), number.to_owned())]);
    BTreeSet::from(pads).len()
}

/// Two channels take the layout of the first: one round its first part as it stands, one at a
/// given place and a quarter turn. Each node is one piece of copper on its own net. A dry run
/// reports the same and changes nothing, the whole copy is one undo step, and a second copy has
/// nothing left to do.
#[test]
fn matching_channels_take_the_layout_of_the_first() {
    let (mut session, ids, items) = channels(3);
    let params = json!({"items":items,"targets":[{"parts":pairs(&ids, 1)},{"parts":pairs(&ids, 2),"at":p(40 * MM, 40 * MM),"rotation":90}],
        "anchor":ids[0]});
    assert_eq!((node_groups(&session, &ids, 0), node_groups(&session, &ids, 1)), (1, 3));
    let (before, revision) = (session.snapshot().unwrap(), session.revision());
    let stands = pose(&session, &ids[3]);

    let mut dry = params.clone();
    dry["dry_run"] = json!(true);
    let planned = run(&mut session, COPY_BLOCK_LAYOUT, dry).unwrap();
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(planned["block_layout"]["added"], json!({"tracks":10,"arcs":0,"vias":4}), "{planned:#}");
    assert_eq!(planned["block_layout"]["clearance"], json!({"count":0,"findings":[]}));

    let done = run(&mut session, COPY_BLOCK_LAYOUT, params.clone()).unwrap();
    assert_eq!(done["block_layout"], planned["block_layout"]);
    assert_eq!(session.revision(), revision + 1);
    assert_eq!(pose(&session, &ids[3]), stands, "the anchor's part stays");
    assert_eq!(pose(&session, &ids[4]), (stands.0, stands.1 + 3 * MM, 90, false));
    assert_eq!(pose(&session, &ids[5]), (stands.0 - 5 * MM, stands.1 + MM, 180, false));
    // A counterclockwise quarter turn takes 3 mm down to 3 mm right, and 5 mm left to 5 mm down.
    assert_eq!(pose(&session, &ids[6]), (40 * MM, 40 * MM, 90, false));
    assert_eq!(pose(&session, &ids[7]), (43 * MM, 40 * MM, 180, false));
    assert_eq!(pose(&session, &ids[8]), (41 * MM, 45 * MM, 270, false));
    for channel in 0..3 {
        assert_eq!(node_groups(&session, &ids, channel), 1, "channel {channel}");
    }

    let copied = session.snapshot().unwrap();
    let again = run(&mut session, COPY_BLOCK_LAYOUT, params).unwrap();
    assert_eq!(again["block_layout"]["changed"], false, "{again:#}");
    assert!(Arc::ptr_eq(&copied, &session.snapshot().unwrap()));
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(session.snapshot().unwrap().board, before.board);
}

/// A part outside the copied blocks that live driving dimensions tie to a moved part moves with
/// it, and the report lists it in `followed` as well as in `moved`, also in a dry run.
#[test]
fn parts_that_dimensions_move_are_listed() {
    use crate::board::relations::{
        commands::{ADD, EDIT, FEATURES},
        tests::run as relate,
    };
    let (mut session, ids, items) = channels(3);
    let origin = |session: &mut Session, id: &str| {
        let features = relate(session, FEATURES, json!({"fp":id})).unwrap()["features"].clone();
        features.as_array().unwrap().iter().map(|item| item["reference"].clone()).find(|reference| reference["tag"] == "fp.origin").unwrap()
    };
    // The parts stand in a row, so only the horizontal distance is a measure to keep.
    let refs = [origin(&mut session, &ids[4]), origin(&mut session, &ids[7])];
    let id = relate(&mut session, ADD, json!({"relation":{"kind":"horizontal","refs":refs}})).unwrap()["id"].clone();
    relate(&mut session, EDIT, json!({"id":id,"edit":{"driving":true}})).unwrap();
    let params = json!({"items":items,"targets":[{"parts":pairs(&ids, 1)}],"anchor":ids[0],"dry_run":true});
    let report = run(&mut session, COPY_BLOCK_LAYOUT, params).unwrap()["block_layout"].clone();
    assert_eq!((&report["followed"]["count"], &report["followed"]["footprints"][0]["footprint"]), (&json!(1), &json!(ids[7])), "{report:#}");
    assert!(report["followed"]["footprints"][0]["reference"].as_str().is_some_and(|name| !name.is_empty()));
    assert!(report["moved"]["footprints"].as_array().unwrap().contains(&json!(ids[7])));
}

/// A part left out of the pairs stays where it is and is listed. Copper of the node it leaves is
/// still copied, as the other parts give that net a counterpart; copper on no paired net is not.
#[test]
fn parts_and_copper_without_a_counterpart_are_listed() {
    let (mut session, ids, items) = channels(2);
    let stands = pose(&session, &ids[5]);
    let mut two = pairs(&ids, 1);
    two.as_array_mut().unwrap().pop();
    let report = run(&mut session, COPY_BLOCK_LAYOUT, json!({"items":items,"targets":[{"parts":two}]})).unwrap()["block_layout"].clone();
    assert_eq!(report["targets"][0]["unpaired"], json!([ids[2]]));
    assert_eq!((pose(&session, &ids[5]), &report["skipped_copper"]["count"]), (stands, &json!(0)));
    session.apply("edit.undo", &json!({})).unwrap();

    let layer = copper_layers(&session)[0];
    let loose = run(&mut session, crate::ADD_TRACKS, json!({"layer":layer,"points":[p(0, -9 * MM), p(MM, -9 * MM)]})).unwrap();
    let mut more = items.clone();
    more["tracks"].as_array_mut().unwrap().push(loose["track_ids"][0].clone());
    let report = run(&mut session, COPY_BLOCK_LAYOUT, json!({"items":more,"targets":[{"parts":pairs(&ids, 1)}]})).unwrap()["block_layout"].clone();
    assert_eq!(report["skipped_copper"], json!({"count":1,"copper":loose["track_ids"]}));
    assert_eq!(report["added"]["tracks"], 5);
}

/// Old routing of a target stays unless asked to go. Asked, only copper on the target's own nets
/// is removed, not that of nets it shares with other blocks.
#[test]
fn old_routing_is_replaced_on_request() {
    let (mut session, ids, items) = channels(2);
    let layer = copper_layers(&session)[0];
    let (node, ground) = (pad(&session, &ids[3], "1"), pad(&session, &ids[3], "2"));
    let mut stub = |from: Point| {
        let params = json!({"layer":layer,"points":[from, p(from.x_nm, from.y_nm - 2 * MM)],"width_nm":200_000});
        run(&mut session, crate::ADD_TRACKS, params).unwrap()["track_ids"][0].clone()
    };
    let (old, shared) = (stub(node), stub(ground));
    let has = |session: &Session, id: &Value| view(session).tracks().iter().any(|track| json!(track.id) == *id);
    let mut params = json!({"items":items,"targets":[{"parts":pairs(&ids, 1),"at":p(30 * MM, 30 * MM)}],"anchor":ids[0]});
    let report = run(&mut session, COPY_BLOCK_LAYOUT, params.clone()).unwrap()["block_layout"].clone();
    assert!(has(&session, &old) && has(&session, &shared));
    assert_eq!((&report["detached_copper"]["count"], &report["removed"]["count"]), (&json!(2), &json!(0)));
    session.apply("edit.undo", &json!({})).unwrap();

    params["replace_routing"] = json!(true);
    let report = run(&mut session, COPY_BLOCK_LAYOUT, params).unwrap()["block_layout"].clone();
    assert!(!has(&session, &old) && has(&session, &shared));
    assert_eq!(report["removed"], json!({"count":1,"copper":[old]}));
    assert_eq!(report["detached_copper"], json!({"count":1,"copper":[shared]}));
    assert_eq!(node_groups(&session, &ids, 1), 1);
}

/// What the copy cannot do right is refused with the reason, and nothing changes.
#[test]
fn mismatched_requests_are_refused() {
    let (mut session, ids, items) = channels(3);
    run(&mut session, crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":ids[6],"x_nm":60 * MM,"y_nm":0,"rotation":45})).unwrap();
    let before = session.snapshot().unwrap();
    let pair = |source: usize, target: usize| json!({"source":ids[source],"target":ids[target]});
    let one = |parts: Value| json!({"items":items,"targets":[{"parts":parts}]});
    let mut far = one(pairs(&ids, 1));
    far["targets"][0]["at"] = json!(p(0, crate::MAX_CENTER_NM));
    let mut zones = one(pairs(&ids, 1));
    zones["items"]["zones"] = json!([Uuid::from_u128(1)]);
    let mut foreign_anchor = one(pairs(&ids, 1));
    foreign_anchor["anchor"] = json!(ids[3]);
    for (params, reason) in [
        (one(json!([pair(0, 5)])), "is not the same part"),
        (one(json!([pair(0, 3), pair(1, 7)])), "not on corresponding nets"),
        (one(json!([pair(0, 3), pair(1, 3)])), "used twice"),
        (one(json!([pair(0, 3), pair(0, 4)])), "named once per target"),
        (one(json!([pair(0, 1)])), "used twice"),
        (one(json!([pair(3, 6)])), "must be one source part"),
        (one(json!([{"source":ids[0],"target":"footprint-9999"}])), "not on this board"),
        (json!({"items":items,"targets":[{"parts":pairs(&ids, 1)},{"parts":pairs(&ids, 1)}]}), "used twice"),
        (json!({"items":items,"targets":[{"parts":pairs(&ids, 2)}],"anchor":ids[0]}), "turned 45°"),
        (far, "coordinate"),
        (zones, "leave out zones"),
        (foreign_anchor, "the anchor must be a source part"),
        // Right on top of the source block, the copied node would touch the first one.
        (json!({"items":items,"targets":[{"parts":pairs(&ids, 1),"at":p(0, 0)}],"anchor":ids[0]}), "would connect nets"),
    ] {
        let error = run(&mut session, COPY_BLOCK_LAYOUT, params.clone()).unwrap_err().to_string();
        assert!(error.contains(reason), "{reason}: {error}");
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    }
    for rotation in [45, 360] {
        let params = json!({"items":items,"targets":[{"parts":pairs(&ids, 1),"rotation":rotation}]});
        assert!(run(&mut session, COPY_BLOCK_LAYOUT, params).is_err());
    }

    let mut locked = session.project().unwrap().clone();
    let id = parse_id(&ids[4], "footprint-").unwrap();
    Arc::make_mut(&mut locked.board).footprints.iter_mut().find(|footprint| footprint.id == id).unwrap().locked = true;
    session.open_snapshot(Arc::new(locked));
    let error = run(&mut session, COPY_BLOCK_LAYOUT, one(pairs(&ids, 1))).unwrap_err().to_string();
    assert!(error.contains("locked") || error.contains("nlock"), "{error}");
}

/// Copies too close to other parts are made, with the clearance and courtyard findings listed.
#[test]
fn tight_copies_report_their_findings() {
    let (mut session, ids, items) = channels(2);
    // Next to the source block, so that the copied via track runs 0.05 mm beside a source track.
    let west = view(&session).vias()[0].at;
    let at = p(west.x_nm + 2 * MM + 250_000 + 1_000, 20 * MM);
    let params = json!({"items":items,"targets":[{"parts":pairs(&ids, 1),"at":at}],"anchor":ids[0]});
    let far = run(&mut session, COPY_BLOCK_LAYOUT, params).unwrap();
    assert_eq!(far["block_layout"]["clearance"]["count"], 0);
    session.apply("edit.undo", &json!({})).unwrap();
    let start = pad(&session, &ids[0], "2");
    let edge = start.x_nm + 30 * MM + 450_000;
    let beside = json!({"layer":copper_layers(&session)[0],"points":[p(edge, 19 * MM), p(edge, 20 * MM), p(edge, 21 * MM)],"width_nm":200_000});
    run(&mut session, crate::ADD_TRACKS, beside).unwrap();
    let params = json!({"items":items,"targets":[{"parts":pairs(&ids, 1),"at":p(30 * MM, 20 * MM)}],"anchor":ids[0]});
    let report = run(&mut session, COPY_BLOCK_LAYOUT, params).unwrap()["block_layout"].clone();
    assert!(report["clearance"]["count"].as_u64().unwrap() >= 1, "{report:#}");
    assert!(report["clearance"]["findings"][0]["items"].as_array().unwrap().iter().any(|item| item.as_str().unwrap().starts_with(&ids[3])));

    // A shorter list keeps the same order and the full count.
    let find = |limit| view(&session).clearance_findings(&BTreeMap::new(), |_| true, limit).unwrap();
    let (count, all) = find(usize::MAX);
    assert!(count >= 2 && all.len() == count, "{count}");
    assert_eq!(find(1), (count, all[..1].to_vec()));
    assert_eq!(find(0), (count, Vec::new()));
}

/// A part that only shared rails connect is suggested by where it is drawn: at the same offset
/// from the copy as from the source block. The suggestion can be used as a pair, and one drawn
/// elsewhere gets none.
#[test]
fn parts_on_shared_rails_are_suggested_by_their_place_in_the_schematic() {
    let mut session = fixture(3, false, false);
    let first = session.project().unwrap().symbols.len();
    // Beside channels 1 and 2 alike, and out of place beside channel 3.
    for (x_nm, y_nm) in [(5 * MM, 20 * MM), (35 * MM, 20 * MM), (65 * MM, 25 * MM)] {
        run(&mut session, crate::PLACE_RESISTOR, json!({"x_nm":x_nm,"y_nm":y_nm})).unwrap();
    }
    let added: Vec<_> = session.project().unwrap().symbols[first..].iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    for (index, (symbol, component)) in (0_i64..).zip(&added) {
        let definition = crate::board::definition::basic_components("resistor-0402").unwrap();
        let fields = json!({"symbol":symbol,"reference":format!("R{}", 10 + index),"value":"47"});
        run(&mut session, crate::SET_SYMBOL_FIELDS, fields).unwrap();
        let component = format!("component-{component}");
        let assign = json!({"component":component,"library":definition.library,"definition":definition.id,
            "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}});
        run(&mut session, crate::ASSIGN_FOOTPRINT, assign).unwrap();
        run(&mut session, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":index * 8 * MM,"y_nm":40 * MM})).unwrap();
        for (terminal, net) in [(0, "VCC"), (1, "GND")] {
            let project = session.project().unwrap();
            let placed = project.symbols.iter().find(|placed| placed.id() == *symbol).unwrap();
            let at = project.terminal_position(placed.terminals()[terminal]).unwrap();
            run(&mut session, crate::net_labels::ADD, json!({"name":net,"style":"global","x_nm":at.x_nm,"y_nm":at.y_nm})).unwrap();
        }
    }
    run(&mut session, crate::INITIALIZE_UPDATE_BASELINE, json!({})).unwrap();
    let ids = footprints(&session);
    let source = [&ids[0], &ids[1], &ids[2], &ids[9]];
    let found = session.execute(super::super::MATCH_BLOCK_TARGETS, &json!({"footprints":source})).unwrap()["block"]["targets"].clone();
    assert_eq!(found.as_array().unwrap().len(), 2, "{found:#}");
    assert_eq!(found[0]["undecided"], json!([{"source":ids[9],"reference":"R10","suggested":ids[10],"suggested_reference":"R11"}]));
    assert_eq!(found[1]["undecided"], json!([{"source":ids[9],"reference":"R10"}]));

    let mut parts =
        found[0]["parts"].as_array().unwrap().iter().map(|pair| json!({"source":pair["source"],"target":pair["target"]})).collect::<Vec<_>>();
    parts.push(json!({"source":ids[9],"target":ids[10]}));
    let copy = json!({"items":{"footprints":source},"targets":[{"parts":parts}]});
    assert_eq!(run(&mut session, COPY_BLOCK_LAYOUT, copy).unwrap()["block_layout"]["targets"][0]["unpaired"], json!([]));
}

/// A new track beside other copper is named after its source and target, so a dry run reports the
/// same findings as the copy itself. New IDs are random, so several copies are compared.
#[test]
fn findings_of_new_copper_are_the_same_in_a_dry_run() {
    let (mut session, ids, items) = channels(2);
    let layer = copper_layers(&session)[0];
    let at = p(30 * MM, 20 * MM);
    let (anchor, west) = (pose(&session, &ids[0]), view(&session).vias()[0].at);
    let x = at.x_nm + west.x_nm - anchor.0 - 250_000;
    // Below the copied vias, which are wider than the track.
    let beside = json!({"layer":layer,"points":[p(x, 23 * MM), p(x, 22 * MM)],"width_nm":200_000});
    let other = run(&mut session, crate::ADD_TRACKS, beside).unwrap()["track_ids"][0].clone();
    let mut params = json!({"items":items,"targets":[{"parts":pairs(&ids, 1),"at":at}],"anchor":ids[0],"dry_run":true});
    let planned = run(&mut session, COPY_BLOCK_LAYOUT, params.clone()).unwrap()["block_layout"].clone();
    params["dry_run"] = json!(false);
    for _ in 0..8 {
        let done = run(&mut session, COPY_BLOCK_LAYOUT, params.clone()).unwrap()["block_layout"].clone();
        assert_eq!(planned, done);
        session.apply("edit.undo", &json!({})).unwrap();
    }
    let done = planned;
    let findings = done["clearance"]["findings"].as_array().unwrap();
    let named = |item: &Value| items["tracks"].as_array().unwrap().iter().any(|track| *item == format!("{}@1", track.as_str().unwrap()));
    assert!(findings.iter().any(|f| f["items"].as_array().unwrap().contains(&other) && f["items"].as_array().unwrap().iter().any(named)), "{done:#}");
}

/// With replacement on, routing that already is what the copy would be stays with its IDs, so a
/// repeated request changes nothing. Only what differs goes.
#[test]
fn a_repeated_replacement_changes_nothing() {
    let (mut session, ids, items) = channels(2);
    let params = json!({"items":items,"targets":[{"parts":pairs(&ids, 1)}],"anchor":ids[0],"replace_routing":true});
    run(&mut session, COPY_BLOCK_LAYOUT, params.clone()).unwrap();
    let before = session.snapshot().unwrap();
    let again = run(&mut session, COPY_BLOCK_LAYOUT, params.clone()).unwrap()["block_layout"].clone();
    assert_eq!((&again["changed"], &again["removed"]["count"]), (&json!(false), &json!(0)), "{again:#}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));

    let node = pad(&session, &ids[3], "1");
    let stub = json!({"layer":copper_layers(&session)[0],"points":[node, p(node.x_nm, node.y_nm - 2 * MM)],"width_nm":200_000});
    let old = run(&mut session, crate::ADD_TRACKS, stub).unwrap()["track_ids"].clone();
    let report = run(&mut session, COPY_BLOCK_LAYOUT, params).unwrap()["block_layout"].clone();
    assert_eq!(report["removed"], json!({"count":1,"copper":old}));
    assert_eq!(report["added"], json!({"tracks":0,"arcs":0,"vias":0}));
}

/// A net that also has an accepted pin on a part that is not placed is shared, so its routing
/// stays.
#[test]
fn routing_of_a_net_with_an_unplaced_part_stays() {
    let (mut session, ids, items) = channels(2);
    let node = pad(&session, &ids[3], "1");
    let stub = json!({"layer":copper_layers(&session)[0],"points":[node, p(node.x_nm, node.y_nm - 2 * MM)],"width_nm":200_000});
    run(&mut session, crate::ADD_TRACKS, stub).unwrap();
    let mut two = pairs(&ids, 1);
    two.as_array_mut().unwrap().pop();
    run(&mut session, crate::board::clipboard::DELETE, json!({"items":{"footprints":[ids[5]]}})).unwrap();
    let params = json!({"items":items,"targets":[{"parts":two}],"anchor":ids[0],"replace_routing":true});
    let report = run(&mut session, COPY_BLOCK_LAYOUT, params).unwrap()["block_layout"].clone();
    assert_eq!(report["removed"]["count"], 0, "{report:#}");
}

/// The place and looks of the reference text are copied, its own words are not, and a track whose
/// pad did not move is not called detached.
#[test]
fn reference_text_takes_the_looks_and_keeps_its_words() {
    let (mut session, ids, items) = channels(2);
    let params = json!({"items":items,"targets":[{"parts":pairs(&ids, 1)}],"anchor":ids[0]});
    run(&mut session, COPY_BLOCK_LAYOUT, params.clone()).unwrap();
    for (id, text) in [(&ids[0], json!({"text":"SOURCE","rotation":90})), (&ids[4], json!({"text":"KEPT"}))] {
        run(&mut session, crate::board::reference::SET_REFERENCE_TEXT, json!({"footprint":id,"appearance":text})).unwrap();
    }
    let report = run(&mut session, COPY_BLOCK_LAYOUT, params).unwrap()["block_layout"].clone();
    let text = |id: &str| {
        let placed = session.project().unwrap().board.placement(parse_id(id, "footprint-").unwrap()).unwrap();
        placed.reference_text.clone()
    };
    let (turned, kept) = (text(&ids[3]).unwrap(), text(&ids[4]).unwrap());
    assert_eq!((turned.text, turned.rotation), (None, Some(90)));
    assert_eq!((kept.text.as_deref(), kept.rotation), (Some("KEPT"), None));
    assert_eq!((&report["moved"]["count"], &report["detached_copper"]["count"]), (&json!(1), &json!(0)), "{report:#}");
}

/// A copied piece of a route that would only touch copper of a third net is refused, although it
/// joins no two nets.
#[test]
fn a_copy_on_another_net_is_refused() {
    let (mut session, ids, mut items) = channels(3);
    // The back track alone: at its target it meets no pad of its own net.
    let back = copper_layers(&session)[1];
    let piece = view(&session).tracks().iter().find(|track| track.layer == back).unwrap().clone();
    items["tracks"] = json!([piece.id]);
    items["vias"] = json!([]);
    let anchor = pose(&session, &ids[0]);
    let at = p(60 * MM, 60 * MM);
    let there = |point: Point| p(point.x_nm - anchor.0 + at.x_nm, point.y_nm - anchor.1 + at.y_nm);
    // A route of the third channel's node that crosses the place of the copy on the back.
    let (middle, node) = (there(piece.start), pad(&session, &ids[6], "1"));
    run(&mut session, crate::ADD_VIA, json!({"at":node})).unwrap();
    run(&mut session, crate::ADD_TRACKS, json!({"layer":back,"points":[node, middle],"width_nm":200_000})).unwrap();
    let before = session.snapshot().unwrap();
    let params = json!({"items":items,"targets":[{"parts":pairs(&ids, 1),"at":at}],"anchor":ids[0]});
    let error = run(&mut session, COPY_BLOCK_LAYOUT, params).unwrap_err().to_string();
    assert!(error.contains("another net"), "{error}");
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
}

/// A track that already lies in the place of a copy is kept, but not when a part of another target
/// moves onto it.
#[test]
fn a_kept_track_under_another_net_is_refused() {
    let (mut session, ids, mut items) = channels(3);
    let (front, anchor) = (copper_layers(&session)[0], pose(&session, &ids[0]));
    let west = view(&session).vias()[0].at.x_nm;
    let piece = view(&session).tracks().iter().find(|t| t.layer == front && t.start.x_nm == west && t.end.x_nm == west).unwrap().clone();
    (items["tracks"], items["vias"]) = (json!([piece.id]), json!([]));
    let at = p(60 * MM, 60 * MM);
    let there = |point: Point| p(point.x_nm - anchor.0 + at.x_nm, point.y_nm - anchor.1 + at.y_nm);
    let (start, end) = (there(piece.start), there(piece.end));
    run(&mut session, crate::ADD_TRACKS, json!({"layer":front,"points":[start, end],"width_nm":piece.width_nm})).unwrap();
    let before = session.snapshot().unwrap();
    let mut params = json!({"items":items,"targets":[{"parts":pairs(&ids, 1),"at":at}],"anchor":ids[0]});
    let report = run(&mut session, COPY_BLOCK_LAYOUT, params.clone()).unwrap()["block_layout"].clone();
    assert_eq!(report["added"]["tracks"], 0, "{report:#}");
    session.apply("edit.undo", &json!({})).unwrap();

    // Pad 1 of the third channel's first part lands on the middle of that track.
    let reach = pad(&session, &ids[0], "1").x_nm - anchor.0;
    let onto = p(start.x_nm - reach, (start.y_nm + end.y_nm) / 2);
    params["targets"].as_array_mut().unwrap().push(json!({"parts":pairs(&ids, 2),"at":onto}));
    let error = run(&mut session, COPY_BLOCK_LAYOUT, params).unwrap_err().to_string();
    assert!(error.contains("another net"), "{error}");
    assert_eq!(session.project().unwrap().board, before.board);
}

/// Two targets that place a via at the same center get one via between them, whether the first
/// keeps the one that is there or replaces it.
#[test]
fn two_targets_never_put_two_vias_at_one_center() {
    let (mut session, ids, mut items) = channels(3);
    // All parts in a column, so that the third channel can stand turned beside the second.
    run(&mut session, crate::SET_FOOTPRINT_TRANSFORM, json!({"footprint":ids[2],"x_nm":0,"y_nm":8 * MM,"rotation":180})).unwrap();
    let (front, anchor) = (copper_layers(&session)[0], pose(&session, &ids[0]));
    let west = pad(&session, &ids[0], "1").x_nm - 2 * MM;
    let via = view(&session).vias().iter().find(|via| via.at.x_nm == west && via.at.y_nm == pad(&session, &ids[0], "1").y_nm).unwrap().id;
    (items["tracks"], items["vias"]) = (json!([]), json!([via]));
    let at = p(60 * MM, 60 * MM);
    let center = p(at.x_nm + west - anchor.0, at.y_nm);
    let first = json!({"parts":pairs(&ids, 1),"at":at,"rotation":0});
    let second = json!({"parts":pairs(&ids, 2),"at":p(2 * center.x_nm - at.x_nm, at.y_nm),"rotation":180});
    let mut params = json!({"items":items,"targets":[first],"anchor":ids[0],"replace_routing":true});
    run(&mut session, COPY_BLOCK_LAYOUT, params.clone()).unwrap();
    let stub = json!({"layer":front,"points":[pad(&session, &ids[3], "1"), center],"width_nm":200_000});
    run(&mut session, crate::ADD_TRACKS, stub).unwrap();
    let here = |session: &Session| view(session).vias().iter().filter(|via| via.at == center).map(|via| via.id).collect::<Vec<_>>();
    let [old] = here(&session)[..] else { panic!("one via at the center") };
    params["targets"].as_array_mut().unwrap().push(second);

    let report = run(&mut session, COPY_BLOCK_LAYOUT, params.clone()).unwrap()["block_layout"].clone();
    assert_eq!((here(&session), &report["conflicting_vias"]), (vec![old], &json!({"count":1,"vias":[old]})), "{report:#}");
    session.apply("edit.undo", &json!({})).unwrap();

    let mut other = session.project().unwrap().clone();
    Arc::make_mut(&mut other.board).vias.iter_mut().find(|via| via.id == old).unwrap().drill_nm -= 50_000;
    session.open_snapshot(Arc::new(other));
    let report = run(&mut session, COPY_BLOCK_LAYOUT, params).unwrap()["block_layout"].clone();
    assert!(here(&session).len() == 1 && here(&session) != [old], "{report:#}");
    assert_eq!(report["conflicting_vias"], json!({"count":1,"vias":[format!("{via}@1")]}));
}

/// Selected copper on a target's own net has no counterpart to go to. It is listed as skipped, and
/// replacing the routing leaves it.
#[test]
fn selected_copper_is_not_replaced() {
    let (mut session, ids, mut items) = channels(2);
    let node = pad(&session, &ids[3], "1");
    let own = run(&mut session, crate::ADD_VIA, json!({"at":node})).unwrap();
    let own = view(&session).vias().iter().find(|via| via.at == node).unwrap_or_else(|| panic!("{own:#}")).id;
    items["vias"].as_array_mut().unwrap().push(json!(own));
    let params = json!({"items":items,"targets":[{"parts":pairs(&ids, 1)}],"anchor":ids[0],"replace_routing":true});
    let report = run(&mut session, COPY_BLOCK_LAYOUT, params).unwrap()["block_layout"].clone();
    assert_eq!((&report["skipped_copper"], &report["removed"]["count"]), (&json!({"count":1,"copper":[own]}), &json!(0)));
    assert!(view(&session).vias().iter().any(|via| via.id == own));
}

/// A via of another size in the place of a copied one stays and is listed, unless the routing is
/// replaced.
#[test]
fn a_different_via_in_the_way_is_listed() {
    let (mut session, ids, items) = channels(2);
    let params = json!({"items":items,"targets":[{"parts":pairs(&ids, 1)}],"anchor":ids[0]});
    run(&mut session, COPY_BLOCK_LAYOUT, params.clone()).unwrap();
    let sources = items["vias"].as_array().unwrap();
    let copied = view(&session).vias().iter().find(|via| !sources.contains(&json!(via.id))).unwrap().clone();
    let mut edited = session.project().unwrap().clone();
    Arc::make_mut(&mut edited.board).vias.iter_mut().find(|via| via.id == copied.id).unwrap().drill_nm -= 50_000;
    session.open_snapshot(Arc::new(edited));
    let report = run(&mut session, COPY_BLOCK_LAYOUT, params.clone()).unwrap()["block_layout"].clone();
    assert_eq!((&report["changed"], &report["conflicting_vias"]), (&json!(false), &json!({"count":1,"vias":[copied.id]})));
    let mut replace = params;
    replace["replace_routing"] = json!(true);
    let report = run(&mut session, COPY_BLOCK_LAYOUT, replace).unwrap()["block_layout"].clone();
    assert_eq!((&report["removed"], &report["added"]["vias"]), (&json!({"count":1,"copper":[copied.id]}), &json!(1)));
    assert_eq!(report["conflicting_vias"]["count"], 0);
}

/// A via with a chosen net is copied with the target's counterpart of that net, also when no copied
/// track touches it.
#[test]
fn a_chosen_via_net_follows_to_the_counterpart_net() {
    let (mut session, ids, mut items) = channels(2);
    let via = items["vias"][0].clone();
    let rows = session.project().unwrap().inspect_net_registry().unwrap()["nets"].as_array().unwrap().clone();
    let node = parse_id(&ids[0], "footprint-").unwrap();
    // The via stays on the node's net only if that is the net it was given.
    let assigned = |session: &mut Session, anchor: &Value| {
        if run(session, crate::SET_VIA_NET, json!({"vias":[via],"target":{"kind":"derived","anchor":anchor}})).is_err() {
            return false;
        }
        let nets = Nets::new(view(session), &BoardGeometry::try_with_arcs(view(session)).unwrap());
        let on = nets.copper.iter().find(|(id, _)| json!(id) == via).map(|(_, net)| *net);
        let kept = on.is_some() && on == nets.of(node)[0];
        if !kept {
            session.apply("edit.undo", &json!({})).unwrap();
        }
        kept
    };
    assert!(rows.iter().any(|row| assigned(&mut session, &row["anchor"])));
    let request = |items: &Value| json!({"items":items,"targets":[{"parts":pairs(&ids, 1)}],"anchor":ids[0]});
    let before_copy = session.snapshot().unwrap();
    run(&mut session, COPY_BLOCK_LAYOUT, request(&items)).unwrap();
    assert_eq!(node_groups(&session, &ids, 1), 1);

    // The same via without its chosen net is another via: it stays and is listed, or is replaced.
    let sources = items["vias"].as_array().unwrap().clone();
    let chosen = view(&session).vias().iter().find(|via| !sources.contains(&json!(via.id)) && via.net_assignment.is_some()).unwrap().id;
    let mut automatic = session.project().unwrap().clone();
    Arc::make_mut(&mut automatic.board).vias.iter_mut().find(|via| via.id == chosen).unwrap().net_assignment = None;
    session.open_snapshot(Arc::new(automatic));
    let report = run(&mut session, COPY_BLOCK_LAYOUT, request(&items)).unwrap()["block_layout"].clone();
    assert_eq!((&report["changed"], &report["conflicting_vias"]), (&json!(false), &json!({"count":1,"vias":[chosen]})));
    let mut replace = request(&items);
    replace["replace_routing"] = json!(true);
    let report = run(&mut session, COPY_BLOCK_LAYOUT, replace).unwrap()["block_layout"].clone();
    assert_eq!((&report["removed"], &report["added"]["vias"]), (&json!({"count":1,"copper":[chosen]}), &json!(1)));
    let vias = view(&session).vias();
    assert!(vias.iter().any(|via| !sources.contains(&json!(via.id)) && via.net_assignment.is_some()));
    session.open_snapshot(before_copy);

    (items["tracks"], items["vias"]) = (json!([]), json!([via]));
    let before: BTreeSet<_> = view(&session).vias().iter().map(|via| via.id).collect();
    run(&mut session, COPY_BLOCK_LAYOUT, request(&items)).unwrap();
    let view = view(&session);
    let copy = view.vias().iter().find(|via| !before.contains(&via.id)).unwrap();
    let source = view.vias().iter().find(|other| json!(other.id) == via).unwrap();
    assert!(copy.net_assignment.is_some() && copy.net_assignment != source.net_assignment, "{copy:?}");
    let nets = Nets::new(view, &BoardGeometry::try_with_arcs(view).unwrap());
    assert_eq!(nets.copper[&copy.id], nets.of(parse_id(&ids[3], "footprint-").unwrap())[0].unwrap());
}

/// A track whose pad moved away counts as detached although its end now lies on the same pad of
/// another moved part.
#[test]
fn a_track_under_another_pad_is_detached() {
    let (mut session, ids, _) = channels(2);
    let node = pad(&session, &ids[3], "1");
    let stub = json!({"layer":copper_layers(&session)[0],"points":[node, p(node.x_nm, node.y_nm - 2 * MM)],"width_nm":200_000});
    let stub = run(&mut session, crate::ADD_TRACKS, stub).unwrap()["track_ids"][0].clone();
    let before = session.snapshot().unwrap();
    let mut next = (*before).clone();
    let [first, second] = [&ids[3], &ids[4]].map(|id| parse_id(id, "footprint-").unwrap());
    let placed = [first, second].map(|id| before.board.placement(id).unwrap().clone());
    for placement in Arc::make_mut(&mut next.board).footprints_mut() {
        let Some(from) = [(first, &placed[1]), (second, &placed[0])].into_iter().find(|(id, _)| *id == placement.id).map(|(_, from)| from) else {
            continue;
        };
        (placement.x_nm, placement.y_nm, placement.rotation) = (from.x_nm, from.y_nm, from.rotation);
    }
    let target = before.board_target().unwrap();
    let (old, new) = (before.board_view(target).unwrap(), next.board_view(target).unwrap());
    let moved = BTreeSet::from([ids[3].clone(), ids[4].clone()]);
    assert_eq!(json!(detached(old, new, &moved, &BTreeSet::new())), json!([stub]));
    assert!(detached(old, old, &moved, &BTreeSet::new()).is_empty());
}

/// A via that was already in the place of a copy, and that nothing gives the net its source is
/// assigned to, is refused like a new one.
#[test]
fn a_kept_via_without_its_net_is_refused() {
    let (mut session, _, items) = channels(1);
    run(&mut session, crate::ADD_VIA, json!({"at":p(70 * MM, 70 * MM)})).unwrap();
    let view = view(&session);
    let alone = view.vias().iter().find(|via| !items["vias"].as_array().unwrap().contains(&json!(via.id))).unwrap().id;
    let source = view.vias().iter().find(|via| via.id != alone).unwrap().id;
    let mut copied = Copied::default();
    copied.kept.insert(alone, Copy { source, target: 0, net: 0, needs_contact: false });
    assert!(check_copied_nets(view, &copied).is_ok());
    copied.kept.insert(alone, Copy { source, target: 0, net: 0, needs_contact: true });
    let error = check_copied_nets(view, &copied).unwrap_err().to_string();
    assert!(error.contains("cannot be assigned"), "{error}");
}

/// A via that one target added without needing contact, and that a later target kept needing it,
/// is refused when nothing gives it the net.
#[test]
fn an_added_via_kept_by_a_stricter_target_is_refused() {
    let (mut session, _, items) = channels(1);
    run(&mut session, crate::ADD_VIA, json!({"at":p(70 * MM, 70 * MM)})).unwrap();
    let view = view(&session);
    let alone = view.vias().iter().find(|via| !items["vias"].as_array().unwrap().contains(&json!(via.id))).unwrap().id;
    let source = view.vias().iter().find(|via| via.id != alone).unwrap().id;
    let mut copied = Copied::default();
    copied.added.insert(alone, Copy { source, target: 0, net: 0, needs_contact: false });
    assert!(check_copied_nets(view, &copied).is_ok());
    copied.keep_via(alone, Copy { source, target: 1, net: 0, needs_contact: true });
    let error = check_copied_nets(view, &copied).unwrap_err().to_string();
    assert!(error.contains("cannot be assigned") && error.contains("target 2"), "{error}");
}

/// A through-hole pad with its own copper on one layer has two lands but is one pad, so two
/// otherwise equal parts still have as many pads as each other.
#[test]
fn a_pad_split_by_layer_copper_counts_once() {
    use crate::board::{
        definition::PadShape,
        padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack, SET_PAD_PROPERTIES},
    };
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    run(&mut session, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2})).unwrap();
    let definition = crate::board::definition::basic_components("header-1x02-254").unwrap();
    for index in 0..2 {
        let before: BTreeSet<_> = session.project().unwrap().components().map(|component| component.id()).collect();
        run(&mut session, crate::PLACE_RESISTOR, json!({"x_nm":index * 10 * MM,"y_nm":0})).unwrap();
        let component = session.project().unwrap().components().map(|component| component.id()).find(|id| !before.contains(id)).unwrap();
        let assign = json!({"component":component,"library":definition.library,"definition":definition.id,
            "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}});
        run(&mut session, crate::ASSIGN_FOOTPRINT, assign).unwrap();
        run(&mut session, crate::PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":index * 10 * MM,"y_nm":0})).unwrap();
    }
    let parts: Vec<String> = view(&session).footprints().map(|footprint| footprint.id).collect();
    let mut pad = view(&session).pad_properties(&parts[0], "1").unwrap().effective.clone();
    let geometry = LandGeometry { width_nm: 2 * MM, height_nm: 2 * MM, rotation: 0, shape: PadShape::Rectangle, corner_radius_nm: 0 };
    let land = OffsetLand { geometry, offset: p(0, 0) };
    pad.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Shape { land } }],
        ..PadStack::default()
    }));
    run(&mut session, SET_PAD_PROPERTIES, json!({"footprint":parts[0],"pad":"1","properties":pad})).unwrap();
    let view = view(&session);
    let split = view.footprint(&parts[0]).unwrap().pads.into_iter().find(|pad| pad.number == "1").unwrap();
    assert_eq!(crate::board::track::split_lands(&parts[0], split).count(), 2, "the pad has a land per layer group");
    let nets = Nets::new(view, &BoardGeometry::try_with_arcs(view).unwrap());
    let [a, b] = [&parts[0], &parts[1]].map(|id| nets.of(parse_id(id, "footprint-").unwrap()).len());
    assert_eq!((a, b), (2, 2));
}

/// Copies that share a kept via need its contacts as soon as one of them does, in either order.
#[test]
fn a_shared_via_keeps_the_stricter_need() {
    for order in [[true, false], [false, true], [false, false]] {
        let (id, mut copied) = (Uuid::from_u128(1), Copied::default());
        for (target, needs_contact) in order.into_iter().enumerate() {
            copied.keep_via(id, Copy { source: Uuid::from_u128(2), target, net: 0, needs_contact });
        }
        let kept = &copied.kept[&id];
        assert_eq!((kept.needs_contact, kept.target), (order.contains(&true), usize::from(order[1])));
    }
}

/// A kept track that already shorts its net to another one is refused, although the copy does not
/// make that short.
#[test]
fn a_kept_track_in_a_short_is_refused() {
    let (session, ids, _) = channels(1);
    let mut next = (*session.snapshot().unwrap()).clone();
    let target = next.board_target().unwrap();
    let copied = |project: &Project, id: Uuid| {
        let view = project.board_view(target).unwrap();
        let nets = Nets::new(view, &BoardGeometry::try_with_arcs(view).unwrap());
        let mut copied = Copied::default();
        let net = nets.of(parse_id(&ids[0], "footprint-").unwrap())[0].unwrap();
        copied.kept.insert(id, Copy { source: id, target: 0, net, needs_contact: false });
        check_copied_nets(view, &copied).map_err(|error| error.to_string())
    };
    let front = copper_layers(&session)[0];
    let start = pad(&session, &ids[0], "1");
    let track = next.board.tracks.iter().find(|t| t.layer == front && t.start == start).unwrap().clone();
    assert_eq!(copied(&next, track.id), Ok(()));
    let bridge = Track { id: Uuid::from_u128(1), start, end: pad(&session, &ids[0], "2"), ..track.clone() };
    Arc::make_mut(&mut next.board).tracks.push(bridge);
    assert!(copied(&next, track.id).unwrap_err().contains("another net"));
}

/// Replacing the routing keeps the board-local net of copper that stays. New IDs are random, so
/// several copies are made.
#[test]
fn replaced_routing_keeps_the_local_nets_of_other_copper() {
    use crate::board::local_nets::{LocalNets, Row};
    let (mut session, ids, items) = channels(2);
    let layer = copper_layers(&session)[0];
    let node = pad(&session, &ids[3], "1");
    for points in [[p(70 * MM, 70 * MM), p(75 * MM, 70 * MM)], [node, p(node.x_nm, node.y_nm - 2 * MM)]] {
        run(&mut session, crate::ADD_TRACKS, json!({"layer":layer,"points":points,"width_nm":200_000})).unwrap();
    }
    let apart = view(&session).tracks().iter().find(|track| track.start.y_nm == 70 * MM).unwrap().id;
    let rows = vec![Row::Net { id: 1, name: "LOCAL".into() }, Row::Copper { object: apart, net: 1 }];
    let mut with_local = session.project().unwrap().clone();
    let nets = LocalNets::from_rows(rows.clone(), &with_local.board).unwrap();
    Arc::make_mut(&mut with_local.board).local_nets = Arc::new(nets);
    session.open_snapshot(Arc::new(with_local));
    for _ in 0..8 {
        let params = json!({"items":items,"targets":[{"parts":pairs(&ids, 1)}],"anchor":ids[0],"replace_routing":true});
        let report = run(&mut session, COPY_BLOCK_LAYOUT, params).unwrap()["block_layout"].clone();
        assert_eq!((&report["removed"]["count"], &report["added"]["tracks"]), (&json!(1), &json!(5)), "{report:#}");
        assert_eq!(session.project().unwrap().board.local_nets.rows(), rows);
        session.apply("edit.undo", &json!({})).unwrap();
    }
}

/// A via that is itself new goes by its source and target, so that a dry run names it too.
#[test]
fn new_copper_is_named_after_its_source_and_target() {
    let [source, id, other] = [1, 2, 3].map(Uuid::from_u128);
    let mut copied = Copied::default();
    copied.added.insert(id, Copy { source, target: 1, net: 0, needs_contact: false });
    assert_eq!(copied.name(&id), Some(format!("{source}@2")));
    assert_eq!(copied.name(&other), None);
}
