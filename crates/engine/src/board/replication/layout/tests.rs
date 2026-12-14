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
    assert!(session.project().unwrap().same_document(&before));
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

    let loose = run(&mut session, crate::ADD_TRACKS, json!({"layer":copper_layers(&session)[0],"points":[p(0, -9 * MM), p(MM, -9 * MM)]})).unwrap();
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
    far["targets"][0]["at"] = json!(p(crate::MAX_CENTER_NM, 0));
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
    let neighbour = p(start.x_nm + 30 * MM, 20 * MM);
    run(
        &mut session,
        crate::ADD_TRACKS,
        json!({"layer":copper_layers(&session)[0],"points":[p(neighbour.x_nm + 600_000, neighbour.y_nm - MM), p(neighbour.x_nm + 600_000, neighbour.y_nm + MM)],"width_nm":200_000}),
    )
    .unwrap();
    let params = json!({"items":items,"targets":[{"parts":pairs(&ids, 1),"at":p(30 * MM, 20 * MM)}],"anchor":ids[0]});
    let report = run(&mut session, COPY_BLOCK_LAYOUT, params).unwrap()["block_layout"].clone();
    assert!(report["clearance"]["count"].as_u64().unwrap() >= 1, "{report:#}");
    assert!(report["clearance"]["findings"][0]["items"].as_array().unwrap().iter().any(|item| item.as_str().unwrap().starts_with(&ids[3])));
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
