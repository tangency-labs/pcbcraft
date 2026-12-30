use super::*;
use crate::{
    ADD_DRAWING, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR,
    board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        definition::basic_components,
        drc::{Kind, Rules},
        track::tests::view,
        update::INITIALIZE_BASELINE,
        zones::ADD_ZONE,
    },
    persistence::encode_documents,
};

/// Run a production command at the current revision.
fn run(s: &mut Session, command: &str, mut params: Value) -> Value {
    params["expected_revision"] = json!(s.revision());
    s.execute(command, &params).unwrap()
}

/// A derived target for the registry net with this display name.
fn net_target(s: &Session, name: &str) -> Value {
    let rows = s.project().unwrap().inspect_net_registry().unwrap();
    let row = rows["nets"].as_array().unwrap().iter().find(|row| row["name"] == name).unwrap().clone();
    json!({"kind":"derived","anchor":row["anchor"]})
}

/// Copper layer IDs in stack order: Top, Inner 1, Inner 2, Bottom. The view lists layers by
/// ID, so pick them by name.
fn copper(s: &Session) -> Vec<Uuid> {
    let layers = view(s).layers();
    ["Top", "Inner 1", "Inner 2", "Bottom"].map(|name| layers.iter().find(|layer| layer.name == name).unwrap().id).to_vec()
}

/// Two 0402 capacitors at (0, 0) and (4 mm, 0), each with pad 1 on 3V3 and pad 2 on GND, on a
/// four-layer 20 mm board centred on the origin. GND fills Inner 1 and 3V3 fills Inner 2.
fn decoupling_board() -> (Session, Vec<String>) {
    decoupling_board_at(0, 10_000_000)
}

/// Shift both components and the left outline edge for coordinate-limit cases.
fn decoupling_board_at(origin: i64, right: i64) -> (Session, Vec<String>) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let definition = basic_components("capacitor-0402").unwrap();
    for index in 0..2 {
        run(&mut s, PLACE_RESISTOR, json!({"x_nm":index * 20_000_000,"y_nm":0}));
    }
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| (symbol.id(), symbol.component)).collect();
    for (index, (_, component)) in symbols.iter().enumerate() {
        let component = format!("component-{component}");
        run(
            &mut s,
            ASSIGN_FOOTPRINT,
            json!({"component":component,"library":definition.library,"definition":definition.id,
                "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
        );
        run(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"component":component,"x_nm":origin + index as i64 * 4_000_000,"y_nm":0}));
    }
    for symbol in 0..2 {
        for (terminal, name) in [(0, "3V3"), (1, "GND")] {
            let project = s.project().unwrap();
            let at = project.terminal_position(project.symbols[symbol].terminals()[terminal]).unwrap();
            run(&mut s, crate::net_labels::ADD, json!({"name":name,"style":"global","x_nm":at.x_nm,"y_nm":at.y_nm}));
        }
    }
    run(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":4,"resolve_existing_footprints":true}));
    run(&mut s, INITIALIZE_BASELINE, json!({}));
    let outline = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let corners = |half: i64| json!([{"x_nm":-half,"y_nm":-half},{"x_nm":half,"y_nm":-half},{"x_nm":half,"y_nm":half},{"x_nm":-half,"y_nm":half}]);
    let mut points = corners(10_000_000);
    for point in points.as_array_mut().unwrap() {
        point["x_nm"] = json!(if point["x_nm"].as_i64().unwrap() < 0 { origin - 10_000_000 } else { right });
    }
    run(&mut s, ADD_DRAWING, json!({"layer":outline,"points":points,"closed":true}));
    let footprints = view(&s).footprints().map(|footprint| footprint.id).collect();
    if origin != 0 {
        return (s, footprints);
    }
    let layers = copper(&s);
    for (layer, name) in [(layers[1], "GND"), (layers[2], "3V3")] {
        let target = net_target(&s, name);
        run(&mut s, ADD_ZONE, json!({"layer":layer,"target":target,"points":corners(9_000_000)}));
    }
    (s, footprints)
}

/// The board UUID, as the command requires it.
fn board(s: &Session) -> Value {
    json!(s.project().unwrap().board_target().unwrap().board)
}

/// The center of one pad.
fn pad_center(s: &Session, footprint: &str, number: &str) -> Point {
    view(s).footprints().find(|f| f.id == footprint).unwrap().pads.into_iter().find(|p| p.number == number).unwrap().center
}

/// A 0402 decoupling capacitor's GND pad gets one short stub from its centre to a via that
/// sits on the GND plane, just clear of the pad. The reply's IDs name exactly the new copper,
/// and the board then has no clearance or short findings.
#[test]
fn a_decoupling_cap_gets_a_stub_and_via_on_its_plane() {
    let (mut s, footprints) = decoupling_board();
    let b = board(&s);
    let before = s.revision();
    let reply = run(&mut s, FANOUT_PADS, json!({"board":b,"pads":[{"footprint":footprints[0],"pad":"2"}]}));
    let report = &reply["fanout"];
    assert_eq!(reply["revision"], json!(s.revision()));
    assert!(s.revision() > before);
    assert_eq!(report["applied"], true);
    assert_eq!(report["refused"], json!([]));
    let row = &report["fanned"][0];
    assert_eq!(row["net"], "GND");
    assert_eq!(row["direction"], "right", "the GND pad is on the +X side, so it fans out away from the part");
    let center = pad_center(&s, &footprints[0], "2");
    let via = view(&s).vias().iter().find(|via| json!(via.id) == row["via_id"]).unwrap().clone();
    let track = view(&s).tracks().iter().find(|track| json!([track.id]) == row["track_ids"]).unwrap().clone();
    assert_eq!((view(&s).vias().len(), view(&s).tracks().len()), (1, 1));
    assert_eq!((track.start, track.end, track.layer), (center, via.at, copper(&s)[0]));
    assert_eq!(via.at.y_nm, center.y_nm);
    let stub = via.at.x_nm - center.x_nm;
    assert!((500_000..=1_000_000).contains(&stub), "stub {stub} nm should be short");
    let gnd = view(&s).zones().iter().find(|zone| zone.on_layer(copper(&s)[1])).unwrap().clone();
    assert!(gnd.contains(via.at));
    let report = view(&s).check_design(Rules::default());
    for kind in [Kind::Clearance, Kind::Short] {
        assert_eq!(report.counts.get(&kind).copied().unwrap_or(0), 0, "{kind:?}");
    }
}

/// A circular track elsewhere on the board changes nothing about a fan-out: the stub and via
/// land where they do without it, and the arc stays.
#[test]
fn a_pad_fans_out_beside_a_circular_track() {
    let (mut straight, footprints) = decoupling_board();
    let mut curved = Session::default();
    curved.open_snapshot(straight.snapshot().unwrap());
    let arc = json!({"id":Uuid::from_u128(0xa11c),"layer":copper(&curved)[0],"width_nm":250_000,"direction":"clockwise",
        "center":{"x_nm":-5_000_000,"y_nm":5_000_000},"start":{"x_nm":-4_000_000,"y_nm":5_000_000},"end":{"x_nm":-5_000_000,"y_nm":6_000_000}});
    let b = board(&curved);
    run(&mut curved, crate::board::arc::SET_ARCS, json!({"board":b,"arcs":[arc]}));
    let arcs = view(&curved).arc_tracks().to_vec();
    let mut signal = Session::default();
    signal.open_snapshot(curved.snapshot().unwrap());
    let mut params = json!({"board":b,"pads":[{"footprint":footprints[0],"pad":"2"}],"direction":"right","dry_run":true});
    let preview = run(&mut signal, ESCAPE_PADS, params.clone());
    assert_eq!(preview["escape"]["refused"], json!([]), "{preview}");
    assert!(view(&signal).tracks().is_empty());
    params["dry_run"] = json!(false);
    let applied = run(&mut signal, ESCAPE_PADS, params);
    assert_eq!(applied["escape"]["escaped"][0]["endpoint"], preview["escape"]["escaped"][0]["endpoint"]);
    assert_eq!(view(&signal).tracks().len(), 1);
    assert_eq!(view(&signal).arc_tracks(), arcs);
    for s in [&mut straight, &mut curved] {
        let b = board(s);
        let reply = run(s, FANOUT_PADS, json!({"board":b,"pads":[{"footprint":footprints[0],"pad":"2"}]}));
        assert_eq!((&reply["fanout"]["applied"], &reply["fanout"]["refused"]), (&json!(true), &json!([])));
    }
    let copper_of = |s: &Session| {
        let (tracks, vias) = (view(s).tracks(), view(s).vias());
        assert_eq!((tracks.len(), vias.len()), (1, 1));
        (tracks[0].start, tracks[0].end, tracks[0].layer, vias[0].at)
    };
    assert_eq!(copper_of(&curved), copper_of(&straight));
    assert_eq!(view(&curved).arc_tracks(), arcs);
}

/// A 3V3 via just right of the second capacitor's GND pad blocks it: that pad is refused with
/// the rule and the blocking via, and the first capacitor's GND pad still gets its via. With
/// all_or_nothing the same request changes nothing.
#[test]
fn a_blocked_pad_is_refused_with_its_reason() {
    let (mut s, footprints) = decoupling_board();
    let b = board(&s);
    let blocked_at = pad_center(&s, &footprints[1], "2");
    let target = net_target(&s, "3V3");
    run(&mut s, crate::ADD_VIA, json!({"at":{"x_nm":blocked_at.x_nm + 1_350_000,"y_nm":blocked_at.y_nm},"target":target}));
    let blocker = view(&s).vias()[0].id;
    let pads = json!([{"footprint":footprints[0],"pad":"2"},{"footprint":footprints[1],"pad":"2"}]);
    let params = |all| json!({"board":b,"pads":pads,"direction":"right","max_reach_nm":0,"all_or_nothing":all});
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let reply = run(&mut s, FANOUT_PADS, params(true));
    assert_eq!((reply["fanout"]["applied"].clone(), reply["fanout"]["fanned"].as_array().unwrap().len()), (json!(false), 1));
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);

    let reply = run(&mut s, FANOUT_PADS, params(false));
    let report = &reply["fanout"];
    assert_eq!(report["applied"], true);
    assert_eq!(report["fanned"][0]["pad"], json!({"footprint":footprints[0],"pad":"2"}));
    let refused = report["refused"].as_array().unwrap();
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0]["reason"], "no_free_spot");
    assert_eq!(refused[0]["pad"], json!({"footprint":footprints[1],"pad":"2"}));
    let blocked = &refused[0]["blocked"];
    assert!(matches!(blocked["rule"].as_str(), Some("copper_clearance" | "conflicting_contact")), "{blocked}");
    assert_eq!(blocked["other_object"], blocker.to_string());
    assert!(blocked["actual_nm"].as_i64().unwrap() < blocked["required_nm"].as_i64().unwrap(), "{blocked}");
    let applied = s.revision();
    assert!(applied > revision);

    // The fanned pad now reaches the plane; asking again refuses it without editing.
    let again = run(&mut s, FANOUT_PADS, json!({"board":b,"pads":[{"footprint":footprints[0],"pad":"2"}]}));
    assert_eq!(s.revision(), applied);
    assert_eq!(again["fanout"]["refused"][0]["reason"], "already_connected", "{again}");
}

/// A preview reports the same placement without IDs and changes nothing; applying the same
/// request lands the vias where the preview said.
#[test]
fn dry_run_changes_nothing() {
    let (mut s, footprints) = decoupling_board();
    let b = board(&s);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    let params = json!({"board":b,"footprint":footprints[0],"dry_run":true});
    let preview = run(&mut s, FANOUT_PADS, params.clone());
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    let report = &preview["fanout"];
    assert_eq!((report["dry_run"].clone(), report["applied"].clone()), (json!(true), json!(false)));
    let rows = report["fanned"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "both pads of the capacitor are on plane nets");
    assert!(rows.iter().all(|row| row.get("via_id").is_none() && row.get("track_ids").is_none()));

    let other = run(&mut s, FANOUT_PADS, json!({"board":b,"footprint":footprints[1],"dry_run":true}));
    assert_ne!(report["proposal_hash"], other["fanout"]["proposal_hash"]);
    let mut apply = params;
    apply["dry_run"] = json!(false);
    let applied = run(&mut s, FANOUT_PADS, apply);
    let at = |report: &Value| report["fanout"]["fanned"].as_array().unwrap().iter().map(|row| row["via"]["at"].clone()).collect::<Vec<_>>();
    assert_eq!(at(&preview), at(&applied));
    let hash = report["proposal_hash"].as_str().unwrap();
    assert_eq!(hash.len(), 64);
    assert_eq!(applied["fanout"]["proposal_hash"], hash);
}

/// Fanning out every plane pad of both capacitors is one undo step: one Undo restores the
/// earlier bytes, and Redo brings back the same copper.
#[test]
fn one_undo_removes_the_whole_fanout() {
    let (mut s, footprints) = decoupling_board();
    let b = board(&s);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let pads: Vec<_> = footprints.iter().flat_map(|f| ["1", "2"].map(|pad| json!({"footprint":f,"pad":pad}))).collect();
    let reply = run(&mut s, FANOUT_PADS, json!({"board":b,"pads":pads}));
    assert_eq!(reply["fanout"]["fanned"].as_array().unwrap().len(), 4, "{reply}");
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!((view(&s).vias().len(), view(&s).tracks().len()), (4, 4));
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
}

/// Candidate order is fixed: outward first, then the two sideways directions, then the outward
/// diagonals; a pad at its footprint origin tries all eight compass directions from +X.
#[test]
fn candidate_directions_are_deterministic() {
    let origin = Point { x_nm: 0, y_nm: 0 };
    let left = Point { x_nm: -500_000, y_nm: 100 };
    assert_eq!(directions(Direction::Auto, left, origin), vec![[-1, 0], [0, -1], [0, 1], [-1, -1], [-1, 1]]);
    assert_eq!(directions(Direction::Outward, left, origin), vec![[-1, 0]]);
    assert_eq!(directions(Direction::Up, left, origin), vec![[0, -1]]);
    assert_eq!(directions(Direction::Auto, origin, origin).len(), 8);
    assert!(directions(Direction::Outward, origin, origin).is_empty());
}

/// A net whose only plane lies far from its pads is refused as `plane_out_of_reach` in both
/// pad-list and footprint mode, and every refused row names the pad's net and net ID.
#[test]
fn a_distant_plane_is_out_of_reach_in_both_modes() {
    let (mut s, footprints) = decoupling_board();
    let b = board(&s);
    let inner = copper(&s)[1];
    let gnd = view(&s).zones().iter().find(|zone| zone.on_layer(inner)).unwrap().id;
    run(&mut s, crate::board::zones::DELETE_ZONES, json!({"zones":[gnd]}));
    let corner = json!([{"x_nm":7_000_000,"y_nm":7_000_000},{"x_nm":9_000_000,"y_nm":7_000_000},{"x_nm":9_000_000,"y_nm":9_000_000},{"x_nm":7_000_000,"y_nm":9_000_000}]);
    let target = net_target(&s, "GND");
    run(&mut s, ADD_ZONE, json!({"layer":inner,"target":target,"points":corner}));
    let gnd_id =
        s.project().unwrap().inspect_net_registry().unwrap()["nets"].as_array().unwrap().iter().find(|row| row["name"] == "GND").unwrap()["id"]
            .clone();

    let listed = run(&mut s, FANOUT_PADS, json!({"board":b,"pads":[{"footprint":footprints[0],"pad":"2"}],"dry_run":true}));
    let row = &listed["fanout"]["refused"][0];
    assert_eq!((row["reason"].as_str(), row["net"].as_str()), (Some("plane_out_of_reach"), Some("GND")), "{listed}");
    assert_eq!(row["net_id"], gnd_id);
    assert!(row.get("blocked").is_none());

    let whole = run(&mut s, FANOUT_PADS, json!({"board":b,"footprint":footprints[0],"dry_run":true}));
    let report = &whole["fanout"];
    assert_eq!(report["refused"].as_array().unwrap().len(), 1, "{whole}");
    assert_eq!(report["refused"][0]["reason"], "plane_out_of_reach");
    assert_eq!(report["refused"][0]["pad"], json!({"footprint":footprints[0],"pad":"2"}));
    assert_eq!(report["fanned"][0]["net"], "3V3");
}

/// Two GND pads already joined by a track, with no via on that island, are both fanned out in
/// one all_or_nothing request: a connection planned by the request does not refuse a later pad.
#[test]
fn pads_sharing_an_island_both_fan_out_with_all_or_nothing() {
    let (mut s, footprints) = decoupling_board();
    let b = board(&s);
    let (a, c) = (pad_center(&s, &footprints[0], "2"), pad_center(&s, &footprints[1], "2"));
    let up = |p: Point| json!({"x_nm":p.x_nm,"y_nm":p.y_nm - 1_500_000});
    let top = copper(&s)[0];
    run(&mut s, crate::ADD_TRACKS, json!({"layer":top,"width_nm":250_000,"points":[a, up(a), up(c), c]}));
    let pads = json!([{"footprint":footprints[0],"pad":"2"},{"footprint":footprints[1],"pad":"2"}]);
    let reply = run(&mut s, FANOUT_PADS, json!({"board":b,"pads":pads,"direction":"right","all_or_nothing":true}));
    let report = &reply["fanout"];
    assert_eq!((report["applied"].clone(), report["refused"].clone()), (json!(true), json!([])), "{reply}");
    assert_eq!(report["fanned"].as_array().unwrap().len(), 2);
}

/// The GND plane narrowed to a 2 mm strip around the pad, and the pad joined by a track to an
/// existing GND via 3 mm above it, outside the strip. That via is no evidence of a plane
/// connection, so the pad still gets a candidate in a preview and in the applied edit; once its
/// new via lands in the strip, asking again refuses it as `already_connected`.
#[test]
fn an_existing_via_off_the_plane_keeps_the_pad_eligible() {
    let (mut s, footprints) = decoupling_board();
    let b = board(&s);
    let inner = copper(&s)[1];
    let gnd = view(&s).zones().iter().find(|zone| zone.on_layer(inner)).unwrap().id;
    run(&mut s, crate::board::zones::DELETE_ZONES, json!({"zones":[gnd]}));
    let strip = json!([{"x_nm":-9_000_000,"y_nm":-1_000_000},{"x_nm":9_000_000,"y_nm":-1_000_000},{"x_nm":9_000_000,"y_nm":1_000_000},{"x_nm":-9_000_000,"y_nm":1_000_000}]);
    let target = net_target(&s, "GND");
    run(&mut s, ADD_ZONE, json!({"layer":inner,"target":target,"points":strip}));
    let pad = pad_center(&s, &footprints[0], "2");
    let above = Point { x_nm: pad.x_nm, y_nm: pad.y_nm - 3_000_000 };
    run(&mut s, crate::ADD_VIA, json!({"at":above,"target":target}));
    let top = copper(&s)[0];
    run(&mut s, crate::ADD_TRACKS, json!({"layer":top,"width_nm":250_000,"points":[pad, above]}));
    let strip_zone = view(&s).zones().iter().find(|zone| zone.on_layer(inner)).unwrap().clone();
    assert!(!strip_zone.contains(above) && strip_zone.contains(pad));

    let pads = json!([{"footprint":footprints[0],"pad":"2"}]);
    let preview = run(&mut s, FANOUT_PADS, json!({"board":b,"pads":pads,"direction":"right","dry_run":true}));
    assert_eq!(preview["fanout"]["refused"], json!([]), "{preview}");
    assert_eq!(preview["fanout"]["fanned"].as_array().unwrap().len(), 1, "{preview}");

    let applied = run(&mut s, FANOUT_PADS, json!({"board":b,"pads":pads,"direction":"right"}));
    let report = &applied["fanout"];
    assert_eq!((report["applied"].clone(), report["refused"].clone()), (json!(true), json!([])), "{applied}");
    let via = view(&s).vias().iter().find(|via| json!(via.id) == report["fanned"][0]["via_id"]).unwrap().clone();
    assert!(strip_zone.contains(via.at));
    assert_eq!(report["fanned"][0]["via"]["at"], preview["fanout"]["fanned"][0]["via"]["at"]);

    let revision = s.revision();
    let again = run(&mut s, FANOUT_PADS, json!({"board":b,"pads":pads}));
    assert_eq!(s.revision(), revision);
    assert_eq!(again["fanout"]["refused"][0]["reason"], "already_connected", "{again}");
}

/// An existing GND via inside the plane's outline but in a gap of its fill, cut by a pour
/// keepout on the plane's layer, cannot reach the plane: the pad joined to it stays eligible
/// instead of being refused as `already_connected`.
#[test]
fn an_existing_via_in_a_gap_of_the_plane_fill_keeps_the_pad_eligible() {
    let (mut s, footprints) = decoupling_board();
    let b = board(&s);
    let inner = copper(&s)[1];
    let gnd = net_target(&s, "GND");
    let pad = pad_center(&s, &footprints[0], "2");
    let above = Point { x_nm: pad.x_nm, y_nm: pad.y_nm - 3_000_000 };
    run(&mut s, crate::ADD_VIA, json!({"at":above,"target":gnd}));
    let top = copper(&s)[0];
    run(&mut s, crate::ADD_TRACKS, json!({"layer":top,"width_nm":250_000,"points":[pad, above]}));
    let (x, y) = (above.x_nm, above.y_nm);
    let gap = [(-1, -1), (1, -1), (1, 1), (-1, 1)].map(|(dx, dy)| Point { x_nm: x + dx * 1_000_000, y_nm: y + dy * 1_000_000 });
    let mut project = s.snapshot().unwrap();
    let keepout = crate::board::zones::PourKeepout { name: "Gap".into(), layers: vec![inner], points: gap.to_vec(), holes: Vec::new() };
    Arc::make_mut(&mut Arc::make_mut(&mut project).board).pour_keepouts.push(keepout);
    s.open_snapshot(project);
    let plane = view(&s).zones().iter().find(|zone| zone.on_layer(inner) && zone.options.priority == 0).unwrap().clone();
    assert!(plane.contains(above));

    let pads = json!([{"footprint":footprints[0],"pad":"2"}]);
    let preview = run(&mut s, FANOUT_PADS, json!({"board":b,"pads":pads,"direction":"right","dry_run":true}));
    assert_eq!(preview["fanout"]["refused"], json!([]), "{preview}");
    assert_eq!(preview["fanout"]["fanned"].as_array().unwrap().len(), 1, "{preview}");
}

/// A board cut-out between the pad and every via spot that clears it blocks the stub, not just
/// the via: the pad is refused instead of getting a stub across the slot.
#[test]
fn a_stub_may_not_cross_a_board_cut_out() {
    let (mut s, footprints) = decoupling_board();
    let b = board(&s);
    let pad = pad_center(&s, &footprints[0], "2");
    let outline = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let (x0, x1) = (pad.x_nm + 500_000, pad.x_nm + 600_000);
    let slot = json!([{"x_nm":x0,"y_nm":-1_000_000},{"x_nm":x1,"y_nm":-1_000_000},{"x_nm":x1,"y_nm":1_000_000},{"x_nm":x0,"y_nm":1_000_000}]);
    run(&mut s, ADD_DRAWING, json!({"layer":outline,"points":slot,"closed":true}));
    let reply = run(&mut s, FANOUT_PADS, json!({"board":b,"pads":[{"footprint":footprints[0],"pad":"2"}],"direction":"right","dry_run":true}));
    let report = &reply["fanout"];
    assert_eq!(report["fanned"], json!([]), "{reply}");
    assert_eq!(report["refused"][0]["reason"], "no_free_spot");
}

/// The net filter counts characters, as its schema does: 256 three-byte characters pass and
/// 257 are refused.
#[test]
fn net_filter_length_counts_characters() {
    assert!(validate_nets(&json!(["界".repeat(256)])).is_ok());
    assert!(validate_nets(&json!(["界".repeat(257)])).is_err());
}

/// A mounting-layer pad-stack override may be a polygon that does not enclose the pad anchor,
/// so the pad's copper lies beside the point the stub starts from. Here the land is a 0.5 mm
/// square 0.7 mm to 1.2 mm above the anchor; every spot below the pad is refused as
/// `stub_misses_pad` instead of getting a stub that never reaches the pad's copper.
#[test]
fn a_stub_that_misses_an_offset_land_is_refused() {
    use crate::board::definition::PadShape;
    let (mut s, footprints) = decoupling_board();
    let b = board(&s);
    let corner = |x_nm, y_nm| Point { x_nm, y_nm };
    let square = [corner(-250_000, -1_200_000), corner(250_000, -1_200_000), corner(250_000, -700_000), corner(-250_000, -700_000)];
    set_mounting_land(&mut s, &footprints[0], 500_000, PadShape::Polygon { points: square.into(), stroke_nm: 0 });
    let pads = json!([{"footprint":footprints[0],"pad":"2"}]);
    let reply = run(&mut s, FANOUT_PADS, json!({"board":b,"pads":pads,"direction":"down","dry_run":true}));
    let report = &reply["fanout"];
    assert_eq!(report["fanned"], json!([]), "{reply}");
    assert_eq!(report["refused"][0]["reason"], "no_free_spot", "{reply}");
    assert_eq!(report["refused"][0]["blocked"]["rule"], "stub_misses_pad", "{reply}");
}

/// Override the right pad's mounting copper without changing the assigned net.
fn set_mounting_land(s: &mut Session, footprint: &str, size: i64, shape: crate::board::definition::PadShape) {
    use crate::board::padstack::{CopperOverride, CopperSelector, LandGeometry, LayerFeature, OffsetLand, PadStack, SET_PAD_PROPERTIES};
    let mut properties = view(s).pad_properties(footprint, "2").unwrap().effective.clone();
    let geometry = LandGeometry { width_nm: size, height_nm: size, rotation: 0, shape, corner_radius_nm: 0 };
    let land = OffsetLand { geometry, offset: Point { x_nm: 0, y_nm: 0 } };
    properties.pad_stack = Some(Box::new(PadStack {
        copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Shape { land } }],
        ..PadStack::default()
    }));
    run(s, SET_PAD_PROPERTIES, json!({"footprint":footprint,"pad":"2","properties":properties}));
}

/// The cardinal ray leaves both copper and the array at the same edge.
#[test]
fn escape_pads_keeps_a_zero_reach_surface_escape_on_a_translated_chamfered_land() {
    use crate::board::definition::PadShape;
    let (mut s, footprints) = decoupling_board_at(100_000_021, 110_000_000);
    let shape = PadShape::ChamferedRectangle { rounding_ppm: 0, chamfer_ppm: 200_000, chamfered: [true; 4], offset_nm: 0 };
    set_mounting_land(&mut s, &footprints[0], 600_000, shape);
    let pads = json!([{"footprint":footprints[0],"pad":"2"}]);
    let params = json!({"board":board(&s),"pads":pads,"direction":"right","max_reach_nm":0,"dry_run":true});
    let reply = run(&mut s, ESCAPE_PADS, params);
    assert_eq!(reply["escape"]["refused"], json!([]), "{reply}");
    assert_eq!(reply["escape"]["escaped"].as_array().unwrap().len(), 1);
    assert!(reply["escape"]["escaped"][0]["via"].is_null(), "{reply}");
}

/// Unconnected copper across every spot below a pad: a serpentine of overlapping 0.15 mm
/// segments from 0.6 mm to 6.9 mm below the pad centre, 1 mm wide.
fn block_below(s: &mut Session, pad: Point) {
    let top = copper(s)[0];
    let mut points = Vec::new();
    for row in 0..64i64 {
        let y_nm = pad.y_nm + 600_000 + row * 100_000;
        let (left, right) = (json!({"x_nm":pad.x_nm - 500_000,"y_nm":y_nm}), json!({"x_nm":pad.x_nm + 500_000,"y_nm":y_nm}));
        points.extend(if row % 2 == 0 { [left, right] } else { [right, left] });
    }
    run(s, crate::ADD_TRACKS, json!({"layer":top,"width_nm":150_000,"points":points}));
}

/// Planning yields once per candidate spot, so the copper-edit job returns to its host, which
/// may cancel, between candidates rather than after the whole request. A pad blocked over the
/// full 5 mm reach takes one address lookup and 101 candidate units. Dropping the job changes nothing.
#[test]
fn fanout_planning_yields_between_candidates() {
    let (mut s, footprints) = decoupling_board();
    let b = board(&s);
    let pad = pad_center(&s, &footprints[0], "2");
    block_below(&mut s, pad);
    let params = json!({"board":b,"pads":[{"footprint":footprints[0],"pad":"2"}],"direction":"down",
        "max_reach_nm":MAX_REACH_NM,"dry_run":true,"expected_revision":s.revision()});
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut job = s.prepare_copper_edit(FANOUT_PADS, &params).unwrap();
    let mut planned = 0;
    while !job.step(1) {
        let progress = job.progress();
        if progress.stage == "Planning fan-out" {
            planned = planned.max(progress.completed);
        }
    }
    assert_eq!(planned, 102);
    assert!(job.take_result().unwrap().is_some());

    let mut job = s.prepare_copper_edit(FANOUT_PADS, &params).unwrap();
    while job.progress().stage != "Planning fan-out" || job.progress().completed < 50 {
        assert!(!job.step(1));
    }
    drop(job);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
}

/// With no cached fill, a pad joined by a track to a GND via inside the plane's outline makes
/// planning compute the board's zone fill for the `already_connected` check. Cancelling the
/// copper-edit job while that fill is in progress stops it between zones, inside one planning
/// step: the job finishes without a result, and the project and revision are unchanged.
#[test]
fn cancelling_during_the_plane_fill_stops_the_job_without_a_result() {
    let (mut s, footprints) = decoupling_board();
    let b = board(&s);
    let gnd = net_target(&s, "GND");
    let pad = pad_center(&s, &footprints[0], "2");
    let above = Point { x_nm: pad.x_nm, y_nm: pad.y_nm - 3_000_000 };
    run(&mut s, crate::ADD_VIA, json!({"at":above,"target":gnd}));
    let top = copper(&s)[0];
    run(&mut s, crate::ADD_TRACKS, json!({"layer":top,"width_nm":250_000,"points":[pad, above]}));
    assert_eq!(view(&s).zones().len(), 2);
    let params = json!({"board":b,"pads":[{"footprint":footprints[0],"pad":"2"}],"expected_revision":s.revision()});
    let before = s.snapshot().unwrap();
    let revision = s.revision();

    let mut job = s.prepare_copper_edit(FANOUT_PADS, &params).unwrap();
    let token = job.cancellation();
    let zones = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let filled = zones.clone();
    // Trip the job's own flag from inside the fill, after its first zone.
    FILL_ZONE_HOOK.set(Some(Box::new(move |_| {
        filled.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        token.store(true, std::sync::atomic::Ordering::Release);
    })));
    let mut steps = 0;
    while !job.step(1) {
        steps += 1;
        assert!(steps < 100_000, "the cancelled job never finished");
    }
    FILL_ZONE_HOOK.set(None);
    assert_eq!(zones.load(std::sync::atomic::Ordering::SeqCst), 1, "the fill stops after its first of two zones");
    assert!(job.take_result().unwrap().is_none());
    assert!(job.step(1));
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), revision);
}

/// The browser gets the zone fill from an isolated worker before planning starts, so no planning
/// step fills a zone, and the pad is refused as on the desktop. The board keeps the fill state it
/// showed: removed pours, a failed fill, or none yet.
#[test]
fn a_worker_fill_replaces_the_fill_inside_planning() {
    let (mut s, footprints) = decoupling_board();
    let b = board(&s);
    let gnd = net_target(&s, "GND");
    let pad = pad_center(&s, &footprints[0], "2");
    let above = Point { x_nm: pad.x_nm, y_nm: pad.y_nm - 3_000_000 };
    run(&mut s, crate::ADD_VIA, json!({"at":above,"target":gnd}));
    let top = copper(&s)[0];
    run(&mut s, crate::ADD_TRACKS, json!({"layer":top,"width_nm":250_000,"points":[pad, above]}));
    let params = json!({"board":b,"pads":[{"footprint":footprints[0],"pad":"2"}],"dry_run":true,"expected_revision":s.revision()});
    let delete = json!({"tracks":[view(&s).tracks()[0].id],"expected_revision":s.revision()});
    assert!(s.prepare_copper_edit(crate::DELETE_TRACKS, &delete).unwrap().browser_fill_request().is_none());

    // Count the zones filled inside planning, and return the finished report.
    let finish = |mut job: crate::board::track::preparation::CopperEditJob| {
        let zones = std::rc::Rc::new(std::cell::Cell::new(0));
        let filled = zones.clone();
        FILL_ZONE_HOOK.set(Some(Box::new(move |_| filled.set(filled.get() + 1))));
        while !job.step(64) {}
        FILL_ZONE_HOOK.set(None);
        let prepared = job.take_result().unwrap().unwrap();
        (zones.get(), prepared.report().unwrap()["fanout"]["refused"].clone())
    };
    let (zones, expected) = finish(s.prepare_copper_edit(FANOUT_PADS, &params).unwrap());
    assert_eq!(zones, 2);
    assert_eq!(expected.as_array().unwrap().len(), 1, "{expected}");

    for state in ["removed", "failed", "missing"] {
        if state == "removed" {
            s.execute(crate::board::fill::UNFILL_ZONES, &json!({"board":b})).unwrap();
        } else {
            s.execute(crate::board::fill::REFILL_ZONES, &json!({"board":b})).unwrap();
            s.open_snapshot(crate::persistence::decode_documents(&encode_documents(s.snapshot().unwrap()).unwrap()).unwrap());
        }
        if state == "failed" {
            let job = s.prepare_zone_fill(view(&s).target, false).unwrap();
            assert!(s.fail_zone_fill(job.source(), "Worker could not load".into()));
        }
        let mut params = params.clone();
        params["expected_revision"] = json!(s.revision());
        // The board shows the same fill state as before, whatever the worker answers.
        let shown = |s: &Session| view(s).filled_zones().map(|fill| fill.err());
        let before = shown(&s);
        let mut job = s.prepare_copper_edit(FANOUT_PADS, &params).unwrap();
        let request = job.browser_fill_request().unwrap().unwrap();
        let response = crate::board::fill::worker::execute(&request);
        job.accept_browser_fill(&response).unwrap();
        assert_eq!(finish(job), (0, expected.clone()), "{state}");
        assert_eq!(shown(&s), before, "{state}");

        let mut foreign: Value = serde_json::from_str(&response).unwrap();
        foreign["source"] = json!("0".repeat(64));
        for bad in ["{}".to_owned(), foreign.to_string()] {
            let mut job = s.prepare_copper_edit(FANOUT_PADS, &params).unwrap();
            job.browser_fill_request().unwrap().unwrap();
            let error = job.accept_browser_fill(&bad).unwrap_err();
            assert!(!error.contains("No isolated"), "{error}");
        }
    }
    // A fill the board already shows is used as it is.
    s.execute(crate::board::fill::REFILL_ZONES, &json!({"board":b})).unwrap();
    let mut params = params;
    params["expected_revision"] = json!(s.revision());
    assert!(s.prepare_copper_edit(FANOUT_PADS, &params).unwrap().browser_fill_request().is_none());
}

#[test]
fn escape_pads_alone_requires_unique_addresses_in_the_contract() {
    let pad = json!({"footprint":"footprint-1","pad":"1"});
    let repeated = json!([pad, pad]);
    assert_eq!(escape_pads_schema()["uniqueItems"], true);
    assert_eq!(validate_escape_pads(&repeated), Err("name each pad once"));
    assert!(pads_schema().get("uniqueItems").is_none());
    assert!(validate_pads(&repeated).is_ok());
    assert!(validate_escape_pads(&json!([pad, {"footprint":"footprint-2","pad":"1"}])).is_ok());
}

/// The live copper job reports a blocked pick and can refuse the whole reviewed batch.
#[test]
fn escape_pads_reports_blocker_and_preserves_atomicity() {
    let (mut s, footprints) = decoupling_board();
    let pads = json!([{"footprint":footprints[1],"pad":"2"},{"footprint":footprints[0],"pad":"1"}]);
    let before = s.revision();
    let mut params = json!({"board":board(&s),"expected_revision":before,"pads":pads,"direction":"right","all_or_nothing":true});
    let mut job = s.prepare_copper_edit(ESCAPE_PADS, &params).unwrap();
    while !job.step(16) {}
    let prepared = job.take_result().unwrap().unwrap();
    let (revision, report) = s.commit_copper_edit_with_report(prepared).unwrap();
    assert_eq!(revision, before);
    let report = report.unwrap();
    let result = &report["escape"];
    assert_eq!(result["applied"], false, "{result}");
    assert_eq!(result["escaped"][0]["pad"], pads[0]);
    assert_eq!(result["refused"][0]["pad"], pads[1]);
    assert_eq!(result["refused"][0]["reason"], "no_free_spot");
    assert!(result["refused"][0]["blocked"]["rule"].is_string());
    params["all_or_nothing"] = json!(false);
    let applied = s.execute(ESCAPE_PADS, &params).unwrap();
    assert_eq!(applied["escape"]["escaped"][0]["endpoint"], result["escaped"][0]["endpoint"]);
    assert_eq!(view(&s).tracks().len(), 1);
}

/// An intervening edit must survive completion of an already running escape job.
#[test]
fn escape_pads_rejects_a_result_after_an_edit_during_planning() {
    let (mut s, footprints) = decoupling_board();
    let params = json!({"board":board(&s),"expected_revision":s.revision(),"pads":[{"footprint":footprints[0],"pad":"2"}]});
    let mut job = s.prepare_copper_edit(ESCAPE_PADS, &params).unwrap();
    while job.progress().stage != "Planning signal escapes" {
        assert!(!job.step(1));
    }
    let layer = copper(&s)[0];
    run(&mut s, crate::ADD_TRACKS, json!({"layer":layer,"points":[{"x_nm":0,"y_nm":3000000},{"x_nm":1000000,"y_nm":3000000}],"width_nm":250000}));
    let edited = encode_documents(s.snapshot().unwrap()).unwrap();
    while !job.step(16) {}
    let prepared = job.take_result().unwrap().unwrap();
    assert!(s.commit_copper_edit_with_report(prepared).unwrap_err().to_string().contains("stale"));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), edited);
}

/// A short on the opposite side of the source land is not a direct stub collision.
#[test]
fn escape_pads_skips_a_shorted_island_in_preview_and_apply() {
    let (mut s, footprints) = decoupling_board();
    let mut project = s.project().unwrap().clone();
    std::sync::Arc::make_mut(&mut project.board).tracks.push(Track {
        id: crate::fresh_id().unwrap(),
        layer: copper(&s)[0],
        width_nm: 150_000,
        locked: false,
        start: pad_center(&s, &footprints[0], "1"),
        end: Point { x_nm: pad_center(&s, &footprints[0], "2").x_nm - 200_000, y_nm: 0 },
    });
    s.change(project).unwrap();
    let pads = json!([{"footprint":footprints[0],"pad":"2"},{"footprint":footprints[1],"pad":"2"}]);
    for dry_run in [true, false] {
        let params = json!({"board":board(&s),"expected_revision":s.revision(),"pads":pads,"direction":"right","width_nm":150000,"dry_run":dry_run,"all_or_nothing":false});
        let mut job = s.prepare_copper_edit(ESCAPE_PADS, &params).unwrap();
        while !job.step(16) {}
        let prepared = job.take_result().unwrap().unwrap();
        assert_eq!(prepared.dry_run(), dry_run);
        let (_, report) = s.commit_copper_edit_with_report(prepared).unwrap();
        let report = report.unwrap();
        assert_eq!(report["escape"]["refused"][0]["reason"], "shorted_island", "{report}");
        assert_eq!(report["escape"]["escaped"][0]["pad"], pads[1]);
        assert_eq!(view(&s).tracks().len(), if dry_run { 1 } else { 2 });
    }
}

/// A stub fits at exactly 0.2 mm spacing but every non-reversing step hits the U.
#[test]
fn escape_pads_rejects_a_closed_channel() {
    let (mut s, footprints) = decoupling_board();
    let pad = pad_center(&s, &footprints[0], "2");
    let layer = copper(&s)[0];
    let x = pad.x_nm + 650_000;
    let points = json!([{"x_nm":x,"y_nm":-700000},{"x_nm":x+700000,"y_nm":-700000},
        {"x_nm":x+700000,"y_nm":700000},{"x_nm":x,"y_nm":700000}]);
    run(&mut s, crate::ADD_TRACKS, json!({"layer":layer,"points":points,"width_nm":500000}));
    let params = json!({"board":board(&s),"pads":[{"footprint":footprints[0],"pad":"2"}],"direction":"right","width_nm":500000,"dry_run":true});
    let report = run(&mut s, ESCAPE_PADS, params);
    assert_eq!(report["escape"]["escaped"], json!([]), "{report}");
    let blocker = &report["escape"]["refused"][0]["blocked"];
    assert!(matches!(blocker["rule"].as_str(), Some("occupied" | "copper_clearance" | "conflicting_contact")), "{report}");
}

/// Via search goes beyond the legal coordinate range after hitting the edge.
#[test]
fn escape_pads_coordinate_limit_keeps_the_next_pick() {
    let limit = crate::schematic::MAX_CENTER_NM;
    let (mut s, footprints) = decoupling_board_at(limit - 5_200_000, limit);
    let mut pads: Vec<_> = footprints.iter().map(|fp| (pad_center(&s, fp, "2").x_nm, json!({"footprint":fp,"pad":"2"}))).collect();
    pads.sort_by_key(|p| p.0);
    let params = json!({"board":board(&s),"pads":[pads[1].1,pads[0].1],"direction":"right","dry_run":true});
    let report = run(&mut s, ESCAPE_PADS, params);
    assert_eq!(report["escape"]["refused"][0]["pad"], pads[1].1, "{report}");
    assert_eq!(report["escape"]["escaped"][0]["pad"], pads[0].1, "{report}");
}

/// An unresolved default via pair matters only when the surface route cannot fit.
#[test]
fn escape_pads_only_requires_via_rules_for_dogbones() {
    let (mut s, footprints) = decoupling_board();
    run(&mut s, crate::net_classes::CREATE, json!({"name":"Ring","rules":{"min_annular_ring_nm":200000}}));
    let ring = s.project().unwrap().net_classes().definitions.iter().find(|class| class.name == "Ring").unwrap().id;
    let target = net_target(&s, "GND");
    run(&mut s, crate::nets::SET_CLASSES, json!({"target":target,"classes":[ring]}));
    let mut params = json!({"board":board(&s),"pads":[{"footprint":footprints[0],"pad":"2"}],"direction":"right","dry_run":true});
    let report = run(&mut s, ESCAPE_PADS, params.clone());
    assert_eq!(report["escape"]["refused"], json!([]), "{report}");
    assert!(report["escape"]["escaped"][0]["via"].is_null());
    params["direction"] = json!("left");
    let report = run(&mut s, ESCAPE_PADS, params);
    assert_eq!(report["escape"]["refused"][0]["reason"], "net_class", "{report}");
}

/// Leave exactly enough native bytes for the first selected route. The next one
/// must get a pad-specific refusal rather than fail the whole copper edit.
#[test]
fn escape_pads_reserves_native_bytes_in_order() {
    use crate::persistence::{MAX_DOCUMENT_BYTES, encode_documents};
    let (mut s, footprints) = decoupling_board();
    let path = s.project().unwrap().board_document_path().unwrap();
    let bytes = |s: &Session| encode_documents(s.snapshot().unwrap()).unwrap()[&path].len();
    let pads = json!([{"footprint":footprints[0],"pad":"2"},{"footprint":footprints[1],"pad":"2"}]);
    let b = board(&s);
    let before = bytes(&s);
    run(&mut s, ESCAPE_PADS, json!({"board":b,"pads":[pads[0]],"direction":"right"}));
    let delta = bytes(&s) - before;
    assert!(delta > 0);
    s.apply("edit.undo", &Value::Null).unwrap();
    let full = crate::board::matching_groups::tests::fill_board(&s, delta);
    s.open_snapshot(full);
    let mut params = json!({"board":b,"pads":pads,"direction":"right","dry_run":true});
    let preview = run(&mut s, ESCAPE_PADS, params.clone());
    assert_eq!(preview["escape"]["escaped"][0]["pad"], pads[0], "{preview}");
    let refused = &preview["escape"]["refused"][0];
    assert_eq!(refused["pad"], pads[1]);
    assert_eq!(refused["reason"], "capacity");
    let limit = format!("{} MiB", MAX_DOCUMENT_BYTES / (1024 * 1024));
    assert!(refused["message"].as_str().unwrap().contains(&limit), "{refused}");
    assert!(view(&s).tracks().is_empty());
    params["dry_run"] = json!(false);
    let applied = run(&mut s, ESCAPE_PADS, params);
    assert_eq!(applied["escape"]["refused"], preview["escape"]["refused"]);
    assert_eq!(bytes(&s), MAX_DOCUMENT_BYTES);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(view(&s).tracks().is_empty());
}

/// Simulate retained non-board bytes using individually valid payloads rather than
/// constructing a full library. Leave the requested headroom for routing.
fn fill_escape_folder(s: &mut Session, headroom: usize) {
    use crate::persistence::{MAX_DOCUMENTS_BYTES, assets, check_documents_size, encode_documents};
    use std::sync::Arc;
    let mut snapshot = s.snapshot().unwrap();
    let mut remaining = MAX_DOCUMENTS_BYTES - headroom - encode_documents(snapshot.clone()).unwrap().values().map(Vec::len).sum::<usize>();
    let payloads = Arc::make_mut(&mut Arc::make_mut(&mut snapshot).asset_payloads);
    while remaining > 0 {
        let count = remaining.min(assets::MAX_ASSET_BYTES);
        let mut chunk = assets::Payloads::new();
        assets::store(&mut chunk, vec![payloads.len() as u8; count]).unwrap();
        payloads.extend(chunk);
        remaining -= count;
    }
    check_documents_size(snapshot.clone()).unwrap();
    s.open_snapshot(snapshot);
}

/// The unchanged folder fits exactly, but no track fits.
#[test]
fn escape_pads_checks_aggregate_bytes_before_publication() {
    use std::sync::Arc;
    let (mut s, footprints) = decoupling_board();
    // Equal drill and diameter rule out the fallback, not a clear surface exit.
    let mut params = json!({
        "board":board(&s),"pads":[{"footprint":footprints[0],"pad":"1"},{"footprint":footprints[0],"pad":"2"}],
        "direction":"right","dry_run":true,"via_diameter_nm":600_000,"via_drill_nm":600_000
    });
    let roomy = run(&mut s, ESCAPE_PADS, params.clone());
    assert_eq!(roomy["escape"]["refused"][0]["reason"], "via_size", "{roomy}");
    assert_eq!(roomy["escape"]["escaped"][0]["pad"], params["pads"][1], "{roomy}");
    assert!(roomy["escape"]["escaped"][0]["via"].is_null());
    params["pads"].as_array_mut().unwrap().remove(0);
    fill_escape_folder(&mut s, 0);
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    params["expected_revision"] = json!(revision);
    for dry_run in [true, false] {
        params["dry_run"] = json!(dry_run);
        let report = s.execute(ESCAPE_PADS, &params).unwrap();
        let refused = &report["escape"]["refused"][0];
        assert_eq!(refused["reason"], "capacity", "{report}");
        assert!(refused["message"].as_str().unwrap().contains("total size limit"));
        assert_eq!(report["escape"]["applied"], false);
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(s.revision(), revision);
        assert!(!s.next_undo_is_authored());
    }
}

/// The farther pad needs more coordinate digits. Refusing it must leave the smaller route's exact budget intact.
#[test]
fn escape_pads_reserves_aggregate_bytes_in_order() {
    use crate::persistence::{MAX_DOCUMENTS_BYTES, encode_documents};
    let (mut s, footprints) = decoupling_board();
    let pads = json!([{"footprint":footprints[1],"pad":"2"},{"footprint":footprints[0],"pad":"2"}]);
    let bytes = |s: &Session| encode_documents(s.snapshot().unwrap()).unwrap().values().map(Vec::len).sum::<usize>();
    let b = board(&s);
    let before = bytes(&s);
    run(&mut s, ESCAPE_PADS, json!({"board":b,"pads":[pads[1]],"direction":"right"}));
    let delta = bytes(&s) - before;
    s.apply("edit.undo", &Value::Null).unwrap();
    run(&mut s, ESCAPE_PADS, json!({"board":b,"pads":[pads[0]],"direction":"right"}));
    let larger = bytes(&s) - before;
    assert!(larger > delta);
    s.apply("edit.undo", &Value::Null).unwrap();
    let original = s.snapshot().unwrap();
    fill_escape_folder(&mut s, larger);
    let both = run(&mut s, ESCAPE_PADS, json!({"board":b,"pads":pads,"direction":"right","dry_run":true}));
    assert_eq!(both["escape"]["escaped"][0]["pad"], pads[0], "{both}");
    assert_eq!(both["escape"]["refused"][0]["pad"], pads[1], "{both}");
    assert_eq!(both["escape"]["refused"][0]["reason"], "capacity");
    s.open_snapshot(original);
    fill_escape_folder(&mut s, delta);
    let revision = s.revision();
    let mut params = json!({"board":b,"pads":pads,"direction":"right","dry_run":true,"all_or_nothing":false});
    let preview = run(&mut s, ESCAPE_PADS, params.clone());
    assert_eq!(preview["escape"]["escaped"][0]["pad"], pads[1], "{preview}");
    let refused = &preview["escape"]["refused"][0];
    assert_eq!(refused["pad"], pads[0], "{preview}");
    assert_eq!(refused["reason"], "capacity", "{preview}");
    params["dry_run"] = json!(false);
    params["all_or_nothing"] = json!(true);
    let atomic = run(&mut s, ESCAPE_PADS, params.clone());
    assert_eq!(atomic["escape"]["applied"], false);
    assert_eq!(s.revision(), revision);
    assert!(!s.next_undo_is_authored());
    params["all_or_nothing"] = json!(false);
    let applied = run(&mut s, ESCAPE_PADS, params);
    assert_eq!(applied["escape"]["refused"], preview["escape"]["refused"]);
    assert_eq!(bytes(&s), MAX_DOCUMENTS_BYTES);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(view(&s).tracks().is_empty());
    assert!(!s.next_undo_is_authored());
}

/// A full via table refuses only the dogbone; the surface pick still applies once.
#[test]
fn escape_pads_respects_capacity_in_preview_and_apply() {
    let (mut s, footprints) = decoupling_board();
    let mut project = s.project().unwrap().clone();
    std::sync::Arc::make_mut(&mut project.board).vias = (0..MAX_VIAS as i64)
        .map(|i| through_via(Point { x_nm: 20_000_000 + (i % 128) * 1_000_000, y_nm: (i / 128) * 1_000_000 }, 600_000, 300_000).unwrap())
        .collect();
    s.change(project).unwrap();
    let revision = s.revision();
    let pads = json!([{"footprint":footprints[0],"pad":"1"},{"footprint":footprints[1],"pad":"2"}]);
    let mut params = json!({"board":board(&s),"pads":pads,"direction":"right","dry_run":true,"expected_revision":revision});
    let preview = s.execute(ESCAPE_PADS, &params).unwrap();
    assert_eq!(preview["escape"]["refused"][0]["reason"], "capacity", "{preview}");
    assert_eq!(preview["escape"]["escaped"][0]["pad"], pads[1]);
    assert!(preview["escape"]["escaped"][0].get("track_ids").is_none());
    assert_eq!(s.revision(), revision);
    assert!(view(&s).tracks().is_empty());
    params["dry_run"] = json!(false);
    let applied = s.execute(ESCAPE_PADS, &params).unwrap();
    assert_eq!(applied["escape"]["refused"], preview["escape"]["refused"]);
    assert_eq!(applied["escape"]["escaped"][0]["tracks"], preview["escape"]["escaped"][0]["tracks"]);
    assert_eq!(view(&s).tracks().len(), 1);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(view(&s).tracks().is_empty());
    assert_eq!(view(&s).vias().len(), MAX_VIAS);
}

const MM: i64 = 1_000_000;

/// Add a via between two copper layers, by index in stack order, leaving the net to the command.
fn span_via(s: &mut Session, at: Point, [start, end]: [usize; 2], diameter_nm: i64, drill_nm: i64) {
    let layers = copper(s);
    run(s, crate::ADD_VIA, json!({"at":at,"span":{"start":layers[start],"end":layers[end]},"via_diameter_nm":diameter_nm,"via_drill_nm":drill_nm}));
}

/// Like [`span_via`], on the named net, for a via inside pours of several nets.
fn span_via_on(s: &mut Session, net: &str, at: Point, [start, end]: [usize; 2], diameter_nm: i64, drill_nm: i64) {
    let layers = copper(s);
    let target = net_target(s, net);
    run(
        s,
        crate::ADD_VIA,
        json!({"at":at,"span":{"start":layers[start],"end":layers[end]},"target":target,"via_diameter_nm":diameter_nm,"via_drill_nm":drill_nm}),
    );
}

/// Fan-out works on a board with blind and buried vias. A buried 3V3 via on the inner layers
/// where the new GND through via would go moves that via aside, and the result has no clearance findings.
#[test]
fn fanout_moves_its_via_clear_of_a_buried_via() {
    let (mut s, footprints) = decoupling_board();
    let b = board(&s);
    let pads = json!([{"footprint":footprints[0],"pad":"2"}]);
    let plain = run(&mut s, FANOUT_PADS, json!({"board":b,"pads":pads,"direction":"right","dry_run":true}));
    let spot: Point = serde_json::from_value(plain["fanout"]["fanned"][0]["via"]["at"].clone()).unwrap();
    span_via(&mut s, Point { x_nm: -6 * MM, y_nm: 6 * MM }, [0, 1], 500_000, 200_000);
    span_via_on(&mut s, "3V3", spot, [1, 2], 500_000, 200_000);
    let reply = run(&mut s, FANOUT_PADS, json!({"board":b,"pads":pads,"direction":"right"}));
    let report = &reply["fanout"];
    assert_eq!((report["applied"].clone(), report["refused"].clone()), (json!(true), json!([])), "{reply}");
    let via = view(&s).vias().iter().find(|via| json!(via.id) == report["fanned"][0]["via_id"]).unwrap().clone();
    assert!(via.span.is_none(), "the fan-out adds a through via");
    assert_ne!(via.at, spot, "the buried via's inner copper pushes the new via aside");
    let check = view(&s).check_design(Rules::default());
    for kind in [Kind::Clearance, Kind::Short] {
        assert_eq!(check.counts.get(&kind).copied().unwrap_or(0), 0, "{kind:?}");
    }
}

/// With a hole-to-copper rule, the hole of a blind via from Inner 2 to Bottom under a pad does not
/// stop the pad's stub on Top, which the hole never reaches.
#[test]
fn a_blind_hole_counts_only_on_the_layers_it_passes() {
    let (mut s, footprints) = decoupling_board();
    let b = board(&s);
    let (target, rules) = (view(&s).target.board, view(&s).effective_rules().values);
    run(&mut s, crate::board::rules::SET_RULES, json!({"board":target,"rules":rules,"hole_spacing":{"hole_to_copper_nm":300_000}}));
    let pad = pad_center(&s, &footprints[0], "2");
    span_via(&mut s, pad, [2, 3], 300_000, 150_000);
    let pads = json!([{"footprint":footprints[0],"pad":"2"}]);
    let reply = run(&mut s, FANOUT_PADS, json!({"board":b,"pads":pads,"direction":"right","dry_run":true}));
    assert_eq!(reply["fanout"]["refused"], json!([]), "{reply}");
    assert_eq!(reply["fanout"]["fanned"].as_array().unwrap().len(), 1, "{reply}");
}

/// Plane fan-out keeps hole-to-copper spacing from a blind via's hole to the new via's land, where
/// copper clearance alone would allow the spot.
#[test]
fn fanout_keeps_hole_to_copper_spacing_from_a_blind_via() {
    let (mut s, footprints) = decoupling_board();
    let b = board(&s);
    let pads = json!([{"footprint":footprints[0],"pad":"2"}]);
    let fan = |s: &mut Session| {
        run(s, FANOUT_PADS, json!({"board":b,"pads":pads,"direction":"right","dry_run":true}))["fanout"]["fanned"][0]["via"].clone()
    };
    let plain = fan(&mut s);
    let spot: Point = serde_json::from_value(plain["at"].clone()).unwrap();
    let radius = plain["diameter_nm"].as_i64().unwrap() / 2;
    // A 3V3 blind via from Inner 2 to Bottom beside the spot: 0.4 mm of copper gap, 0.475 mm
    // from its hole to the new via's land.
    let beside = Point { x_nm: spot.x_nm, y_nm: spot.y_nm + radius + 150_000 + 400_000 };
    span_via_on(&mut s, "3V3", beside, [2, 3], 300_000, 150_000);
    assert_eq!(fan(&mut s)["at"], plain["at"], "copper clearance alone allows the spot");
    let (target, rules) = (view(&s).target.board, view(&s).effective_rules().values);
    run(&mut s, crate::board::rules::SET_RULES, json!({"board":target,"rules":rules,"hole_spacing":{"hole_to_copper_nm":600_000}}));
    let moved: Point = serde_json::from_value(fan(&mut s)["at"].clone()).unwrap();
    let gap = ((moved.x_nm - beside.x_nm) as f64).hypot((moved.y_nm - beside.y_nm) as f64) - radius as f64 - 75_000.;
    assert!(gap >= 600_000., "{moved:?} leaves {gap} nm from the blind hole");
}

/// Fan-out holds hole-to-copper spacing strictly: a spot 1 nm short of the rule moves, although
/// the design check's whole-nanometre rounding slack would not report it (#1909).
#[test]
fn fanout_hole_to_copper_spacing_is_strict_below_the_rounding_slack() {
    let (mut s, footprints) = decoupling_board();
    let b = board(&s);
    let pads = json!([{"footprint":footprints[0],"pad":"2"}]);
    let fan = |s: &mut Session| {
        run(s, FANOUT_PADS, json!({"board":b,"pads":pads,"direction":"right","dry_run":true}))["fanout"]["fanned"][0]["via"].clone()
    };
    let plain = fan(&mut s);
    let spot: Point = serde_json::from_value(plain["at"].clone()).unwrap();
    let radius = plain["diameter_nm"].as_i64().unwrap() / 2;
    // The blind via's hole stands 0.475 mm from the new via's land, as above.
    let beside = Point { x_nm: spot.x_nm, y_nm: spot.y_nm + radius + 150_000 + 400_000 };
    span_via_on(&mut s, "3V3", beside, [2, 3], 300_000, 150_000);
    let (target, rules) = (view(&s).target.board, view(&s).effective_rules().values);
    run(&mut s, crate::board::rules::SET_RULES, json!({"board":target,"rules":rules,"hole_spacing":{"hole_to_copper_nm":475_001}}));
    let moved = fan(&mut s);
    assert!(moved.is_object(), "fan-out still places a via: {moved}");
    assert_ne!(moved["at"], plain["at"], "a 1 nm shortfall still blocks the spot");
}

/// Signal escape plans on a board with a blind via, where it used to be refused as a whole.
#[test]
fn escape_pads_works_on_a_board_with_a_blind_via() {
    let (mut s, footprints) = decoupling_board();
    span_via(&mut s, Point { x_nm: -6 * MM, y_nm: 6 * MM }, [0, 1], 500_000, 200_000);
    let (b, pads) = (board(&s), json!([{"footprint":footprints[0],"pad":"2"}]));
    let reply = run(&mut s, ESCAPE_PADS, json!({"board":b,"pads":pads,"direction":"right","dry_run":true}));
    assert_eq!(reply["escape"]["refused"], json!([]), "{reply}");
    assert_eq!(reply["escape"]["escaped"].as_array().unwrap().len(), 1, "{reply}");
}

/// Plane fan-out holds a later via's drill to hole-to-copper spacing from the land of a via placed
/// earlier in the same request. The GND via has a large land and a small drill, the 3V3 via a
/// small land and a large drill, so only the 3V3 drill comes too close.
#[test]
fn a_later_drill_keeps_its_spacing_from_earlier_fan_out_copper() {
    let (mut s, footprints) = decoupling_board();
    let b = board(&s);
    for (name, net, diameter, drill) in [("Big land", "GND", 1_200_000, 300_000), ("Big drill", "3V3", 800_000, 500_000)] {
        run(&mut s, crate::net_classes::CREATE, json!({"name":name,"rules":{"preferred_via_diameter_nm":diameter,"preferred_via_drill_nm":drill}}));
        let class = s.project().unwrap().net_classes().definitions.iter().find(|class| class.name == name).unwrap().id;
        let target = net_target(&s, net);
        run(&mut s, crate::nets::SET_CLASSES, json!({"target":target,"classes":[class]}));
    }
    let pads = json!([{"footprint":footprints[0],"pad":"2"},{"footprint":footprints[1],"pad":"1"}]);
    let fan = |s: &mut Session| run(s, FANOUT_PADS, json!({"board":b,"pads":pads,"dry_run":true}))["fanout"].clone();
    let plain = fan(&mut s);
    let at = |row: &Value| serde_json::from_value::<Point>(row["via"]["at"].clone()).unwrap();
    let [first, second] = [0, 1].map(|row| at(&plain["fanned"][row]));
    let distance = |a: Point, b: Point| ((a.x_nm - b.x_nm) as f64).hypot((a.y_nm - b.y_nm) as f64);
    // Between the gaps of the two drills to the other land: 0.55 mm and 0.85 mm less than the
    // distance between the vias.
    let limit = (distance(first, second) - 700_000.).round() as i64;
    assert!(limit > 0, "{plain}");
    let (target, rules) = (view(&s).target.board, view(&s).effective_rules().values);
    run(&mut s, crate::board::rules::SET_RULES, json!({"board":target,"rules":rules,"hole_spacing":{"hole_to_copper_nm":limit}}));
    let report = fan(&mut s);
    assert_eq!(at(&report["fanned"][0]), first, "{report}");
    match report["fanned"].as_array().unwrap().get(1) {
        Some(row) => assert!(distance(at(row), first) - 250_000. - 600_000. >= limit as f64 - 1., "{report}"),
        None => assert_eq!(report["refused"][0]["blocked"]["rule"], "hole_to_copper", "{report}"),
    }
}
